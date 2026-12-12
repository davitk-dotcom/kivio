// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { bindEmbeddedHost } from './embeddedHost'
import { installEnvironmentNavigation, openEnvironmentRoute } from './navigation'
import { getSharedEnvironmentRegistry, type EnvironmentRegistry } from './registry'
import { invokeOnEnvironment } from './targetedCommand'

vi.mock('./registry', () => ({ getSharedEnvironmentRegistry: vi.fn() }))

const a = 'local + 1'
const b = 'peer&2'
let dispose: (() => void) | undefined

function setup(path: string, ids = [a, b], desktop = false) {
  history.replaceState(null, '', path)
  let activeEnvironmentId = a
  const listeners = new Set<() => void>()
  const entries = ids.map(environmentId => ({ enabled: true, target: { environmentId } }))
  const registry = {
    getSnapshot: () => ({ entries, activeEnvironmentId, primaryLocalEnvironmentId: desktop ? a : null }),
    setActiveEnvironment: (id: string) => {
      activeEnvironmentId = id
      for (const listener of listeners) listener()
    },
    subscribe: (listener: () => void) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    isEmbeddedPrimaryLocal: (id: string) => desktop && id === a,
    getSupervisor: vi.fn(),
  } as unknown as EnvironmentRegistry
  vi.mocked(getSharedEnvironmentRegistry).mockReturnValue(registry)
  dispose = installEnvironmentNavigation(registry)
  return registry
}

afterEach(() => {
  dispose?.()
  history.replaceState(null, '', '/')
  vi.resetAllMocks()
})

const scope = () => new URL(location.href).searchParams.get('env')

describe('environment-scoped navigation', () => {
  it('selects the requested device before startup and restores each device independently', () => {
    const registry = setup('/?env=peer%262#chat/shared')
    expect(registry.getSnapshot().activeEnvironmentId).toBe(b)
    registry.setActiveEnvironment(a)
    expect([scope(), location.hash]).toEqual([a, '#chat'])
    openEnvironmentRoute(registry, a, '#chat?project=alpha')
    registry.setActiveEnvironment(b)
    expect([scope(), location.hash]).toEqual([b, '#chat/shared'])
    registry.setActiveEnvironment(a)
    expect([scope(), location.hash]).toEqual([a, '#chat?project=alpha'])
  })

  it('goes back and forward across devices even when entity ids match', async () => {
    const registry = setup('/?env=local+%2B+1#chat/shared')
    openEnvironmentRoute(registry, b, '#chat/shared')
    expect(scope()).toBe(b)
    history.back()
    await vi.waitFor(() => expect(registry.getSnapshot().activeEnvironmentId).toBe(a))
    history.forward()
    await vi.waitFor(() => expect(registry.getSnapshot().activeEnvironmentId).toBe(b))
    expect(location.hash).toBe('#chat/shared')
  })

  it.each(['/?env=removed#chat/secret', '/#chat/secret', '/#chat?project=secret'])(
    'drops the entity from an unresolvable shared URL %s', (path) => {
      const registry = setup(path)
      expect([scope(), location.hash]).toEqual([a, '#chat'])
      expect(() => openEnvironmentRoute(registry, 'removed', '#chat/shared')).toThrow()
    },
  )

  it.each([true, false])('keeps legacy links with a known owner (desktop %s)', desktop => {
    setup('/#chat/old', desktop ? [a, b] : [a], desktop)
    expect([scope(), location.hash]).toEqual([a, '#chat/old'])
  })
})

describe('targeted workbench requests', () => {
  it('uses captured native IPC even when viewing a peer and rejects unsupported writes', async () => {
    const registry = setup('/?env=peer%262#chat', [a, b], true)
    const native = vi.fn().mockResolvedValue('local')
    const release = bindEmbeddedHost(registry, native)
    await expect(invokeOnEnvironment(a, 'bots_get_snapshot')).resolves.toBe('local')
    await expect(invokeOnEnvironment(a, 'chat_send_message')).rejects.toThrow()
    expect(native).toHaveBeenCalledTimes(1)
    expect(registry.getSnapshot().activeEnvironmentId).toBe(b)
    release()
    await expect(invokeOnEnvironment(a, 'bots_get_snapshot')).rejects.toThrow()
  })

  it('rejects a mismatched identity and a result from a retired connection', async () => {
    const registry = setup('/#chat')
    const invokeRpc = vi.fn().mockResolvedValue('result')
    const session = { prepared: { environmentId: b, descriptor: { environmentId: a } }, invokeRpc }
    let connected = true
    vi.mocked(registry.getSupervisor).mockReturnValue({
      getSession: () => connected ? session : null,
    } as unknown as ReturnType<EnvironmentRegistry['getSupervisor']>)
    await expect(invokeOnEnvironment(b, 'bots_get_snapshot')).rejects.toThrow()
    expect(invokeRpc).not.toHaveBeenCalled()
    session.prepared.descriptor.environmentId = b
    const result = invokeOnEnvironment(b, 'bots_get_snapshot')
    connected = false
    await expect(result).rejects.toMatchObject({ name: 'AbortError' })
    expect(registry.getSnapshot().activeEnvironmentId).toBe(a)
  })
})
