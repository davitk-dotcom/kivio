import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { CrossDeviceBots } from './crossDeviceBots'
import {
  deliveryHistory, forwardToBot, inspectDelivery, recentBotText, returnToBot,
  type Delivery, type DeviceBot,
} from './crossDeviceDelivery'
import type { ChatMessage } from '../types'

const invoke = vi.hoisted(() => vi.fn())
vi.mock('../../environment-runtime/public/index', () => ({ invokeOnEnvironment: invoke }))

const endpoint = (environmentId: string): DeviceBot => ({
  environmentId, environmentLabel: environmentId, homeConversationId: 'home', id: 'same', name: 'Bot',
})
const from = endpoint('Mac')
const to = endpoint('Windows')
const quote = { role: 'assistant', id: 'answer-in-source', content: 'Review this change' } as const
const answer = { role: 'assistant', id: 'answer-in-target', content: 'Looks good.\n/goal quoted', stream_outcome: 'completed' } as const
const input = { from, to, kind: 'handoff', autoReturn: false, note: 'Please audit', message: quote, zh: false } as const
type Message = Pick<ChatMessage, 'id' | 'role' | 'content' | 'stream_outcome'>
const logs = new Map<string, Message[]>()
const writes = () => invoke.mock.calls.filter(call => call[1] === 'chat_send_message')
let paused = false
let lost = false
let gap = false

beforeEach(() => {
  localStorage.clear()
  invoke.mockReset()
  paused = lost = gap = false
  logs.set('Mac', [{ ...quote }])
  logs.set('Windows', [])
  invoke.mockImplementation(async (envId, cmd, args) => {
    const messages = logs.get(envId)!
    if (cmd === 'bots_get_snapshot') return { bots: [{ ...endpoint(envId), paused }] }
    if (cmd === 'chat_send_message') {
      messages.push({ role: 'user', id: args.userMessageId, content: args.content }, { ...answer })
      if (lost) throw new Error('Disconnected after saving')
    } else if (cmd !== 'chat_get_conversation_window') {
      throw new Error('Unexpected command')
    }
    return {
      success: true,
      conversation: { id: 'home', bot_id: 'same', messages },
      history_gap: gap ? { start: 1, end: 40 } : undefined,
    }
  })
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  localStorage.clear()
})

describe('user-directed Bot transfers', () => {
  it('returns a completed reply by default even when both network acknowledgements are lost', async () => {
    lost = true
    const item = await forwardToBot({ ...input, autoReturn: undefined }, vi.fn())
    expect(writes().map(([id]) => id)).toEqual(['Windows', 'Mac'])
    expect(await inspectDelivery(item)).toEqual({ phase: 'returned' })
    expect(writes()[1]?.[2].content).toContain('> /goal quoted')
  })

  it('does not automatically return an answer across a history gap', async () => {
    gap = true
    await forwardToBot({ ...input, autoReturn: true, message: undefined }, vi.fn())
    expect(writes()).toHaveLength(1)
  })

  it('forwards only the selected text, then returns the reviewed reply once even after losing both responses', async () => {
    const source = logs.get('Mac')!
    source.push({ ...quote, id: 'other', content: 'unselected private content' })
    expect(await recentBotText(from)).toContainEqual(quote)
    lost = true
    await expect(forwardToBot(input, vi.fn())).rejects.toThrow('Disconnected')
    const [item] = deliveryHistory() as [Delivery]
    expect(writes()).toEqual([['Windows', 'chat_send_message', expect.objectContaining({
      conversationId: 'home', userMessageId: 'msg_' + item.request, attachments: [], textAttachments: [],
      content: expect.stringContaining(quote.content),
    }), item.request]])
    expect(writes()[0]![2].content).not.toContain('unselected')
    expect(localStorage.getItem(localStorage.key(0)!)).not.toContain(quote.content)
    const reviewed = await inspectDelivery(item)
    if (reviewed.phase !== 'answered') throw new Error('Missing reply')
    await expect(returnToBot(item, to, reviewed, false)).rejects.toThrow('Disconnected')
    await returnToBot(item, to, reviewed, false)
    expect(writes()).toHaveLength(2)
    expect(writes()[1]).toMatchObject(['Mac', 'chat_send_message', {
      userMessageId: 'msg_' + item.response, content: expect.stringContaining('> /goal quoted'),
    }, item.response])
    expect(writes()[1]![2].content).toContain(input.note)
    expect(writes()[1]![2].content).toContain(item.request.slice(0, 8))
    expect(await inspectDelivery(item)).toEqual({ phase: 'returned' })
    expect(invoke.mock.calls.filter(c => c[1] === 'chat_get_conversation_window')
      .every(c => c[2].markViewed === false)).toBe(true)
  })

  it('rejects same-host requests, stale Bot homes, paused Bots and altered source text before admission', async () => {
    await expect(forwardToBot({ ...input, to: from }, vi.fn())).rejects.toThrow()
    await expect(forwardToBot({ ...input, to: { ...to, homeConversationId: 'changed' } }, vi.fn())).rejects.toThrow()
    paused = true
    await expect(forwardToBot(input, vi.fn())).rejects.toThrow()
    paused = false
    logs.get('Mac')![0]!.content = 'different'
    await expect(forwardToBot(input, vi.fn())).rejects.toThrow()
    expect(writes()).toHaveLength(0)
    expect(deliveryHistory()).toHaveLength(0)
  })

  it('does not send without durable correlation IDs', async () => {
    vi.stubGlobal('localStorage', { setItem() { throw new Error('quota') } })
    await expect(forwardToBot(input, vi.fn())).rejects.toThrow('quota')
    expect(writes()).toHaveLength(0)
  })

  it('never forwards a different, incomplete or unrelated response and never replays an unknown request', async () => {
    const item = await forwardToBot(input, vi.fn())
    gap = true
    expect(await inspectDelivery(item)).toEqual({ phase: 'received' })
    gap = false
    const target = logs.get('Windows')!
    const reviewed = await inspectDelivery(item)
    if (reviewed.phase !== 'answered') throw new Error('Missing reply')
    target[1]!.content = 'changed after review'
    await expect(returnToBot(item, to, reviewed, false)).rejects.toThrow()
    target[1]!.stream_outcome = 'interrupted'
    expect(await inspectDelivery(item)).toEqual({ phase: 'incomplete' })
    target[1] = { role: 'user', id: 'another', content: 'other question' }
    target.push(answer)
    expect(await inspectDelivery(item)).toEqual({ phase: 'incomplete' })
    target.shift()
    expect(await inspectDelivery(item)).toEqual({ phase: 'unconfirmed' })
    expect(writes()).toHaveLength(1)
  })

  it('continues a live transfer after the panel closes and never replays it on mount', async () => {
    const renderPanel = () => render(<CrossDeviceBots zh={false} bots={[from, to]} onOpen={vi.fn()} />)
    const panel = renderPanel()
    fireEvent.click(screen.getByRole('button', { name: 'Source Bot' }))
    fireEvent.click(await screen.findByRole('option', { name: /Mac/ }))
    fireEvent.click(screen.getByRole('button', { name: 'Destination Bot' }))
    fireEvent.click(await screen.findByRole('option', { name: /Windows/ }))
    fireEvent.change(screen.getByLabelText('Message'), { target: { value: input.note } })
    fireEvent.click(screen.getByRole('button', { name: 'Forward to Bot' }))
    panel.unmount()
    await waitFor(() => expect(writes()).toHaveLength(2))
    renderPanel()
    fireEvent.click(await screen.findByRole('button', { name: 'Check receipt' }))
    await screen.findByText('Reply delivered to the source topic')
    expect(writes().map(([id]) => id)).toEqual(['Windows', 'Mac'])
  })

  it('lets the user quote a real turn, review the result after reopening and send it back', async () => {
    const renderPanel = () => render(<CrossDeviceBots zh={false} bots={[from, to]} onOpen={vi.fn()} />)
    const select = async (name: string, option: RegExp) => {
      fireEvent.click(screen.getByRole('button', { name }))
      fireEvent.click(await screen.findByRole('option', { name: option }))
    }
    const panel = renderPanel()
    await select('Source Bot', /Mac/)
    await select('Destination Bot', /Windows/)
    fireEvent.click(screen.getByRole('button', { name: 'Quote from source' }))
    await screen.findByRole('button', { name: 'Select message' })
    await select('Select message', /Review this change/)
    fireEvent.click(screen.getByLabelText('Automatically return replies'))
    fireEvent.click(screen.getByRole('button', { name: 'Forward to Bot' }))
    await screen.findByText('Reply received')
    expect(writes()).toHaveLength(1)
    panel.unmount()
    renderPanel()
    fireEvent.click(await screen.findByRole('button', { name: 'Check receipt' }))
    await screen.findByText(/Looks good/)
    expect(screen.queryByRole('textbox', { name: 'Message' })).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Forward this reply to the source Bot' }))
    await waitFor(() => expect(screen.getByText('Reply delivered to the source topic')).toBeTruthy())
    fireEvent.click(screen.getByRole('button', { name: 'New transfer' }))
    expect(screen.getByRole('textbox', { name: 'Message' })).toBeTruthy()
    expect(writes()).toHaveLength(2)
  })
})
