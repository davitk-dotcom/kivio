import { editorIntent } from './editorIntent'
import { useMemo, type ReactNode } from 'react'
import { useBotReturns } from './bots/useBotReturns'
import { Layers } from 'lucide-react'
import { FolderIcon as Folder } from '../components/FileIcon'
import { ProjectIcon } from './ProjectIcon'
import { AgentIcon } from '../components/AgentIcon'
import { MachineGlyph } from '../components/DeviceGlyph'
import { i18n, type Lang } from '../components/i18n'
import { scopedEntityKey } from '../environment-runtime/public/index'
import { SidebarCatalogContext, SidebarDisclosureContext, useSidebarCatalog, useSidebarDisclosures } from './useSidebarDevices'
import type { DeviceThread } from './useSidebarDevices'
import type { DeviceDirectory } from './DeviceWorkbenchData'
import type { DeviceWorkbenchTarget } from './DeviceWorkbench'

export type NavigateDevice = (target: DeviceWorkbenchTarget) => void

export function SidebarDeviceProvider({ enabled, children }: { enabled: boolean; children: ReactNode }) {
  const directory = useSidebarCatalog(enabled)
  useBotReturns(enabled && directory.hosts.length > 1, directory.catalog)
  const disclosures = useSidebarDisclosures()
  return <SidebarCatalogContext.Provider value={directory}>
    <SidebarDisclosureContext.Provider value={disclosures}>{children}</SidebarDisclosureContext.Provider>
  </SidebarCatalogContext.Provider>
}

export function SidebarDeviceGlyph({ host, className = 'ml-auto' }: {
  host: Pick<DeviceDirectory, 'label' | 'machine'>
  className?: string
}) {
  return (
    <span role="img" title={host.label} aria-label={host.label}
      className={`inline-flex size-5 shrink-0 items-center justify-center text-[var(--text-muted)] ${className}`}>
      <MachineGlyph machine={host.machine} />
    </span>
  )
}

export function DeviceThreadLink({ row, navigate, lang, nested, cardLayout }: {
  cardLayout?: boolean
  row: DeviceThread; navigate: NavigateDevice; lang: Lang; nested?: boolean
}) {
  const { host, thread } = row
  const layout = nested ? 'gap-1.5 py-1 pl-7 pr-2' : cardLayout
    ? 'kv-conv-row gap-1.5 py-2 pl-[26px] pr-2 leading-5'
    : 'kv-conv-row h-8 gap-1 pl-[26px] pr-1.5 leading-5'
  const project = cardLayout && thread.projectId ? host.snapshot?.projects.find(item => item.id === thread.projectId) : null
  const set = cardLayout && thread.setId ? host.snapshot?.sets.find(item => item.id === thread.setId) : null
  return (
    <button type="button" disabled={!host.ready} {...editorIntent(host.environmentId)}
      title={cardLayout ? undefined : host.label} aria-description={cardLayout ? undefined : host.label}
      className={`relative flex w-full min-w-0 items-center rounded-lg text-left text-[13px] hover:bg-[var(--theme-surface-hover)] disabled:opacity-50 ${layout}`}
      onClick={() => navigate({ kind: 'conversation', environmentId: host.environmentId, id: thread.id })}>
      {nested ? thread.unread && <span className="absolute left-3 size-1.5 rounded-full bg-[var(--accent)]" /> : (
        <span aria-hidden="true" className={`absolute left-1.5 flex h-5 w-[18px] items-center justify-center ${cardLayout ? 'top-2' : ''}`}>
          <span className="kv-run-mark" data-mark={thread.unread ? 'unread' : undefined} />
        </span>
      )}
      <span className="min-w-0 flex-1">
        <span className={nested ? 'block truncate' : 'kv-conv-title-window block overflow-hidden whitespace-nowrap'}>
          {thread.title || i18n[lang].chatLibUntitled}
        </span>
        {cardLayout && <span className="mt-0.5 flex h-5 items-center gap-1.5 text-[11px] text-neutral-500">
          {set ? <Layers size={14} className="shrink-0" style={{ color: set.color ?? undefined }} />
            : project && <ProjectIcon name={project.name} color={project.color} />}
          <span className="min-w-0 flex-1 truncate">{set ? i18n[lang].chatSetPrefix + ' · ' + set.name : project?.name}</span>
          {thread.externalAgentId && <AgentIcon id={thread.externalAgentId} size={14} />}
        </span>}
      </span>
      {!nested && !cardLayout && thread.externalAgentId && <AgentIcon id={thread.externalAgentId} size={14} />}
      {!nested && cardLayout && <SidebarDeviceGlyph host={host} className="self-start" />}
    </button>
  )
}

export function DeviceGroups({ host, kind, threads, previewLimit, navigate, lang, collapsed, onToggle, showAll, onToggleAll }: {
  host: DeviceDirectory
  kind: 'project' | 'set'
  threads: DeviceThread[]
  previewLimit: number
  navigate: NavigateDevice
  lang: Lang
  collapsed: ReadonlySet<string>
  onToggle: (key: string) => void
  showAll: ReadonlySet<string>
  onToggleAll: (key: string) => void
}) {
  const { snapshot, environmentId } = host
  const grouped = useMemo(() => {
    const groups = new Map<string, DeviceThread[]>()
    for (const row of threads) {
      if (row.host !== host) continue
      const id = kind === 'project' ? row.thread.projectId : row.thread.setId
      if (!id) continue
      const entries = groups.get(id)
      if (entries) entries.push(row)
      else groups.set(id, [row])
    }
    for (const entries of groups.values()) {
      entries.sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at - a.updated_at)
    }
    return groups
  }, [host, kind, threads])
  if (!snapshot) return null
  const rows = kind === 'project' ? snapshot.projects.filter(p => p.archivedAt == null)
    : snapshot.sets
  return rows.map(item => {
    const key = scopedEntityKey(environmentId, kind + ':' + item.id)
    const children = grouped.get(item.id) ?? []
    const visible = showAll.has(key) ? children : children.slice(0, previewLimit)
    const expanded = !collapsed.has(key)
    const target = { environmentId, kind, id: item.id }
    return (
      <div key={key} className="min-w-0">
        <div className="kv-sidebar-group-row flex min-w-0 items-center rounded-lg hover:bg-neutral-900/[0.035]">
          {children.length > 0 && (
            <button type="button" className="inline-flex w-[23px] shrink-0 items-center justify-end text-[var(--text-muted)]"
              aria-expanded={expanded} aria-label={(expanded ? i18n[lang].chatCollapseNamed : i18n[lang].chatExpandNamed).replace('{name}', item.name)}
              onClick={() => onToggle(key)}>
              {kind === 'project' ? <Folder open={expanded} size={15} /> : <Layers size={14} />}
            </button>
          )}
          <button type="button" disabled={!host.ready} {...editorIntent(environmentId)}
            className={`flex min-w-0 flex-1 items-center gap-1.5 py-1 pr-2 text-left text-[13px] font-medium text-neutral-600 disabled:opacity-50 ${children.length ? 'pl-1.5' : 'pl-2'}`}
            title={kind === 'set' ? host.label : undefined} aria-description={kind === 'set' ? host.label : undefined}
            onClick={() => navigate(target)}>
            {!children.length &&
              (kind === 'project' ? <Folder open={expanded} size={15} className="shrink-0 text-neutral-500" /> : <Layers size={14} />)}
            <span className="min-w-0 truncate">{item.name}</span>
            {kind === 'project' && <SidebarDeviceGlyph host={host} />}
          </button>
        </div>
        {expanded && visible.map(row => <DeviceThreadLink key={row.key} row={row} nested lang={lang} navigate={navigate} />)}
        {expanded && children.length > previewLimit && (
          <button type="button" className="ml-5 rounded-md px-1.5 py-0.5 text-left text-[13px] font-medium text-neutral-400 hover:bg-[var(--theme-surface-hover)]"
            onClick={() => onToggleAll(key)}>
            {showAll.has(key) ? i18n[lang].chatShowLess : i18n[lang].chatShowMore}
          </button>
        )}
      </div>
    )
  })
}
