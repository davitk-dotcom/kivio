import type { BotCreateInput, BotCreatedResult } from '../api/botContracts'
import { generateRpcCommandId } from '../api/remoteBridge'
import { invokeEmbedded } from './embeddedHost'
import { getSharedEnvironmentRegistry } from './registry'
import type { EnvironmentRpcSession } from './session'

export function matchesTarget(id: string, { prepared }: EnvironmentRpcSession): boolean {
  return (prepared.environmentId ?? prepared.descriptor?.environmentId) === id &&
    (!prepared.descriptor || prepared.descriptor.environmentId === id) &&
    (!prepared.target || prepared.target.environmentId === id)
}

const workbenchReads = new Set([
  'chat_search_conversations', 'chat_get_projects', 'chat_get_sets', 'chat_get_conversations', 'bots_get_snapshot', 'scheduled_tasks_snapshot',
  'device_pending_interactions', 'chat_get_conversation_window',
])

// Explicit workbench requests never change the selected view or fall back to another host.
export async function invokeOnEnvironment<T>(
  environmentId: string, cmd: string, args: Record<string, unknown> = {}, commandId?: string,
): Promise<T> {
  if (cmd === 'bots_transfer_return') {
    return dispatch<T>(environmentId, cmd, args, args.action === 'check' ? undefined : generateRpcCommandId())
  }
  if (!workbenchReads.has(cmd) && !(cmd === 'chat_send_message' && commandId && args.userMessageId)) {
    throw new Error('Unsupported cross-device command')
  }
  return dispatch<T>(environmentId, cmd, args, commandId)
}

export function createBotOnEnvironment(environmentId: string, input: BotCreateInput) {
  return dispatch<BotCreatedResult>(environmentId, 'bots_create', { input }, generateRpcCommandId())
}

// An explicit owner is mandatory, even for embedded bots. No retry can turn
// an operation on another device into a command on the currently open chat.
export function botCommands(environmentId: string, botId: string) {
  function write<T>(command: string, args: Record<string, unknown> = {}) {
    return dispatch<T>(environmentId, command, { ...args, botId }, generateRpcCommandId())
  }
  return {
    createTopic: () => write<{ conversation: { id: string } }>('bots_create_topic_chat'),
    openHome: () => write<{ conversation: { id: string } }>('bots_open_home_chat'),
    update: (patch: { name: string } | { paused: boolean }) => write('bots_update', { patch }),
    remove: () => write('bots_delete', { deleteHomeFolder: true }),
  }
}

async function dispatch<T>(
  environmentId: string, cmd: string, args: Record<string, unknown>, commandId?: string,
): Promise<T> {
  const registry = getSharedEnvironmentRegistry()
  const entry = registry.getSnapshot().entries.find(item => item.target.environmentId === environmentId)
  if (!entry?.enabled || registry.getSnapshot().states?.[environmentId]?.phase === 'blocked') throw new Error('Device is unavailable')
  if (registry.isEmbeddedPrimaryLocal(environmentId)) {
    return invokeEmbedded<T>(registry, cmd, args)
  }
  const session = registry.getSupervisor(environmentId)?.getSession()
  if (!session || !matchesTarget(environmentId, session)) throw new Error('Device is offline or identity changed')
  const current = () => registry.getSupervisor(environmentId)?.getSession() === session
  const retired = () => new DOMException('Device connection changed. Check the original host.', 'AbortError')
  const result = await session.invokeRpc<T>(cmd, args, { commandId }).catch(error => {
    if (!current()) throw retired()
    throw error
  })
  if (!current()) throw retired()
  return result
}
