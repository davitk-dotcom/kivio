/**
 * One workbench per webview. Keep the environment identity for draft storage,
 * and a separate view identity to discard old completions even after A → B → A.
 * Replacing a connection to the same environment does not change either.
 */
export interface EnvironmentView {
  readonly environmentId: string
  readonly revision: number
  readonly primaryLocal: boolean
}

let view: EnvironmentView = { environmentId: '', revision: 0, primaryLocal: true }
const listeners = new Set<() => void>()

export function environmentView(): EnvironmentView {
  return view
}

export function subscribeEnvironmentView(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export function selectEnvironmentView(environmentId: string, primaryLocal = false): void {
  if (view.environmentId === environmentId && view.primaryLocal === primaryLocal) return
  view = { environmentId, primaryLocal, revision: view.revision + 1 }
  for (const listener of [...listeners]) listener()
}

export function requireCurrentView(target: EnvironmentView, environmentId = target.environmentId): void {
  if (target !== view || target.environmentId !== environmentId) {
    throw new DOMException('已切换设备，请返回原设备查看操作状态。', 'AbortError')
  }
}
