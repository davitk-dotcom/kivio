// Unified bounded browser IndexedDB cache store for non-sensitive client caches.
//
// Invariants:
// - Never store credentials, secrets, tokens, or API keys here.
// - Every stored record uses a versioned envelope `{ schemaVersion, updatedAt, byteSize, payload }`
//   (with optional `environmentId`) and auto-discards corrupt, incompatible, or expired records.
// - Enforces per-store bounded row count, byte budget, payload cap, and max-age pruning.
// - Degrades gracefully to an in-memory fallback store when `indexedDB` is unavailable or blocked.

export const CLIENT_CACHE_DB_NAME = 'kivio:client-cache'
export const CLIENT_CACHE_DB_VERSION = 1

export const CLIENT_CACHE_STORES = [
  'shell',
  'thread',
  'server-config',
  'vcs-refs',
  'pull-request',
  'project-favicon',
  'composer-draft',
] as const

export type ClientCacheStoreName = (typeof CLIENT_CACHE_STORES)[number]

const UPDATED_INDEX_NAME = 'by-updated'
const ENVIRONMENT_INDEX_NAME = 'by-environment'

const DAY_MS = 24 * 60 * 60 * 1000
const MIB = 1024 * 1024

export interface ClientCacheStorePolicy {
  readonly maxRows: number
  readonly maxBytes: number
  readonly maxPayloadBytes: number
  readonly maxAgeMs: number
}

export const CLIENT_CACHE_STORE_POLICIES: Readonly<Record<ClientCacheStoreName, ClientCacheStorePolicy>> = {
  shell: {
    maxRows: 64,
    maxBytes: 32 * MIB,
    maxPayloadBytes: 8 * MIB,
    maxAgeMs: 30 * DAY_MS,
  },
  thread: {
    maxRows: 256,
    maxBytes: 32 * MIB,
    maxPayloadBytes: 4 * MIB,
    maxAgeMs: 30 * DAY_MS,
  },
  'server-config': {
    maxRows: 64,
    maxBytes: 4 * MIB,
    maxPayloadBytes: 512 * 1024,
    maxAgeMs: 30 * DAY_MS,
  },
  'vcs-refs': {
    maxRows: 256,
    maxBytes: 16 * MIB,
    maxPayloadBytes: 2 * MIB,
    maxAgeMs: 30 * DAY_MS,
  },
  'pull-request': {
    maxRows: 256,
    maxBytes: 32 * MIB,
    maxPayloadBytes: 4 * MIB,
    maxAgeMs: 30 * DAY_MS,
  },
  'project-favicon': {
    maxRows: 256,
    maxBytes: 8 * MIB,
    maxPayloadBytes: 128 * 1024,
    maxAgeMs: 30 * DAY_MS,
  },
  'composer-draft': {
    maxRows: 128,
    maxBytes: 8 * MIB,
    maxPayloadBytes: 512 * 1024,
    maxAgeMs: 14 * DAY_MS,
  },
}

export interface ClientCacheEnvelope<T = unknown> {
  readonly schemaVersion: number
  readonly updatedAt: number
  readonly byteSize: number
  readonly environmentId?: string
  readonly payload: T
}

export interface ReadClientCacheOptions<T> {
  readonly schemaVersion: number
  readonly maxAgeMs?: number
  readonly validate?: (payload: unknown) => payload is T
  readonly now?: number
}

export interface WriteClientCacheOptions {
  readonly schemaVersion: number
  readonly environmentId?: string
  readonly updatedAt?: number
  readonly policy?: Partial<ClientCacheStorePolicy>
  readonly now?: number
}

export interface ListClientCacheOptions<T> extends ReadClientCacheOptions<T> {
  readonly environmentId?: string
}

const textEncoder = typeof TextEncoder !== 'undefined' ? new TextEncoder() : null

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function measureUtf8Bytes(text: string): number {
  if (textEncoder) return textEncoder.encode(text).byteLength
  return text.length * 2
}

export function estimateClientCacheBytes(payload: unknown): number | null {
  if (typeof payload === 'string') return measureUtf8Bytes(payload)
  try {
    const encoded = JSON.stringify(payload)
    return encoded === undefined ? 0 : measureUtf8Bytes(encoded)
  } catch {
    return null
  }
}

function isEnvelopeShape(value: unknown): value is ClientCacheEnvelope<unknown> {
  if (!isRecord(value)) return false
  if (typeof value.schemaVersion !== 'number' || !Number.isFinite(value.schemaVersion)) return false
  if (typeof value.updatedAt !== 'number' || !Number.isFinite(value.updatedAt)) return false
  if (typeof value.byteSize !== 'number' || !Number.isFinite(value.byteSize) || value.byteSize < 0) {
    return false
  }
  if (value.environmentId !== undefined && typeof value.environmentId !== 'string') return false
  return 'payload' in value
}

function validateEnvelope<T>(
  raw: unknown,
  storeName: ClientCacheStoreName,
  options: ReadClientCacheOptions<T>,
): ClientCacheEnvelope<T> | null {
  if (!isEnvelopeShape(raw)) return null
  if (raw.schemaVersion !== options.schemaVersion) return null
  const now = options.now ?? Date.now()
  const maxAgeMs = options.maxAgeMs ?? CLIENT_CACHE_STORE_POLICIES[storeName].maxAgeMs
  if (maxAgeMs >= 0 && now - raw.updatedAt > maxAgeMs) return null
  if (options.validate && !options.validate(raw.payload)) return null
  return raw as ClientCacheEnvelope<T>
}

function resolvePolicy(
  storeName: ClientCacheStoreName,
  override?: Partial<ClientCacheStorePolicy>,
): ClientCacheStorePolicy {
  const base = CLIENT_CACHE_STORE_POLICIES[storeName]
  if (!override) return base
  return {
    maxRows: override.maxRows ?? base.maxRows,
    maxBytes: override.maxBytes ?? base.maxBytes,
    maxPayloadBytes: override.maxPayloadBytes ?? base.maxPayloadBytes,
    maxAgeMs: override.maxAgeMs ?? base.maxAgeMs,
  }
}

// --- Connection management & fallback state ---

let activeFactory: IDBFactory | null = null
let activeDb: IDBDatabase | null = null
let openingPromise: Promise<IDBDatabase | null> | null = null
let idbBlockedForFactory: IDBFactory | null = null

const memoryFallback = new Map<ClientCacheStoreName, Map<string, ClientCacheEnvelope>>()
const keyChains = new Map<string, Promise<void>>()
const storeBarriers = new Map<ClientCacheStoreName, Promise<void>>()

function getGlobalIndexedDb(): IDBFactory | null {
  try {
    const factory = typeof globalThis !== 'undefined' ? globalThis.indexedDB : undefined
    return factory && typeof factory.open === 'function' ? factory : null
  } catch {
    return null
  }
}

export function isClientCacheIndexedDbAvailable(): boolean {
  const factory = getGlobalIndexedDb()
  return factory !== null && idbBlockedForFactory !== factory
}

function getFallbackStore(storeName: ClientCacheStoreName): Map<string, ClientCacheEnvelope> {
  let store = memoryFallback.get(storeName)
  if (!store) {
    store = new Map()
    memoryFallback.set(storeName, store)
  }
  return store
}

function syncFactoryChange(factory: IDBFactory | null): void {
  if (factory !== activeFactory) {
    if (activeDb) {
      try {
        activeDb.close()
      } catch {
        // Ignore close errors on stale handles.
      }
    }
    activeDb = null
    openingPromise = null
    activeFactory = factory
  }
}

function ensureObjectStores(db: IDBDatabase): void {
  for (const storeName of CLIENT_CACHE_STORES) {
    let store: IDBObjectStore
    if (!db.objectStoreNames.contains(storeName)) {
      store = db.createObjectStore(storeName)
    } else {
      continue
    }
    if (!store.indexNames.contains(UPDATED_INDEX_NAME)) {
      store.createIndex(UPDATED_INDEX_NAME, 'updatedAt', { unique: false })
    }
    if (!store.indexNames.contains(ENVIRONMENT_INDEX_NAME)) {
      store.createIndex(ENVIRONMENT_INDEX_NAME, 'environmentId', { unique: false })
    }
  }
}

function openDatabase(factory: IDBFactory): Promise<IDBDatabase | null> {
  return new Promise<IDBDatabase | null>((resolve) => {
    let settled = false
    const finish = (db: IDBDatabase | null) => {
      if (settled) return
      settled = true
      resolve(db)
    }

    try {
      const request = factory.open(CLIENT_CACHE_DB_NAME, CLIENT_CACHE_DB_VERSION)
      request.addEventListener('upgradeneeded', () => {
        try {
          ensureObjectStores(request.result)
        } catch {
          // Handled by abort/error on the open request.
        }
      })
      request.addEventListener('success', () => {
        const db = request.result
        db.addEventListener('close', () => {
          if (activeDb === db) activeDb = null
        })
        db.addEventListener('versionchange', () => {
          if (activeDb === db) activeDb = null
          try {
            db.close()
          } catch {
            // Ignore close errors on versionchange.
          }
        })
        finish(db)
      })
      request.addEventListener('error', () => {
        idbBlockedForFactory = factory
        finish(null)
      })
      request.addEventListener('blocked', () => {
        finish(null)
      })
    } catch {
      idbBlockedForFactory = factory
      finish(null)
    }
  })
}

async function getDatabase(): Promise<IDBDatabase | null> {
  const factory = getGlobalIndexedDb()
  syncFactoryChange(factory)
  if (!factory || idbBlockedForFactory === factory) return null
  if (activeDb) return activeDb
  if (!openingPromise) {
    openingPromise = openDatabase(factory).then((db) => {
      if (activeFactory === factory) {
        activeDb = db
      } else if (db) {
        try {
          db.close()
        } catch {
          // Ignore close errors.
        }
      }
      openingPromise = null
      return activeFactory === factory ? activeDb : null
    })
  }
  return openingPromise
}

function isInvalidStateError(error: unknown): boolean {
  if (error instanceof DOMException && error.name === 'InvalidStateError') return true
  if (error instanceof Error && (error.name === 'InvalidStateError' || error.message.includes('InvalidStateError'))) {
    return true
  }
  return typeof error === 'object' && error !== null && (error as { name?: unknown }).name === 'InvalidStateError'
}

async function withDatabase<T>(
  run: (db: IDBDatabase) => Promise<T>,
  fallback: () => T,
): Promise<T> {
  const db = await getDatabase()
  if (!db) return fallback()
  try {
    return await run(db)
  } catch (error) {
    if (isInvalidStateError(error)) {
      if (activeDb === db) activeDb = null
      const reopened = await getDatabase()
      if (reopened) {
        try {
          return await run(reopened)
        } catch {
          return fallback()
        }
      }
    }
    return fallback()
  }
}

// --- Operation ordering (per-key chains + store barriers) ---

function enqueueKeyOp<T>(
  storeName: ClientCacheStoreName,
  key: string,
  op: () => Promise<T>,
): Promise<T> {
  const chainKey = `${storeName}\0${key}`
  const prevBarrier = storeBarriers.get(storeName)
  const prevKey = keyChains.get(chainKey)
  const wait = prevBarrier && prevKey
    ? Promise.all([prevBarrier, prevKey]).then(() => {})
    : prevBarrier ?? prevKey ?? Promise.resolve()

  const run = wait.then(op)
  const settled = run.then(() => {}, () => {})
  keyChains.set(chainKey, settled)
  void settled.then(() => {
    if (keyChains.get(chainKey) === settled) keyChains.delete(chainKey)
  })
  return run
}

function enqueueStoreOp<T>(
  storeName: ClientCacheStoreName,
  op: () => Promise<T>,
): Promise<T> {
  const prefix = `${storeName}\0`
  const pending: Promise<void>[] = []
  const prevBarrier = storeBarriers.get(storeName)
  if (prevBarrier) pending.push(prevBarrier)
  for (const [chainKey, promise] of keyChains) {
    if (chainKey.startsWith(prefix)) pending.push(promise)
  }

  const wait = pending.length > 0 ? Promise.all(pending).then(() => {}) : Promise.resolve()
  const run = wait.then(op)
  const settled = run.then(() => {}, () => {})
  storeBarriers.set(storeName, settled)
  void settled.then(() => {
    if (storeBarriers.get(storeName) === settled) storeBarriers.delete(storeName)
  })
  return run
}

// --- Low-level IDB transaction helpers ---

function idbRead(db: IDBDatabase, storeName: ClientCacheStoreName, key: string): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(storeName, 'readonly')
    const req = tx.objectStore(storeName).get(key)
    req.addEventListener('success', () => resolve(req.result))
    req.addEventListener('error', () => reject(req.error ?? new Error('IndexedDB read failed')))
    tx.addEventListener('abort', () => reject(tx.error ?? new Error('IndexedDB read aborted')))
  })
}

function idbDelete(db: IDBDatabase, storeName: ClientCacheStoreName, key: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(storeName, 'readwrite')
    tx.addEventListener('complete', () => resolve())
    tx.addEventListener('abort', () => reject(tx.error ?? new Error('IndexedDB delete aborted')))
    tx.objectStore(storeName).delete(key)
  })
}

function idbClear(db: IDBDatabase, storeName: ClientCacheStoreName): Promise<void> {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(storeName, 'readwrite')
    tx.addEventListener('complete', () => resolve())
    tx.addEventListener('abort', () => reject(tx.error ?? new Error('IndexedDB clear aborted')))
    tx.objectStore(storeName).clear()
  })
}

function idbDeleteByEnvironment(
  db: IDBDatabase,
  storeName: ClientCacheStoreName,
  environmentId: string,
): Promise<void> {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(storeName, 'readwrite')
    tx.addEventListener('complete', () => resolve())
    tx.addEventListener('abort', () => reject(tx.error ?? new Error('IndexedDB environment clear aborted')))

    const store = tx.objectStore(storeName)
    const useIndex =
      typeof IDBKeyRange !== 'undefined' &&
      store.indexNames.contains(ENVIRONMENT_INDEX_NAME)

    const cursorReq = useIndex
      ? store.index(ENVIRONMENT_INDEX_NAME).openCursor(IDBKeyRange.only(environmentId))
      : store.openCursor()

    cursorReq.addEventListener('error', () => {
      reject(cursorReq.error ?? new Error('IndexedDB cursor failed'))
    })
    cursorReq.addEventListener('success', () => {
      const cursor = cursorReq.result
      if (!cursor) return
      if (useIndex || (isRecord(cursor.value) && cursor.value.environmentId === environmentId)) {
        cursor.delete()
      }
      cursor.continue()
    })
  })
}

function idbPutAndPrune(
  db: IDBDatabase,
  storeName: ClientCacheStoreName,
  key: string,
  envelope: ClientCacheEnvelope,
  policy: ClientCacheStorePolicy,
  now: number,
): Promise<void> {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(storeName, 'readwrite')
    tx.addEventListener('complete', () => resolve())
    tx.addEventListener('abort', () => reject(tx.error ?? new Error('IndexedDB write aborted')))

    const store = tx.objectStore(storeName)
    store.put(envelope, key)

    if (store.indexNames.contains(UPDATED_INDEX_NAME)) {
      const cursorReq = store.index(UPDATED_INDEX_NAME).openCursor(null, 'prev')
      let keptRows = 0
      let keptBytes = 0
      cursorReq.addEventListener('error', () => {
        reject(cursorReq.error ?? new Error('IndexedDB prune cursor failed'))
      })
      cursorReq.addEventListener('success', () => {
        const cursor = cursorReq.result
        if (!cursor) return
        const value: unknown = cursor.value
        if (!isEnvelopeShape(value)) {
          cursor.delete()
          cursor.continue()
          return
        }
        const expired = policy.maxAgeMs >= 0 && now - value.updatedAt > policy.maxAgeMs
        if (expired || keptRows + 1 > policy.maxRows || keptBytes + value.byteSize > policy.maxBytes) {
          cursor.delete()
        } else {
          keptRows += 1
          keptBytes += value.byteSize
        }
        cursor.continue()
      })
    } else {
      const entries: Array<{ key: IDBValidKey; updatedAt: number; byteSize: number; corrupt: boolean }> = []
      const cursorReq = store.openCursor()
      cursorReq.addEventListener('error', () => {
        reject(cursorReq.error ?? new Error('IndexedDB fallback prune cursor failed'))
      })
      cursorReq.addEventListener('success', () => {
        const cursor = cursorReq.result
        if (cursor) {
          const value: unknown = cursor.value
          if (!isEnvelopeShape(value)) {
            entries.push({ key: cursor.primaryKey, updatedAt: -Infinity, byteSize: 0, corrupt: true })
          } else {
            entries.push({
              key: cursor.primaryKey,
              updatedAt: value.updatedAt,
              byteSize: value.byteSize,
              corrupt: false,
            })
          }
          cursor.continue()
          return
        }
        entries.sort((a, b) => b.updatedAt - a.updatedAt)
        let keptRows = 0
        let keptBytes = 0
        for (const item of entries) {
          const expired = policy.maxAgeMs >= 0 && now - item.updatedAt > policy.maxAgeMs
          if (item.corrupt || expired || keptRows + 1 > policy.maxRows || keptBytes + item.byteSize > policy.maxBytes) {
            store.delete(item.key)
          } else {
            keptRows += 1
            keptBytes += item.byteSize
          }
        }
      })
    }
  })
}

function idbListAll(
  db: IDBDatabase,
  storeName: ClientCacheStoreName,
  environmentId?: string,
): Promise<Array<{ key: string; raw: unknown }>> {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(storeName, 'readonly')
    const store = tx.objectStore(storeName)
    const results: Array<{ key: string; raw: unknown }> = []
    const useIndex =
      environmentId !== undefined &&
      typeof IDBKeyRange !== 'undefined' &&
      store.indexNames.contains(ENVIRONMENT_INDEX_NAME)

    const cursorReq = useIndex
      ? store.index(ENVIRONMENT_INDEX_NAME).openCursor(IDBKeyRange.only(environmentId))
      : store.openCursor()

    cursorReq.addEventListener('error', () => reject(cursorReq.error ?? new Error('IndexedDB list failed')))
    tx.addEventListener('abort', () => reject(tx.error ?? new Error('IndexedDB list aborted')))
    cursorReq.addEventListener('success', () => {
      const cursor = cursorReq.result
      if (!cursor) {
        resolve(results)
        return
      }
      if (typeof cursor.primaryKey === 'string') {
        if (environmentId === undefined || useIndex || (isRecord(cursor.value) && cursor.value.environmentId === environmentId)) {
          results.push({ key: cursor.primaryKey, raw: cursor.value })
        }
      }
      cursor.continue()
    })
  })
}

// --- Fallback memory store helpers ---

function pruneFallbackStore(
  store: Map<string, ClientCacheEnvelope>,
  policy: ClientCacheStorePolicy,
  now: number,
): void {
  const entries = [...store.entries()].sort((a, b) => b[1].updatedAt - a[1].updatedAt)
  let keptRows = 0
  let keptBytes = 0
  for (const [key, entry] of entries) {
    const expired = policy.maxAgeMs >= 0 && now - entry.updatedAt > policy.maxAgeMs
    if (expired || keptRows + 1 > policy.maxRows || keptBytes + entry.byteSize > policy.maxBytes) {
      store.delete(key)
    } else {
      keptRows += 1
      keptBytes += entry.byteSize
    }
  }
}

/**
 * Synchronous reader against the in-memory fallback store ONLY when IndexedDB is unavailable.
 * Returns `null` when IndexedDB is active so callers use async IDB reads instead.
 */
export function readClientCacheFallbackSync<T>(
  storeName: ClientCacheStoreName,
  key: string,
  options: ReadClientCacheOptions<T>,
): ClientCacheEnvelope<T> | null {
  if (isClientCacheIndexedDbAvailable()) return null
  const store = memoryFallback.get(storeName)
  if (!store || !store.has(key)) return null
  const raw = store.get(key)
  const valid = validateEnvelope(raw, storeName, options)
  if (!valid) {
    store.delete(key)
    return null
  }
  return valid
}

/**
 * Synchronous list reader against the in-memory fallback store ONLY when IndexedDB is unavailable.
 */
export function listClientCacheFallbackSync<T>(
  storeName: ClientCacheStoreName,
  options: ListClientCacheOptions<T>,
): Array<{ key: string; entry: ClientCacheEnvelope<T> }> {
  if (isClientCacheIndexedDbAvailable()) return []
  const store = memoryFallback.get(storeName)
  if (!store) return []
  const out: Array<{ key: string; entry: ClientCacheEnvelope<T> }> = []
  for (const [key, raw] of [...store.entries()]) {
    if (options.environmentId !== undefined && raw.environmentId !== options.environmentId) continue
    const valid = validateEnvelope(raw, storeName, options)
    if (!valid) {
      store.delete(key)
      continue
    }
    out.push({ key, entry: valid })
  }
  return out
}

// --- Public CRUD & lifecycle API ---

export function readClientCache<T>(
  storeName: ClientCacheStoreName,
  key: string,
  options: ReadClientCacheOptions<T>,
): Promise<ClientCacheEnvelope<T> | null> {
  return enqueueKeyOp(storeName, key, async () => {
    const readFallback = (): ClientCacheEnvelope<T> | null => {
      const store = memoryFallback.get(storeName)
      if (!store || !store.has(key)) return null
      const valid = validateEnvelope(store.get(key), storeName, options)
      if (!valid) {
        store.delete(key)
        return null
      }
      return valid
    }

    return withDatabase(async (db) => {
      const raw = await idbRead(db, storeName, key)
      if (raw === undefined) return null
      const valid = validateEnvelope(raw, storeName, options)
      if (!valid) {
        try {
          await idbDelete(db, storeName, key)
        } catch {
          // Best-effort cleanup of corrupt/incompatible/expired record.
        }
        return null
      }
      return valid
    }, readFallback)
  })
}

export function writeClientCache<T>(
  storeName: ClientCacheStoreName,
  key: string,
  payload: T,
  options: WriteClientCacheOptions,
): Promise<boolean> {
  const policy = resolvePolicy(storeName, options.policy)
  const now = options.now ?? Date.now()
  const updatedAt = options.updatedAt ?? now
  const byteSize = estimateClientCacheBytes(payload)

  // Keep memory fallback immediately consistent when IndexedDB is unavailable.
  if (!isClientCacheIndexedDbAvailable()) {
    const store = getFallbackStore(storeName)
    if (byteSize === null || byteSize > policy.maxPayloadBytes || byteSize > policy.maxBytes) {
      store.delete(key)
      return Promise.resolve(false)
    }
    const envelope: ClientCacheEnvelope<T> = {
      schemaVersion: options.schemaVersion,
      updatedAt,
      byteSize,
      ...(options.environmentId !== undefined ? { environmentId: options.environmentId } : {}),
      payload,
    }
    store.set(key, envelope)
    pruneFallbackStore(store, policy, now)
    return Promise.resolve(store.has(key))
  }

  return enqueueKeyOp(storeName, key, async () => {
    if (byteSize === null || byteSize > policy.maxPayloadBytes || byteSize > policy.maxBytes) {
      // Do not leave a stale older entry behind when the latest value exceeds the payload cap.
      await withDatabase(
        (db) => idbDelete(db, storeName, key),
        () => {
          memoryFallback.get(storeName)?.delete(key)
        },
      )
      return false
    }

    const envelope: ClientCacheEnvelope<T> = {
      schemaVersion: options.schemaVersion,
      updatedAt,
      byteSize,
      ...(options.environmentId !== undefined ? { environmentId: options.environmentId } : {}),
      payload,
    }

    return withDatabase(
      async (db) => {
        await idbPutAndPrune(db, storeName, key, envelope, policy, now)
        return true
      },
      () => {
        const store = getFallbackStore(storeName)
        store.set(key, envelope)
        pruneFallbackStore(store, policy, now)
        return store.has(key)
      },
    )
  })
}

export function deleteClientCache(storeName: ClientCacheStoreName, key: string): Promise<void> {
  memoryFallback.get(storeName)?.delete(key)
  if (!isClientCacheIndexedDbAvailable()) return Promise.resolve()
  return enqueueKeyOp(storeName, key, () =>
    withDatabase(
      (db) => idbDelete(db, storeName, key),
      () => {
        memoryFallback.get(storeName)?.delete(key)
      },
    ),
  )
}

export function listClientCache<T>(
  storeName: ClientCacheStoreName,
  options: ListClientCacheOptions<T>,
): Promise<Array<{ key: string; entry: ClientCacheEnvelope<T> }>> {
  return enqueueStoreOp(storeName, () => {
    const listFallback = (): Array<{ key: string; entry: ClientCacheEnvelope<T> }> => {
      const store = memoryFallback.get(storeName)
      if (!store) return []
      const out: Array<{ key: string; entry: ClientCacheEnvelope<T> }> = []
      for (const [key, raw] of [...store.entries()]) {
        if (options.environmentId !== undefined && raw.environmentId !== options.environmentId) continue
        const valid = validateEnvelope(raw, storeName, options)
        if (!valid) {
          store.delete(key)
          continue
        }
        out.push({ key, entry: valid })
      }
      return out
    }

    return withDatabase(async (db) => {
      const rows = await idbListAll(db, storeName, options.environmentId)
      const validRows: Array<{ key: string; entry: ClientCacheEnvelope<T> }> = []
      const discardKeys: string[] = []

      for (const row of rows) {
        const valid = validateEnvelope(row.raw, storeName, options)
        if (valid) {
          validRows.push({ key: row.key, entry: valid })
        } else {
          discardKeys.push(row.key)
        }
      }

      if (discardKeys.length > 0) {
        await Promise.all(
          discardKeys.map((badKey) => idbDelete(db, storeName, badKey).catch(() => {})),
        )
      }

      return validRows
    }, listFallback)
  })
}

export function clearClientCacheStore(storeName: ClientCacheStoreName): Promise<void> {
  memoryFallback.get(storeName)?.clear()
  if (!isClientCacheIndexedDbAvailable()) return Promise.resolve()
  return enqueueStoreOp(storeName, () =>
    withDatabase(
      (db) => idbClear(db, storeName),
      () => {
        memoryFallback.get(storeName)?.clear()
      },
    ),
  )
}

export function deleteClientCacheByEnvironment(
  storeName: ClientCacheStoreName,
  environmentId: string,
): Promise<void> {
  const store = memoryFallback.get(storeName)
  if (store) {
    for (const [key, entry] of [...store.entries()]) {
      if (entry.environmentId === environmentId) store.delete(key)
    }
  }
  if (!isClientCacheIndexedDbAvailable()) return Promise.resolve()
  return enqueueStoreOp(storeName, () =>
    withDatabase(
      (db) => idbDeleteByEnvironment(db, storeName, environmentId),
      () => {
        const fallback = memoryFallback.get(storeName)
        if (!fallback) return
        for (const [key, entry] of [...fallback.entries()]) {
          if (entry.environmentId === environmentId) fallback.delete(key)
        }
      },
    ),
  )
}

export async function clearEnvironmentCache(environmentId: string): Promise<void> {
  await Promise.all(
    CLIENT_CACHE_STORES.map((storeName) => deleteClientCacheByEnvironment(storeName, environmentId)),
  )
}

export async function clearAllClientCaches(): Promise<void> {
  await Promise.all(CLIENT_CACHE_STORES.map((storeName) => clearClientCacheStore(storeName)))
}

export interface ClientCacheStoreSummary {
  readonly store: ClientCacheStoreName
  readonly count: number
  readonly bytes: number
}

export interface ClientCacheInspectionSummary {
  readonly stores: ClientCacheStoreSummary[]
  readonly totalBytes: number
}

function summarizeRawRecords(records: Iterable<unknown>): { count: number; bytes: number } {
  let count = 0
  let bytes = 0
  for (const raw of records) {
    count += 1
    if (isEnvelopeShape(raw)) {
      bytes += raw.byteSize
    } else {
      bytes += estimateClientCacheBytes(raw) ?? 0
    }
  }
  return { count, bytes }
}

function inspectFallbackStore(storeName: ClientCacheStoreName): ClientCacheStoreSummary {
  const store = memoryFallback.get(storeName)
  if (!store || store.size === 0) return { store: storeName, count: 0, bytes: 0 }
  const { count, bytes } = summarizeRawRecords(store.values())
  return { store: storeName, count, bytes }
}

/**
 * Read-only summary of cached entry counts and approximate byte sizes across all stores.
 * Never mutates records and degrades gracefully to zeros when IndexedDB is unavailable.
 */
export async function inspectClientCaches(): Promise<ClientCacheInspectionSummary> {
  if (!isClientCacheIndexedDbAvailable()) {
    const stores = CLIENT_CACHE_STORES.map((storeName) => inspectFallbackStore(storeName))
    const totalBytes = stores.reduce((sum, item) => sum + item.bytes, 0)
    return { stores, totalBytes }
  }

  const stores = await Promise.all(
    CLIENT_CACHE_STORES.map((storeName) =>
      enqueueStoreOp(storeName, () =>
        withDatabase(
          async (db) => {
            const rows = await idbListAll(db, storeName)
            const { count, bytes } = summarizeRawRecords(rows.map((row) => row.raw))
            return { store: storeName, count, bytes }
          },
          () => inspectFallbackStore(storeName),
        ),
      ),
    ),
  )

  const totalBytes = stores.reduce((sum, item) => sum + item.bytes, 0)
  return { stores, totalBytes }
}

// --- Typed convenience helpers for environment-scoped stores ---

const SERVER_CONFIG_SCHEMA_VERSION = 1
const THREAD_SNAPSHOT_SCHEMA_VERSION = 1
const VCS_REFS_SCHEMA_VERSION = 1

function threadSnapshotKey(environmentId: string, threadId: string): string {
  return `${environmentId}:${threadId}`
}

function vcsRefsKey(environmentId: string, cwd: string): string {
  return `${environmentId}:${cwd}`
}

export async function loadServerConfigCache<T>(
  environmentId: string,
  options?: { validate?: (payload: unknown) => payload is T; maxAgeMs?: number; now?: number },
): Promise<T | null> {
  const hit = await readClientCache<T>('server-config', environmentId, {
    schemaVersion: SERVER_CONFIG_SCHEMA_VERSION,
    ...options,
  })
  return hit ? hit.payload : null
}

export function saveServerConfigCache<T>(
  environmentId: string,
  config: T,
  options?: { updatedAt?: number; now?: number },
): Promise<boolean> {
  return writeClientCache('server-config', environmentId, config, {
    schemaVersion: SERVER_CONFIG_SCHEMA_VERSION,
    environmentId,
    ...options,
  })
}

export function removeServerConfigCache(environmentId: string): Promise<void> {
  return deleteClientCache('server-config', environmentId)
}

export async function loadThreadSnapshotCache<T>(
  environmentId: string,
  threadId: string,
  options?: { validate?: (payload: unknown) => payload is T; maxAgeMs?: number; now?: number },
): Promise<T | null> {
  const hit = await readClientCache<T>('thread', threadSnapshotKey(environmentId, threadId), {
    schemaVersion: THREAD_SNAPSHOT_SCHEMA_VERSION,
    ...options,
  })
  return hit ? hit.payload : null
}

export function saveThreadSnapshotCache<T>(
  environmentId: string,
  threadId: string,
  snapshot: T,
  options?: { updatedAt?: number; now?: number },
): Promise<boolean> {
  return writeClientCache('thread', threadSnapshotKey(environmentId, threadId), snapshot, {
    schemaVersion: THREAD_SNAPSHOT_SCHEMA_VERSION,
    environmentId,
    ...options,
  })
}

export function removeThreadSnapshotCache(environmentId: string, threadId: string): Promise<void> {
  return deleteClientCache('thread', threadSnapshotKey(environmentId, threadId))
}

export async function loadVcsRefsCache<T>(
  environmentId: string,
  cwd: string,
  options?: { validate?: (payload: unknown) => payload is T; maxAgeMs?: number; now?: number },
): Promise<T | null> {
  const hit = await readClientCache<T>('vcs-refs', vcsRefsKey(environmentId, cwd), {
    schemaVersion: VCS_REFS_SCHEMA_VERSION,
    ...options,
  })
  return hit ? hit.payload : null
}

export function saveVcsRefsCache<T>(
  environmentId: string,
  cwd: string,
  refs: T,
  options?: { updatedAt?: number; now?: number },
): Promise<boolean> {
  return writeClientCache('vcs-refs', vcsRefsKey(environmentId, cwd), refs, {
    schemaVersion: VCS_REFS_SCHEMA_VERSION,
    environmentId,
    ...options,
  })
}

export function removeVcsRefsCache(environmentId: string, cwd: string): Promise<void> {
  return deleteClientCache('vcs-refs', vcsRefsKey(environmentId, cwd))
}

/**
 * Git ref mutations can affect linked worktrees cached under distinct cwd keys,
 * so clear all `vcs-refs` records belonging to `environmentId`.
 */
export function clearVcsRefs(environmentId: string): Promise<void> {
  return deleteClientCacheByEnvironment('vcs-refs', environmentId)
}

/** Test-only helper: closes any open IDB connection and resets in-memory fallback/queues. */
export function resetClientCacheDbForTests({ clearMemory = true } = {}): void {
  if (activeDb) {
    try {
      activeDb.close()
    } catch {
      // Ignore close errors.
    }
  }
  activeDb = null
  activeFactory = null
  openingPromise = null
  idbBlockedForFactory = null
  keyChains.clear()
  storeBarriers.clear()
  if (clearMemory) memoryFallback.clear()
}
