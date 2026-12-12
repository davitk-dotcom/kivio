import { invokeEmbedded } from './embeddedHost'
import { getSharedEnvironmentRegistry } from './registry'
import type { EnvironmentRpcSession } from './session'

export function matchesTarget(id: string, { prepared }: EnvironmentRpcSession): boolean {
  return (prepared.environmentId ?? prepared.descriptor?.environmentId) === id &&
    (!prepared.descriptor || prepared.descriptor.environmentId === id) &&
    (!prepared.target || prepared.target.environmentId === id)
}

const workbenchReads = new Set([
  'chat_get_projects', 'chat_get_conversations', 'bots_get_snapshot', 'scheduled_tasks_snapshot',
  'device_pending_interactions', 'device_project_identities', 'chat_get_conversation_window',
])

// Explicit workbench requests never change the selected view or fall back to another host.
export async function invokeOnEnvironment<T>(
  environmentId: string, cmd: string, args: Record<string, unknown> = {}, commandId?: string,
): Promise<T> {
  if (!workbenchReads.has(cmd) && !(cmd === 'chat_send_message' && commandId && args.userMessageId)) {
    throw new Error('Unsupported cross-device command')
  }
  const registry = getSharedEnvironmentRegistry()
  const entry = registry.getSnapshot().entries.find(item => item.target.environmentId === environmentId)
  if (!entry?.enabled) throw new Error('Device is unavailable')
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
