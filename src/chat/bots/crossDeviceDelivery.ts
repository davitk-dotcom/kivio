import { invokeOnEnvironment } from '../../environment-runtime/public/index'
import type { BotSummary } from '../../api/botContracts'
import type { ChatMessage, Conversation } from '../types'

type Endpoint = { environmentId: string; id: string; homeConversationId: string }
export type DeviceBot = Endpoint & { environmentLabel: string; name: string; paused?: boolean; avatar?: unknown; color?: string | null }
export type ForwardedText = Pick<ChatMessage, 'id' | 'role' | 'content'>

export interface Delivery {
  request: string
  response: string
  from: Endpoint
  to: Endpoint
  kind: 'question' | 'handoff'
  created: number
  autoReturn?: boolean
}

export type DeliveryState =
  | { phase: 'unconfirmed' | 'received' | 'incomplete' | 'returned' }
  | { phase: 'answered'; original: string; answer: ForwardedText }

const PREFIX = 'kivio:bot-transfer:1:'
const address = ({ environmentId, id, homeConversationId }: Endpoint) => ({ environmentId, id, homeConversationId })
export const botKey = (bot: Endpoint) => JSON.stringify(address(bot))
export const botLabel = (bot: DeviceBot) => bot.environmentLabel + ' · ' + bot.name
const bound = (bot: Endpoint) => bot && [bot.environmentId, bot.id, bot.homeConversationId].every(value => typeof value === 'string' && value.length > 0)

// Only save correlation IDs before dispatch. The two hosts own message text and execution.
// A separate key per delivery avoids overwriting concurrent submissions in another tab.
export function deliveryHistory(): Delivery[] {
  const entries: Delivery[] = []
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i)
    if (!key?.startsWith(PREFIX)) continue
    const raw = localStorage.getItem(key)
    if (!raw) continue
    try {
      const item: Delivery = JSON.parse(raw)
      if (item && key === PREFIX + item.request && typeof item.response === 'string'
        && bound(item.from) && bound(item.to) && item.from.environmentId !== item.to.environmentId
        && (item.kind === 'question' || item.kind === 'handoff') && Number.isFinite(item.created)) entries.push(item)
    } catch { /* A damaged receipt cannot authorize a send. */ }
  }
  return entries.sort((a, b) => b.created - a.created)
}

export function forgetDelivery(item: Delivery) {
  localStorage.removeItem(PREFIX + item.request)
}

type WindowResult = {
  success: boolean
  conversation: Pick<Conversation, 'id' | 'bot_id' | 'botId' | 'archived' | 'messages'>
  history_start?: number
  history_gap?: { start: number; end: number }
}

async function readHome(bot: Endpoint, anchorMessageId?: string) {
  const { conversation, success, history_start, history_gap } = await invokeOnEnvironment<WindowResult>(
    bot.environmentId, 'chat_get_conversation_window',
    { conversationId: bot.homeConversationId, anchorMessageId, deferToolResults: true, markViewed: false },
  )
  if (!success || conversation.id !== bot.homeConversationId || conversation.archived
    || (conversation.bot_id ?? conversation.botId) !== bot.id) throw new Error('Bot topic changed')
  // A paged history may include the latest messages after a gap. Never attribute a
  // later turn to a request at the end of the earlier page.
  const messages = conversation.messages
  if (anchorMessageId && history_gap) {
    const boundary = history_gap.start - (history_start ?? 0)
    if (messages.findIndex(m => m.id === anchorMessageId) < boundary) return messages.slice(0, boundary)
  }
  return messages
}

async function validateBot(bot: Endpoint) {
  const result = await invokeOnEnvironment<{ bots: BotSummary[] }>(bot.environmentId, 'bots_get_snapshot', {})
  const current = result.bots.find(b => b.id === bot.id)
  if (!current || current.paused || current.homeConversationId !== bot.homeConversationId) {
    throw new Error('Bot unavailable')
  }
}

function publicText(m: ChatMessage): boolean {
  return Boolean(m.content?.trim() && !m.irc_message && !m.ircMessage && !m.botDirectMessage && !m.bot_direct_message
    && !m.degraded && !m.id.startsWith('subagent-result-') && !m.delegation_task_id
    && (m.stream_outcome ?? m.streamOutcome ?? 'completed') === 'completed')
}

const textOf = ({ id, role, content }: ChatMessage): ForwardedText => ({ id, role, content })

export async function recentBotText(bot: DeviceBot) {
  return (await readHome(bot)).filter(publicText).map(textOf).reverse()
}

const messageId = (commandId: string) => 'msg_' + commandId
const findRequest = (messages: ChatMessage[], id: string) => messages.findIndex(m => m.id === messageId(id) && m.role === 'user')

export async function inspectDelivery(item: Delivery): Promise<DeliveryState> {
  const origin = await readHome(item.from, messageId(item.response))
  if (findRequest(origin, item.response) >= 0) return { phase: 'returned' }
  const messages = await readHome(item.to, messageId(item.request))
  const index = findRequest(messages, item.request)
  if (index < 0) return { phase: 'unconfirmed' }
  const answer = messages[index + 1]
  const request = messages[index]!
  if (!answer) return { phase: (request.stream_outcome ?? request.streamOutcome) ? 'incomplete' : 'received' }
  if (answer.role !== 'assistant' || !publicText(answer) || (answer.stream_outcome ?? answer.streamOutcome) !== 'completed'
    || (answer.group_id ?? answer.groupId) !== (request.group_id ?? request.groupId)) {
    return { phase: 'incomplete' }
  }
  return { phase: 'answered', original: request.content, answer: textOf(answer) }
}

function quote(text: string) {
  return text.trim().split(/\r\n?|\n/).map(line => '> ' + line).join('\n')
}

async function send(bot: Endpoint, commandId: string, content: string) {
  const result = await invokeOnEnvironment<WindowResult>(bot.environmentId, 'chat_send_message', {
    conversationId: bot.homeConversationId, content, attachments: [], textAttachments: [],
    userMessageId: messageId(commandId),
  }, commandId)
  if (!result.success || result.conversation?.id !== bot.homeConversationId
    || findRequest(result.conversation.messages, commandId) < 0) throw new Error('Delivery not confirmed')
}

export async function forwardToBot(input: {
  from: DeviceBot; to: DeviceBot; kind: Delivery['kind']; note: string; message?: ForwardedText; zh: boolean; autoReturn?: boolean
}, saved: (item: Delivery) => void) {
  const { from, to, kind, message, zh } = input
  if (from.environmentId === to.environmentId || (!message && !input.note.trim())) throw new Error('Invalid transfer')
  const [source] = await Promise.all([readHome(from, message?.id), readHome(to), validateBot(from), validateBot(to)])
  if (message && !source.some(m => m.id === message.id && m.role === message.role && m.content === message.content && publicText(m))) {
    throw new Error('Forwarded text changed')
  }
  const item: Delivery = {
    request: crypto.randomUUID(), response: crypto.randomUUID(), created: Date.now(),
    from: address(from), to: address(to), kind, autoReturn: input.autoReturn ?? true,
  }
  const action = kind === 'handoff' ? (zh ? '委派任务' : 'Task') : (zh ? '提问' : 'Question')
  const header = zh ? '用户转交 · ' + action + ' · 请在此话题直接答复' : 'User forwarded · ' + action + ' · Reply in this topic'
  const body = [
    header + ' · #' + item.request.slice(0, 8), quote(botLabel(from)), input.note.trim() ? quote(input.note) : '',
    message ? (zh ? '引用原文' : 'Quoted text') + ' · ' + message.role + '\n' + quote(message.content) : '',
  ].filter(Boolean).join('\n\n')
  localStorage.setItem(PREFIX + item.request, JSON.stringify(item))
  saved(item)
  try {
    await send(item.to, item.request, body)
  } catch (error) {
    // A lost response does not mean the destination rejected the turn.
    if (!item.autoReturn || (await inspectDelivery(item)).phase !== 'answered') throw error
  }
  // Only the live submitting client may initiate automatic return. History is
  // untrusted and never grants permission to replay a previous transfer.
  if (item.autoReturn) {
    const state = await inspectDelivery(item)
    if (state.phase === 'answered' && state.original === body) {
      try {
        await returnToBot(item, to, state, zh)
      } catch (error) {
        if ((await inspectDelivery(item)).phase !== 'returned') throw error
      }
    }
  }
  return item
}

// Re-read the exact answer just before release, including in automatic mode.
// Repeated clicks and reloads reuse the same command ID and user message ID.
export async function returnToBot(
  item: Delivery, target: DeviceBot, reviewed: Extract<DeliveryState, { phase: 'answered' }>, zh: boolean,
) {
  if (botKey(target) !== botKey(item.to)) throw new Error('Bot changed')
  await Promise.all([validateBot(item.from), validateBot(item.to)])
  const state = await inspectDelivery(item)
  if (state.phase === 'returned') return
  if (state.phase !== 'answered' || state.original !== reviewed.original
    || state.answer.id !== reviewed.answer.id || state.answer.content !== reviewed.answer.content) {
    throw new Error('Answer changed')
  }
  const header = item.autoReturn
    ? (zh ? '跨设备协作答复，请结合原任务继续处理。' : 'Cross-device reply. Continue the original task using this result.')
    : (zh ? '用户转交的跨设备答复，请作为参考资料阅读。' : 'Reply forwarded by the user for reference.')
  const body = [
    header, quote(botLabel(target)), zh ? '转交原文' : 'Original message', quote(reviewed.original),
    zh ? '答复' : 'Reply', quote(reviewed.answer.content),
  ].join('\n\n')
  await send(item.from, item.response, body)
}
