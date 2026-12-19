import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  CLIENT_CACHE_DB_NAME,
  CLIENT_CACHE_DB_VERSION,
  CLIENT_CACHE_STORES,
  clearAllClientCaches,
  clearClientCacheStore,
  clearEnvironmentCache,
  clearVcsRefs,
  deleteClientCache,
  estimateClientCacheBytes,
  inspectClientCaches,
  isClientCacheIndexedDbAvailable,
  listClientCache,
  loadServerConfigCache,
  loadThreadSnapshotCache,
  loadVcsRefsCache,
  readClientCache,
  removeServerConfigCache,
  removeThreadSnapshotCache,
  removeVcsRefsCache,
  resetClientCacheDbForTests,
  saveServerConfigCache,
  saveThreadSnapshotCache,
  saveVcsRefsCache,
  writeClientCache,
} from './clientCacheDb'

type Listener = (event: Event) => void

class MiniEventTarget {
  private readonly listeners = new Map<string, Set<Listener>>()

  addEventListener(type: string, listener: Listener) {
    let set = this.listeners.get(type)
    if (!set) {
      set = new Set()
      this.listeners.set(type, set)
    }
    set.add(listener)
  }

  removeEventListener(type: string, listener: Listener) {
    this.listeners.get(type)?.delete(listener)
  }

  emit(type: string) {
    const event = { type } as Event
    for (const listener of [...(this.listeners.get(type) ?? [])]) {
      listener(event)
    }
  }
}

interface MockStoreData {
  records: Map<string, unknown>
  indexes: Map<string, string>
}

interface MockIndexedDbOptions {
  failOpen?: boolean
  throwInvalidStateOnce?: boolean
}

function createMockIndexedDb(options: MockIndexedDbOptions = {}) {
  const stores = new Map<string, MockStoreData>()
  let openedCount = 0
  let invalidStateRemaining = options.throwInvalidStateOnce ? 1 : 0

  function makeCursorRequest(
    storeData: MockStoreData,
    entries: Array<{ key: string; value: unknown }>,
    scheduleTxFinish: () => void,
  ) {
    const req = new MiniEventTarget() as MiniEventTarget & {
      result: unknown
      error: unknown
    }
    let idx = 0

    const step = () => {
      if (idx >= entries.length) {
        req.result = null
        req.emit('success')
        scheduleTxFinish()
        return
      }
      const current = entries[idx]
      req.result = {
        primaryKey: current.key,
        key: current.key,
        value: current.value,
        delete: () => {
          storeData.records.delete(current.key)
        },
        continue: () => {
          idx += 1
          queueMicrotask(step)
        },
      }
      req.emit('success')
    }
    queueMicrotask(step)
    return req
  }

  function makeDb(): IDBDatabase {
    const dbTarget = new MiniEventTarget()
    let closed = false

    const db = {
      name: CLIENT_CACHE_DB_NAME,
      version: CLIENT_CACHE_DB_VERSION,
      addEventListener: dbTarget.addEventListener.bind(dbTarget),
      removeEventListener: dbTarget.removeEventListener.bind(dbTarget),
      close: () => {
        closed = true
        dbTarget.emit('close')
      },
      get objectStoreNames() {
        return {
          contains: (name: string) => stores.has(name),
          [Symbol.iterator]: () => stores.keys(),
        }
      },
      createObjectStore: (name: string) => {
        const data: MockStoreData = { records: new Map(), indexes: new Map() }
        stores.set(name, data)
        return {
          get indexNames() {
            return { contains: (idxName: string) => data.indexes.has(idxName) }
          },
          createIndex: (idxName: string, keyPath: string) => {
            data.indexes.set(idxName, keyPath)
          },
        }
      },
      transaction: (storeName: string) => {
        if (closed || invalidStateRemaining > 0) {
          if (invalidStateRemaining > 0) invalidStateRemaining -= 1
          const err = new Error('The database connection is closing.')
          err.name = 'InvalidStateError'
          throw err
        }
        const storeData = stores.get(storeName)
        if (!storeData) throw new Error(`Missing object store ${storeName}`)

        const txTarget = new MiniEventTarget() as MiniEventTarget & {
          error: unknown
          objectStore: (name: string) => unknown
        }
        let pendingOps = 0
        let completionScheduled = false

        const markOpStart = () => {
          pendingOps += 1
        }
        const markOpEnd = () => {
          pendingOps -= 1
          if (pendingOps <= 0 && !completionScheduled) {
            completionScheduled = true
            queueMicrotask(() => txTarget.emit('complete'))
          }
        }
        // If only synchronous put/delete/clear calls occur without cursors, still complete.
        queueMicrotask(() => {
          if (pendingOps === 0 && !completionScheduled) {
            completionScheduled = true
            txTarget.emit('complete')
          }
        })

        const objectStoreApi = {
          get indexNames() {
            return { contains: (idxName: string) => storeData.indexes.has(idxName) }
          },
          get: (key: string) => {
            markOpStart()
            const req = new MiniEventTarget() as MiniEventTarget & { result: unknown; error: unknown }
            queueMicrotask(() => {
              req.result = storeData.records.get(key)
              req.emit('success')
              markOpEnd()
            })
            return req
          },
          put: (value: unknown, key: string) => {
            storeData.records.set(key, structuredClone(value))
          },
          delete: (key: string) => {
            storeData.records.delete(key)
          },
          clear: () => {
            storeData.records.clear()
          },
          openCursor: (_range?: unknown, direction?: IDBCursorDirection) => {
            markOpStart()
            const entries = [...storeData.records.entries()].map(([key, value]) => ({ key, value }))
            if (direction === 'prev') entries.reverse()
            return makeCursorRequest(storeData, entries, markOpEnd)
          },
          index: (idxName: string) => {
            const keyPath = storeData.indexes.get(idxName)
            if (!keyPath) throw new Error(`Missing index ${idxName}`)
            return {
              openCursor: (range?: { onlyValue?: unknown } | null, direction?: IDBCursorDirection) => {
                markOpStart()
                let entries = [...storeData.records.entries()]
                  .map(([key, value]) => ({
                    key,
                    value,
                    idxValue:
                      typeof value === 'object' && value !== null
                        ? (value as Record<string, unknown>)[keyPath]
                        : undefined,
                  }))
                  .filter((item) => item.idxValue !== undefined)

                if (range && 'onlyValue' in range) {
                  entries = entries.filter((item) => item.idxValue === range.onlyValue)
                }
                entries.sort((a, b) => {
                  const av = a.idxValue as number | string
                  const bv = b.idxValue as number | string
                  if (av < bv) return direction === 'prev' ? 1 : -1
                  if (av > bv) return direction === 'prev' ? -1 : 1
                  return 0
                })
                return makeCursorRequest(storeData, entries, markOpEnd)
              },
            }
          },
        }

        txTarget.objectStore = () => objectStoreApi
        return txTarget
      },
    }

    return db as unknown as IDBDatabase
  }

  const factory = {
    open: () => {
      openedCount += 1
      const req = new MiniEventTarget() as MiniEventTarget & {
        result: IDBDatabase | null
        error: unknown
      }
      queueMicrotask(() => {
        if (options.failOpen) {
          req.error = new Error('IndexedDB blocked')
          req.emit('error')
          return
        }
        const db = makeDb()
        req.result = db
        if (stores.size === 0) {
          req.emit('upgradeneeded')
        }
        req.emit('success')
      })
      return req
    },
  } as unknown as IDBFactory

  const keyRange = {
    only: (value: unknown) => ({ onlyValue: value }),
  } as unknown as typeof IDBKeyRange

  return {
    factory,
    keyRange,
    stores,
    getOpenedCount: () => openedCount,
  }
}

afterEach(() => {
  resetClientCacheDbForTests()
  vi.unstubAllGlobals()
})

describe('clientCacheDb', () => {
  it('creates all 7 object stores with indexes and roundtrips versioned envelopes', async () => {
    const mock = createMockIndexedDb()
    vi.stubGlobal('indexedDB', mock.factory)
    vi.stubGlobal('IDBKeyRange', mock.keyRange)

    const wrote = await writeClientCache('shell', 'env-1', { hello: 'world' }, {
      schemaVersion: 1,
      environmentId: 'env-1',
      updatedAt: 1_700_000_000_000,
      now: 1_700_000_000_000,
    })
    expect(wrote).toBe(true)

    for (const storeName of CLIENT_CACHE_STORES) {
      expect(mock.stores.has(storeName)).toBe(true)
      expect(mock.stores.get(storeName)?.indexes.has('by-updated')).toBe(true)
      expect(mock.stores.get(storeName)?.indexes.has('by-environment')).toBe(true)
    }

    const hit = await readClientCache<{ hello: string }>('shell', 'env-1', {
      schemaVersion: 1,
      now: 1_700_000_001_000,
    })
    expect(hit).toMatchObject({
      schemaVersion: 1,
      updatedAt: 1_700_000_000_000,
      environmentId: 'env-1',
      payload: { hello: 'world' },
    })
    expect(hit!.byteSize).toBeGreaterThan(0)
  })

  it('auto-discards corrupt, schema-mismatched, validator-rejected, and expired records', async () => {
    const mock = createMockIndexedDb()
    vi.stubGlobal('indexedDB', mock.factory)
    vi.stubGlobal('IDBKeyRange', mock.keyRange)

    // Bootstrap stores first
    await writeClientCache('thread', 'valid', { title: 'ok' }, {
      schemaVersion: 2,
      environmentId: 'env-a',
      updatedAt: 1_000,
      now: 1_000,
    })

    const rawStore = mock.stores.get('thread')!.records
    rawStore.set('corrupt-shape', 'not-an-envelope')
    rawStore.set('wrong-version', {
      schemaVersion: 1,
      updatedAt: 1_000,
      byteSize: 10,
      payload: { title: 'old' },
    })
    rawStore.set('bad-payload', {
      schemaVersion: 2,
      updatedAt: 1_000,
      byteSize: 10,
      payload: { missingTitle: true },
    })
    rawStore.set('expired', {
      schemaVersion: 2,
      updatedAt: 1_000,
      byteSize: 10,
      payload: { title: 'stale' },
    })

    const isTitled = (p: unknown): p is { title: string } =>
      typeof p === 'object' && p !== null && typeof (p as { title?: unknown }).title === 'string'

    expect(await readClientCache('thread', 'corrupt-shape', { schemaVersion: 2, now: 2_000 })).toBeNull()
    expect(rawStore.has('corrupt-shape')).toBe(false)

    expect(await readClientCache('thread', 'wrong-version', { schemaVersion: 2, now: 2_000 })).toBeNull()
    expect(rawStore.has('wrong-version')).toBe(false)

    expect(
      await readClientCache('thread', 'bad-payload', { schemaVersion: 2, validate: isTitled, now: 2_000 }),
    ).toBeNull()
    expect(rawStore.has('bad-payload')).toBe(false)

    expect(
      await readClientCache('thread', 'expired', { schemaVersion: 2, maxAgeMs: 500, now: 2_000 }),
    ).toBeNull()
    expect(rawStore.has('expired')).toBe(false)

    expect(
      (await readClientCache('thread', 'valid', { schemaVersion: 2, validate: isTitled, now: 2_000 }))?.payload,
    ).toEqual({ title: 'ok' })
  })

  it('enforces maxRows, maxBytes, maxAgeMs pruning and removes stale copy on oversized write', async () => {
    const mock = createMockIndexedDb()
    vi.stubGlobal('indexedDB', mock.factory)
    vi.stubGlobal('IDBKeyRange', mock.keyRange)

    // 1. maxRows pruning (keeps newest 2)
    await writeClientCache('pull-request', 'k1', 'aaa', {
      schemaVersion: 1,
      updatedAt: 100,
      now: 500,
      policy: { maxRows: 2, maxBytes: 1024, maxPayloadBytes: 128, maxAgeMs: 10_000 },
    })
    await writeClientCache('pull-request', 'k2', 'bbb', {
      schemaVersion: 1,
      updatedAt: 200,
      now: 500,
      policy: { maxRows: 2, maxBytes: 1024, maxPayloadBytes: 128, maxAgeMs: 10_000 },
    })
    await writeClientCache('pull-request', 'k3', 'ccc', {
      schemaVersion: 1,
      updatedAt: 300,
      now: 500,
      policy: { maxRows: 2, maxBytes: 1024, maxPayloadBytes: 128, maxAgeMs: 10_000 },
    })

    expect(await readClientCache('pull-request', 'k1', { schemaVersion: 1, now: 500 })).toBeNull()
    expect((await readClientCache('pull-request', 'k2', { schemaVersion: 1, now: 500 }))?.payload).toBe('bbb')
    expect((await readClientCache('pull-request', 'k3', { schemaVersion: 1, now: 500 }))?.payload).toBe('ccc')

    // 2. maxBytes pruning (budget allows only the newest 10-byte entry)
    await writeClientCache('pull-request', 'k4', '0123456789', {
      schemaVersion: 1,
      updatedAt: 400,
      now: 500,
      policy: { maxRows: 10, maxBytes: 12, maxPayloadBytes: 12, maxAgeMs: 10_000 },
    })
    expect(await readClientCache('pull-request', 'k2', { schemaVersion: 1, now: 500 })).toBeNull()
    expect(await readClientCache('pull-request', 'k3', { schemaVersion: 1, now: 500 })).toBeNull()
    expect((await readClientCache('pull-request', 'k4', { schemaVersion: 1, now: 500 }))?.payload).toBe('0123456789')

    // 3. Oversized payload skips write AND removes previous stale entry for the same key
    const oversized = await writeClientCache('pull-request', 'k4', 'x'.repeat(200), {
      schemaVersion: 1,
      updatedAt: 450,
      now: 500,
      policy: { maxRows: 10, maxBytes: 1024, maxPayloadBytes: 50, maxAgeMs: 10_000 },
    })
    expect(oversized).toBe(false)
    expect(await readClientCache('pull-request', 'k4', { schemaVersion: 1, now: 500 })).toBeNull()
  })

  it('clears one environment across all stores and clears vcs-refs per environment', async () => {
    const mock = createMockIndexedDb()
    vi.stubGlobal('indexedDB', mock.factory)
    vi.stubGlobal('IDBKeyRange', mock.keyRange)

    await saveServerConfigCache('env-a', { version: '1.0' })
    await saveServerConfigCache('env-b', { version: '2.0' })
    await saveThreadSnapshotCache('env-a', 't1', { id: 't1', messages: [] })
    await saveThreadSnapshotCache('env-b', 't1', { id: 't1', messages: [] })
    await saveVcsRefsCache('env-a', '/repo/main', { branches: ['main'] })
    await saveVcsRefsCache('env-a', '/repo/wt1', { branches: ['feat'] })
    await saveVcsRefsCache('env-b', '/repo/main', { branches: ['main'] })

    await clearVcsRefs('env-a')
    expect(await loadVcsRefsCache('env-a', '/repo/main')).toBeNull()
    expect(await loadVcsRefsCache('env-a', '/repo/wt1')).toBeNull()
    expect(await loadVcsRefsCache('env-b', '/repo/main')).toEqual({ branches: ['main'] })
    expect(await loadServerConfigCache('env-a')).toEqual({ version: '1.0' })

    await clearEnvironmentCache('env-a')
    expect(await loadServerConfigCache('env-a')).toBeNull()
    expect(await loadThreadSnapshotCache('env-a', 't1')).toBeNull()
    expect(await loadServerConfigCache('env-b')).toEqual({ version: '2.0' })
    expect(await loadThreadSnapshotCache('env-b', 't1')).toEqual({ id: 't1', messages: [] })

    await clearAllClientCaches()
    expect(await loadServerConfigCache('env-b')).toBeNull()
    expect(await loadVcsRefsCache('env-b', '/repo/main')).toBeNull()
  })

  it('supports remove helpers and recovers once from InvalidStateError', async () => {
    const mock = createMockIndexedDb({ throwInvalidStateOnce: true })
    vi.stubGlobal('indexedDB', mock.factory)
    vi.stubGlobal('IDBKeyRange', mock.keyRange)

    await saveServerConfigCache('env-r', { ok: true })
    expect(mock.getOpenedCount()).toBe(2)
    expect(await loadServerConfigCache('env-r')).toEqual({ ok: true })

    await saveThreadSnapshotCache('env-r', 't-rm', { ok: true })
    await removeThreadSnapshotCache('env-r', 't-rm')
    expect(await loadThreadSnapshotCache('env-r', 't-rm')).toBeNull()

    await saveVcsRefsCache('env-r', '/cwd', { refs: [] })
    await removeVcsRefsCache('env-r', '/cwd')
    expect(await loadVcsRefsCache('env-r', '/cwd')).toBeNull()

    await removeServerConfigCache('env-r')
    expect(await loadServerConfigCache('env-r')).toBeNull()
  })

  it('serializes delete-then-read and delete-then-write cleanly for the same key', async () => {
    const mock = createMockIndexedDb()
    vi.stubGlobal('indexedDB', mock.factory)
    vi.stubGlobal('IDBKeyRange', mock.keyRange)

    await writeClientCache('shell', 'env-seq', { seq: 1 }, { schemaVersion: 1, environmentId: 'env-seq' })
    const deletion = deleteClientCache('shell', 'env-seq')
    const afterDelete = readClientCache('shell', 'env-seq', { schemaVersion: 1 })
    const rewritten = writeClientCache('shell', 'env-seq', { seq: 2 }, { schemaVersion: 1, environmentId: 'env-seq' })
    const afterRewrite = readClientCache<{ seq: number }>('shell', 'env-seq', { schemaVersion: 1 })

    await deletion
    expect(await afterDelete).toBeNull()
    expect(await rewritten).toBe(true)
    expect((await afterRewrite)?.payload).toEqual({ seq: 2 })
  })

  it('degrades gracefully when indexedDB is unavailable or blocked', async () => {
    vi.stubGlobal('indexedDB', undefined)
    expect(isClientCacheIndexedDbAvailable()).toBe(false)

    expect(await writeClientCache('composer-draft', 'k1', { input: 'hello' }, { schemaVersion: 1 })).toBe(true)
    expect((await readClientCache<{ input: string }>('composer-draft', 'k1', { schemaVersion: 1 }))?.payload).toEqual({
      input: 'hello',
    })
    expect((await listClientCache('composer-draft', { schemaVersion: 1 })).length).toBe(1)
    await clearClientCacheStore('composer-draft')
    expect(await readClientCache('composer-draft', 'k1', { schemaVersion: 1 })).toBeNull()

    // Blocked IDB open also degrades to memory fallback without throwing
    resetClientCacheDbForTests()
    const blocked = createMockIndexedDb({ failOpen: true })
    vi.stubGlobal('indexedDB', blocked.factory)
    expect(await writeClientCache('composer-draft', 'k2', { input: 'fallback' }, { schemaVersion: 1 })).toBe(true)
    expect((await readClientCache<{ input: string }>('composer-draft', 'k2', { schemaVersion: 1 }))?.payload).toEqual({
      input: 'fallback',
    })
  })

  it('inspects per-store counts and byte sizes read-only and returns zeros when IndexedDB is unavailable', async () => {
    vi.stubGlobal('indexedDB', undefined)
    const emptyUnavailable = await inspectClientCaches()
    expect(emptyUnavailable.totalBytes).toBe(0)
    expect(emptyUnavailable.stores).toHaveLength(CLIENT_CACHE_STORES.length)
    expect(emptyUnavailable.stores.every((s) => s.count === 0 && s.bytes === 0)).toBe(true)

    resetClientCacheDbForTests()
    const blocked = createMockIndexedDb({ failOpen: true })
    vi.stubGlobal('indexedDB', blocked.factory)
    const emptyBlocked = await inspectClientCaches()
    expect(emptyBlocked.totalBytes).toBe(0)
    expect(emptyBlocked.stores.every((s) => s.count === 0 && s.bytes === 0)).toBe(true)

    resetClientCacheDbForTests()
    const mock = createMockIndexedDb()
    vi.stubGlobal('indexedDB', mock.factory)
    vi.stubGlobal('IDBKeyRange', mock.keyRange)

    const payloadA = { title: 'alpha' }
    const payloadB = { branches: ['main', 'dev'] }
    await saveThreadSnapshotCache('env-1', 't1', payloadA)
    await saveVcsRefsCache('env-1', '/repo', payloadB)

    const expectedA = estimateClientCacheBytes(payloadA)!
    const expectedB = estimateClientCacheBytes(payloadB)!
    const summary = await inspectClientCaches()
    expect(summary.totalBytes).toBe(expectedA + expectedB)
    expect(summary.stores.find((s) => s.store === 'thread')).toEqual({
      store: 'thread',
      count: 1,
      bytes: expectedA,
    })
    expect(summary.stores.find((s) => s.store === 'vcs-refs')).toEqual({
      store: 'vcs-refs',
      count: 1,
      bytes: expectedB,
    })

    // Clearing removes all entries and subsequent inspection reports zeros
    await clearAllClientCaches()
    const cleared = await inspectClientCaches()
    expect(cleared.totalBytes).toBe(0)
    expect(cleared.stores.every((s) => s.count === 0 && s.bytes === 0)).toBe(true)
  })
})
