import { useLayoutEffect } from 'react'
import type { EnvironmentRegistry } from './registry'

type Navigator = (id: string, hash: string) => void
const navigators = new WeakMap<EnvironmentRegistry, Navigator>()

function available(registry: EnvironmentRegistry, id: string) {
  return registry.getSnapshot().entries.some(entry => entry.enabled && entry.target.environmentId === id)
}

function writeRoute(id: string, hash: string, push = false) {
  const url = new URL(location.href)
  if (id) url.searchParams.set('env', id)
  else url.searchParams.delete('env')
  url.hash = hash
  const path = url.pathname + url.search + url.hash
  if (push) history.pushState(history.state, '', path)
  else history.replaceState(history.state, '', path)
}

export function openEnvironmentRoute(registry: EnvironmentRegistry, id: string, hash: string) {
  if (!available(registry, id)) throw new Error('Device is unavailable')
  const navigate = navigators.get(registry)
  if (navigate) navigate(id, hash)
  else {
    writeRoute(id, hash)
    registry.setActiveEnvironment(id)
  }
}

// Bind the page before installing any view-dependent API bridge. Query parameter
// scope survives hash-only changes and keeps persisted legacy chat routes intact.
export function installEnvironmentNavigation(registry: EnvironmentRegistry) {
  const remembered = new Map<string, string>()
  let active = registry.getSnapshot().activeEnvironmentId
  let pending: string | undefined
  const sync = () => {
    const snapshot = registry.getSnapshot()
    const next = snapshot.activeEnvironmentId
    if (active === next) return
    if (available(registry, active)) remembered.set(active, location.hash)
    else remembered.delete(active)
    active = next
    writeRoute(available(registry, next) ? next : '', pending ?? remembered.get(next) ?? '#chat', pending !== undefined)
  }
  const navigate: Navigator = (id, hash) => {
    if (active === id) {
      if (location.hash !== hash) location.hash = hash
      return
    }
    pending = hash
    try { registry.setActiveEnvironment(id) } finally { pending = undefined }
  }
  const restore = () => {
    const requested = new URL(location.href).searchParams.get('env')
    if (requested && available(registry, requested)) {
      if (requested !== active) {
        active = requested
        registry.setActiveEnvironment(active)
      }
    } else if (requested) {
      // A stale bookmark must not apply its entity id to the next available device.
      writeRoute(available(registry, active) ? active : '', '#chat')
    } else if (available(registry, active)) {
      // Desktop's legacy launch hash belongs to its local host. A shared
      // browser bookmark without a host cannot identify one of several peers.
      const snapshot = registry.getSnapshot()
      const ambiguous = !snapshot.primaryLocalEnvironmentId && snapshot.entries.length > 1 &&
        /^#chat[/?]/.test(location.hash)
      writeRoute(active, ambiguous ? '#chat' : location.hash)
    }
  }
  restore()
  navigators.set(registry, navigate)
  const unsubscribe = registry.subscribe(sync)
  window.addEventListener('popstate', restore)
  return () => {
    navigators.delete(registry)
    unsubscribe()
    window.removeEventListener('popstate', restore)
  }
}

export function useEnvironmentNavigation(registry: EnvironmentRegistry, enabled: boolean) {
  useLayoutEffect(() => {
    if (enabled) return installEnvironmentNavigation(registry)
  }, [enabled, registry])
}
