import { useEffect, useMemo, useRef, useState } from 'react'
import {
  ArrowUpRight, CalendarClock, ChevronRight, CircleHelp, Inbox, LayoutGrid, Network,
  MessageSquare, MessagesSquare, RefreshCw, ShieldCheck, X, type LucideIcon,
} from 'lucide-react'
import './DeviceWorkbench.css'
import { i18n } from '../components/i18n'
import { formatRelativeTime } from './sessionLibrary/format'
import { scheduleSummary } from './scheduledTasks/scheduleSummary'
import { DeviceGlyph } from '../components/DeviceGlyph'
import { DeviceBotAvatar } from './bots/DeviceBotAvatar'
import { Button, IconButton } from '../components/Button'
import {
  buildCrossMachineProjectGroups,
  getSharedEnvironmentRegistry,
  scopedEntityKey, type ShellBotRow,
} from '../environment-runtime/public/index'
import { SearchInput, Select } from '../settings/public/controls'
import { CrossDeviceBots } from './bots/crossDeviceBots'
import { observeDeviceWorkbench, type DeviceDirectory, type DeviceTask } from './DeviceWorkbenchData'

export interface DeviceWorkbenchTarget {
  environmentId: string
  kind: 'conversation' | 'project' | 'bot' | 'schedule'
  id: string
  homeConversationId?: string
}

type Props = {
  lang: string
  onClose: () => void
  onNavigate: (target: DeviceWorkbenchTarget) => void
}

interface DirectoryRow {
  key: string
  label: string
  host: DeviceDirectory
  icon?: LucideIcon
  bot?: ShellBotRow
  updatedAt?: number
  muted?: boolean
  color?: string | null
  failed?: boolean
  target: DeviceWorkbenchTarget
  detail?: string
  badge?: string
  available: boolean
}

function taskLabel(task: DeviceTask, zh: boolean) {
  if (task.live) return task.live === 'running' ? 'Running' : 'Queued'
  if (task.lastRunStatus === 'failed') return zh ? '上次失败' : 'Last run failed'
  if (task.lastRunStatus === 'interrupted') return zh ? '已中断' : 'Interrupted'
  if (task.status === 'completed') return zh ? '已完成' : 'Completed'
  if (!task.enabled) return zh ? '已暂停' : 'Paused'
  return zh ? '已启用' : 'Enabled'
}

function threadTime(raw: number | string) {
  const value = typeof raw === 'string' ? Date.parse(raw) / 1000 : raw
  if (!Number.isFinite(value) || value <= 0) return 0
  return value > 1e12 ? value / 1000 : value
}

function buildRows(devices: DeviceDirectory[], zh: boolean) {
  const lang = zh ? 'zh' : 'en'
  const inbox: DirectoryRow[] = []
  const bots: DirectoryRow[] = []
  const tasks: DirectoryRow[] = []
  const threads: DirectoryRow[] = []
  for (const host of devices) {
    const { environmentId, snapshot } = host
    const titles = new Map(snapshot?.threads.map(t => [t.id, t.title]))
    const untitled = zh ? '未命名对话' : 'Untitled conversation'
    const pendingIds = new Set<string>()
    for (const request of host.pending) {
      const { conversationId: id, runId, interactionId, kind } = request
      const key = JSON.stringify([environmentId, id, runId, interactionId, kind])
      if (pendingIds.has(key)) continue
      pendingIds.add(key)
      const approval = kind === 'approval' ? (zh ? '工具审批' : 'Tool approval') : (zh ? '会话授权' : 'Session consent')
      inbox.push({
        key, host, label: titles.get(id) || untitled, icon: kind === 'input' ? CircleHelp : ShieldCheck,
        badge: kind === 'input' ? (zh ? '等待回答' : 'Question') : approval, available: host.online,
        target: { environmentId, kind: 'conversation', id },
      })
    }
    for (const bot of snapshot?.bots ?? []) {
      const row: DirectoryRow = {
        key: scopedEntityKey(environmentId, 'bot:' + bot.id),
        target: { environmentId, kind: 'bot', id: bot.id, homeConversationId: bot.homeConversationId ?? undefined },
        label: bot.name, host, bot, available: host.ready && !!bot.homeConversationId,
        badge: !bot.homeConversationId ? (zh ? '无主话题' : 'No home chat')
          : bot.paused ? (zh ? '已暂停' : 'Paused') : undefined,
      }
      bots.push(row)
      if (host.ready && bot.needsYouCount) {
        inbox.push({ ...row, badge: zh ? `${bot.needsYouCount} 个待办` : `Needs you · ${bot.needsYouCount}` })
      }
    }
    for (const task of host.tasks) {
      const row: DirectoryRow = {
        key: scopedEntityKey(environmentId, 'task:' + task.id),
        target: { environmentId, kind: 'schedule', id: task.id },
        label: task.name, host, icon: CalendarClock, failed: !task.live && (task.lastRunStatus === 'failed' || task.lastRunStatus === 'interrupted'),
        available: host.online, badge: taskLabel(task, zh),
        muted: !task.live && (!task.enabled || task.status === 'completed'),
        detail: task.schedule?.kind === 'fileWatch' ? i18n[lang].chatSchedulesFileWatch
          : task.schedule && scheduleSummary(task.schedule, i18n[lang], lang),
      }
      tasks.push(row)
      if (row.failed) inbox.push(row)
    }
    for (const thread of snapshot?.threads ?? []) {
      if (thread.archived || thread.archivedAt != null || thread.lineage?.relationshipToParent === 'subagent') continue
      const row: DirectoryRow = {
        key: scopedEntityKey(environmentId, 'thread:' + thread.id),
        target: { environmentId, kind: 'conversation', id: thread.id },
        updatedAt: threadTime(thread.updatedAt),
        label: thread.title || untitled, host, icon: MessageSquare, available: host.ready,
        badge: host.ready && thread.status === 'running' ? 'Running' : undefined,
      }
      threads.push(row)
      if (host.ready && thread.unread) inbox.push({ ...row, badge: zh ? '未读' : 'Unread' })
    }
  }

  const projects = buildCrossMachineProjectGroups(devices.flatMap(host =>
    (host.snapshot?.projects ?? []).map(project => ({
      ...project, host, environmentId: host.environmentId, title: project.name,
      repositoryIdentity: host.identities[project.id] ?? project.repositoryIdentity,
    })),
  )).flatMap(group => group.members.map((project): DirectoryRow => ({
    key: scopedEntityKey(project.environmentId, 'project:' + project.id),
    target: { environmentId: project.environmentId, kind: 'project', id: project.id },
    host: project.host, color: project.color, available: project.host.ready, label: project.title,
    detail: project.workspaceRoot,
    badge: group.isMultiEnvironment
      ? (zh ? `同仓 · ${group.environmentIds.length} 台` : `Repo · ${group.environmentIds.length} devices`)
      : undefined,
  })))
  threads.sort((a, b) => (b.updatedAt ?? 0) - (a.updatedAt ?? 0))
  return { inbox, projects, bots, tasks, threads }
}

type Tab = 'directory' | 'inbox' | 'tasks' | 'collaboration'

export function DeviceWorkbench({ lang, onClose, onNavigate }: Props) {
  const zh = lang.startsWith('zh')
  const dialog = useRef<HTMLDialogElement>(null)
  const observer = useRef<ReturnType<typeof observeDeviceWorkbench>>()
  const [devices, setDevices] = useState<DeviceDirectory[]>([])
  const [tab, setTab] = useState<Tab>('directory')
  const [selected, setSelected] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const [limit, setLimit] = useState(50)

  useEffect(() => {
    const node = dialog.current
    if (node && !node.open) node.showModal?.()
    const registry = getSharedEnvironmentRegistry()
    const monitor = observeDeviceWorkbench(registry, setDevices)
    observer.current = monitor
    return () => {
      monitor.dispose()
      node?.close?.()
    }
  }, [])

  const activeFilter = devices.some(device => device.environmentId === selected) ? selected : null
  const rows = useMemo(() => buildRows(devices, zh), [devices, zh])
  const availableBots = useMemo(() => devices.flatMap(device => device.ready
    ? (device.snapshot?.bots ?? []).flatMap(bot => bot.homeConversationId ? [{
        environmentId: device.environmentId, environmentLabel: device.label,
        id: bot.id, name: bot.name, avatar: bot.avatar, color: bot.color, homeConversationId: bot.homeConversationId, paused: bot.paused,
      }] : [])
    : []), [devices])
  const term = query.trim().toLowerCase()
  const visible = (row: DirectoryRow) =>
    (!activeFilter || activeFilter === row.host.environmentId) &&
    (!term || [row.host.label, row.label, row.detail, row.badge].some(value => value?.toLowerCase().includes(term)))
  const inbox = rows.inbox.filter(visible)
  const sections: [string, DirectoryRow[]][] = tab === 'inbox' ? [[zh ? '待处理' : 'Inbox', inbox]]
    : tab === 'tasks' ? [[zh ? '定时任务' : 'Scheduled tasks', rows.tasks.filter(visible)]]
    : [[zh ? '项目' : 'Projects', rows.projects.filter(visible)], [zh ? 'Bot' : 'Bots', rows.bots.filter(visible)],
      [zh ? '最近对话' : 'Recent conversations', rows.threads.filter(visible)]]
  const title = zh ? '多设备工作台' : 'Device workbench'
  const tabs: [Tab, string, LucideIcon][] = [
    ['directory', zh ? '目录' : 'Directory', LayoutGrid],
    ['inbox', (zh ? '待处理' : 'Inbox'), Inbox],
    ['tasks', zh ? '任务' : 'Tasks', CalendarClock],
    ['collaboration', zh ? '协作' : 'Collaborate', MessagesSquare],
  ]
  const loading = devices.some(device => device.loading)
  const partial = devices.some(device => device.partial)
  const online = devices.filter(device => device.online).length
  const hasMore = sections.some(([, items]) => items.length > limit)
  const empty = sections.every(([, items]) => !items.length)

  const filter = devices.find(host => host.environmentId === activeFilter)
  const all = zh ? '全部设备' : 'All devices'
  const changeFilter = (value: string) => { setSelected(value || null); setLimit(50) }
  const collab = tab === 'collaboration'
  const names = { directory: filter?.label ?? all, tasks: zh ? '定时任务' : 'Scheduled tasks',
    collaboration: zh ? '跨设备协作' : 'Bot collaboration', inbox: zh ? '待处理' : 'Inbox' }
  return (
    <dialog ref={dialog} aria-label={title} className="kv-modal device-workbench"
      data-tauri-drag-region="false"
      onMouseDown={event => {
        if (event.target !== event.currentTarget) return
        const box = event.currentTarget.getBoundingClientRect()
        if (event.clientX < box.left || event.clientX > box.right || event.clientY < box.top || event.clientY > box.bottom) onClose()
      }}
      onCancel={event => { event.preventDefault(); onClose() }}>
      <div className="dw-frame">
        <header className="dw-title">
          <span className="dw-symbol"><DeviceGlyph size={22} /></span>
          <h2>{title}</h2>
        </header>
        <div className="dw-actions">
          <span className="dw-status"><i data-live={online > 0} />{online}/{devices.length} {zh ? '在线' : 'online'}</span>
          <IconButton variant="ghost" size="sm" label={zh ? '刷新' : 'Refresh'} onClick={() => observer.current?.refresh()}>
            <RefreshCw size={15} className={loading ? 'animate-spin' : ''} />
          </IconButton>
          <IconButton variant="ghost" size="sm" label={zh ? '关闭' : 'Close'} onClick={onClose}><X size={17} /></IconButton>
        </div>
        <nav className="dw-nav" aria-label={zh ? '视图' : 'View'}>
          {tabs.map(([id, text, Icon]) => (
            <button key={id} type="button" className="dw-choice" aria-pressed={tab === id}
              aria-label={id === 'inbox' && inbox.length ? text + ' · ' + inbox.length : text}
              onClick={() => { setTab(id); setLimit(50) }}>
              <Icon size={16} strokeWidth={1.8} aria-hidden="true" />{text}
              {id === 'inbox' && inbox.length > 0 && <span className="dw-count">{inbox.length}</span>}
            </button>
          ))}
        </nav>
        <div className="dw-devices custom-scrollbar" role="group" aria-label={zh ? '设备' : 'Devices'}>
          <h3>{collab ? (zh ? '连接状态' : 'Connections') : (zh ? '按设备筛选' : 'Filter by device')}</h3>
          {!collab && <button className="dw-choice" type="button" aria-pressed={!filter} onClick={() => changeFilter('')}>
            <Network size={16} aria-hidden="true" />{all}
          </button>}
          {devices.map(host => {
            const status = host.online ? (host.ready ? (zh ? '在线' : 'Online') : (zh ? '同步中' : 'Syncing')) : (zh ? '离线' : 'Offline')
            const content = <>
              <DeviceGlyph size={17} kind={host.kind} />
              <span className="min-w-0">
                <span className="block truncate">{host.label}</span>
                {host.active && <span className="dw-current">{zh ? '当前设备' : 'Current device'}</span>}
              </span>
              <span className="dw-status" title={status}>
                <i data-live={host.ready} /><span className="sr-only">{status}</span>
              </span>
            </>
            const name = host.label + ' · ' + status + (host.snapshotAt ? ' · ' + new Date(host.snapshotAt).toLocaleString() : '')
            return collab
              ? <div className="dw-choice" key={host.environmentId} title={name}>{content}</div>
              : <button className="dw-choice" type="button" key={host.environmentId} title={name}
                  aria-pressed={activeFilter === host.environmentId} onClick={() => changeFilter(host.environmentId)}>{content}</button>
          })}
        </div>
        <div className="dw-body">
          <div className="dw-heading">
            <h3 title={names[tab]}>{names[tab]}</h3>
            {!collab && <>
              <div className="dw-mobile-filter">
                <Select ariaLabel={zh ? '按设备筛选' : 'Filter by device'} value={activeFilter ?? ''} onChange={changeFilter}
                  options={[{ value: '', label: all }, ...devices.map(d => ({ value: d.environmentId, label: d.label }))]} />
              </div>
              <SearchInput value={query} onChange={value => { setQuery(value); setLimit(50) }}
                placeholder={zh ? '搜索设备和条目' : 'Search…'}
                aria-label={zh ? '搜索设备和条目' : 'Search devices and items'} clearLabel={zh ? '清除' : 'Clear'} />
            </>}
          </div>
          {collab ? <div className="dw-scroll custom-scrollbar">
            <CrossDeviceBots zh={zh} bots={availableBots}
              onOpen={(environmentId, id) => onNavigate({ environmentId, kind: 'conversation', id })} />
          </div> : <div key={JSON.stringify([activeFilter, tab, term])} className="dw-scroll custom-scrollbar">
            {devices.filter(host => !host.online && host.snapshotAt && (!filter || filter === host)).map(host =>
              <p key={host.environmentId} className="dw-note">
                {host.label} · {zh ? '快照时间' : 'Snapshot'} {new Date(host.snapshotAt!).toLocaleString(zh ? 'zh-CN' : 'en-US')}
              </p>)}
            {partial && <p role="status" className="dw-note">
              {zh ? '部分设备未返回完整数据，可以刷新重试。' : 'Some devices returned incomplete data. Refresh to retry.'}
            </p>}
            {sections.map(([label, items]) => items.length > 0 && (
              <section key={label} className="dw-group">
                <h4>{tab === 'directory' ? label : filter?.label ?? all}<span>{items.length}</span></h4>
                {items.slice(0, limit).map(({ key, label: name, host, detail, icon: Icon, badge, target, available, bot, color, failed, muted, updatedAt }) => (
                  <button key={key} type="button" disabled={!available} onClick={() => onNavigate(target)}
                    className="dw-entry" data-kind={target.kind} data-failed={failed} data-muted={muted}>
                    <span className="dw-item-icon" aria-hidden="true">
                      {bot ? <DeviceBotAvatar bot={bot} /> : Icon ? <Icon size={17} strokeWidth={1.8} /> :
                        <svg width="26" height="24" viewBox="0 0 26 24" fill="currentColor" style={{ color: color || undefined }}>
                          <path d="M1 6a3 3 0 0 1 3-3h6l3 3h9a3 3 0 0 1 3 3v9a3 3 0 0 1-3 3H4a3 3 0 0 1-3-3Z"/>
                          <path d="M1 10h24v8a3 3 0 0 1-3 3H4a3 3 0 0 1-3-3Z" fill="var(--theme-surface)" opacity=".32" />
                        </svg>}
                    </span>
                    <span className="dw-item-title">
                      <span className="block truncate" title={name}>{name}</span>
                      {detail && <span className="dw-path" title={detail}><bdi>{detail}</bdi></span>}
                    </span>
                    {badge ? <span className="dw-badge">{badge}</span> : updatedAt ? (
                      <span className="dw-time">{formatRelativeTime(updatedAt, zh ? i18n.zh : i18n.en)}</span>
                    ) : null}
                    <span className="dw-owner" title={host.label}><DeviceGlyph size={14} kind={host.kind} /><span className="truncate">{host.label}</span></span>
                    {available && (tab === 'inbox' ? <ArrowUpRight size={14} /> : <ChevronRight size={14} />)}
                  </button>
                ))}
              </section>
            ))}
            {hasMore && <Button size="sm" variant="ghost" fullWidth onClick={() => setLimit(limit + 100)}>
              {zh ? '显示更多' : 'Show more'}
            </Button>}
            {empty && <div role="status" className="dw-empty">
              {loading ? <RefreshCw className="animate-spin" size={22} /> : tab === 'tasks' ? <CalendarClock size={26} /> : <Inbox size={26} />}
              {loading ? (zh ? '正在同步…' : 'Syncing…') : term ? (zh ? '没有匹配的条目' : 'No matching items')
                : tab === 'inbox' ? (zh ? '暂无待处理事项' : 'Your inbox is clear')
                  : tab === 'tasks' ? (zh ? '暂无定时任务' : 'No scheduled tasks') : (zh ? '暂无可显示的条目' : 'No items to show')}
            </div>}
          </div>}
        </div>
      </div>
    </dialog>
  )
}
