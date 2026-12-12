import { useCallback, useMemo, useRef, useState } from 'react'
import { Check, Cpu, Scale } from 'lucide-react'
import type { HostResourcesSnapshot } from '../api/environmentContracts'
import { DeviceGlyph } from '../components/DeviceGlyph'
import { deviceLabels } from '../components/deviceLabels'
import { Button } from '../components/Button'
import { useLang } from '../components/i18n'
import {
  buildCrossMachineProjectGroups,
  chooseLoadBalancedEnvironment,
  getSharedEnvironmentRegistry,
  useEnvironmentRuntimeSnapshot,
  type LoadBalanceCandidate,
} from '../environment-runtime/public/index'
import { WorkspacePickerMenu } from './dock/WorkspacePanelParts'
import type { ChatProject } from './types'

function formatResourceSummary(zh: boolean, res: HostResourcesSnapshot | null | undefined): string | null {
  if (!res || res.totalMemoryBytes <= 0 || res.cpuUtilization === null) return null
  const cpuPct = Math.round(Math.min(1, Math.max(0, res.cpuUtilization)) * 100)
  const memAvailPct = Math.round(
    Math.min(1, Math.max(0, res.availableMemoryBytes / res.totalMemoryBytes)) * 100,
  )
  return `CPU ${cpuPct}% · RAM ${memAvailPct}% ${zh ? '可用' : 'free'}`
}

export function ProjectEnvironmentBadge({
  project,
  projects,
}: {
  project: ChatProject
  projects?: readonly ChatProject[]
}) {
  const snapshot = useEnvironmentRuntimeSnapshot()
  const projectEnvId = project.environment_id ?? project.environmentId ?? null
  const targetEntry = useMemo(() => {
    if (!projectEnvId) return null
    return snapshot.entries.find((entry) => entry.target.environmentId === projectEnvId) ?? null
  }, [projectEnvId, snapshot.entries])

  const siblingCount = useMemo(() => {
    if (!projects || projects.length < 2) return 0
    const groups = buildCrossMachineProjectGroups(
      projects.map((item) => ({
        id: item.id,
        environmentId:
          item.environment_id ?? item.environmentId ?? snapshot.activeEnvironmentId ?? 'local-primary',
        title: item.name,
        workspaceRoot: item.root_path ?? item.rootPath ?? '',
        repositoryIdentity: item.repository_identity ?? item.repositoryIdentity ?? null,
      })),
    )
    const matching = groups.find((group) =>
      group.members.some((member) => member.id === project.id),
    )
    return matching ? matching.environmentIds.length : 0
  }, [project.id, projects, snapshot.activeEnvironmentId])

  if (snapshot.entries.length <= 1 && !targetEntry) return null
  const entry =
    targetEntry ??
    snapshot.entries.find((item) => item.target.environmentId === snapshot.activeEnvironmentId) ??
    null
  if (!entry) return null
  const label = deviceLabels(snapshot.entries)

  return (
    <span
      data-testid={`project-env-badge-${project.id}`}
      className="inline-flex shrink-0 items-center gap-1 rounded-full border border-[var(--theme-surface-border)] bg-[var(--theme-surface-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-muted)]"
      title={siblingCount > 1 ? `${label(entry)} (+${siblingCount - 1})` : label(entry)}
    >
      <DeviceGlyph kind={entry.target.kind} size={10} />
      <span className="max-w-20 truncate">{label(entry)}</span>
      {siblingCount > 1 && <span>+{siblingCount - 1}</span>}
    </span>
  )
}

export function ComposerEnvironmentPicker({
  project,
  allProjects,
  disabled = false,
  onEnvironmentSelected,
}: {
  project: ChatProject | null
  allProjects?: readonly ChatProject[]
  disabled?: boolean
  onEnvironmentSelected?: (environmentId: string, autoBalanced: boolean) => void
}) {
  const zh = useLang() === 'zh'
  const snapshot = useEnvironmentRuntimeSnapshot()
  const [open, setOpen] = useState(false)
  const anchorRef = useRef<HTMLDivElement>(null)
  const close = useCallback(() => setOpen(false), [])

  const siblingEnvironmentIds = useMemo(() => {
    if (!project || !allProjects || allProjects.length < 2) return null
    const groups = buildCrossMachineProjectGroups(
      allProjects.map((item) => ({
        id: item.id,
        environmentId:
          item.environment_id ?? item.environmentId ?? snapshot.activeEnvironmentId ?? 'local-primary',
        title: item.name,
        workspaceRoot: item.root_path ?? item.rootPath ?? '',
        repositoryIdentity: item.repository_identity ?? item.repositoryIdentity ?? null,
      })),
    )
    const group = groups.find((entry) =>
      entry.members.some((member) => member.id === project.id),
    )
    return group && group.environmentIds.length > 1 ? new Set(group.environmentIds) : null
  }, [allProjects, project, snapshot.activeEnvironmentId])

  const loadBalancedEnvId = useMemo(() => {
    const eligibleEntries = siblingEnvironmentIds
      ? snapshot.entries.filter((entry) => siblingEnvironmentIds.has(entry.target.environmentId))
      : snapshot.entries
    const candidates: LoadBalanceCandidate[] = eligibleEntries
      .filter((entry) => {
        const envId = entry.target.environmentId
        const phase = snapshot.states[envId]?.phase
        return entry.enabled && (phase === 'connected' || entry.target.kind === 'PrimaryLocal')
      })
      .map((entry) => {
        const envId = entry.target.environmentId
        const resRecord = snapshot.resources[envId]
        return {
          environmentId: envId,
          alwaysOn: entry.alwaysOn,
          weight: snapshot.weights[envId] ?? 1.0,
          resources: resRecord?.snapshot ?? null,
          receivedAt: resRecord?.receivedAt,
        }
      })
    return chooseLoadBalancedEnvironment(candidates, Date.now())
  }, [siblingEnvironmentIds, snapshot.entries, snapshot.resources, snapshot.states, snapshot.weights])

  if (snapshot.entries.length <= 1) {
    return null
  }

  const activeEntry =
    snapshot.entries.find((entry) => entry.target.environmentId === snapshot.activeEnvironmentId) ??
    snapshot.entries[0]!
  const chosenAutoEntry = loadBalancedEnvId
    ? snapshot.entries.find((entry) => entry.target.environmentId === loadBalancedEnvId) ??
      activeEntry
    : activeEntry
  const autoBalance = snapshot.autoBalanceDrafts

  const selectAutoBalance = () => {
    const registry = getSharedEnvironmentRegistry()
    void registry.setAutoBalanceDrafts(true)
    const nextId = chosenAutoEntry.target.environmentId
    registry.setActiveEnvironment(nextId)
    onEnvironmentSelected?.(nextId, true)
    close()
  }

  const selectSpecificEnvironment = (environmentId: string) => {
    const registry = getSharedEnvironmentRegistry()
    void registry.setAutoBalanceDrafts(false)
    registry.setActiveEnvironment(environmentId)
    onEnvironmentSelected?.(environmentId, false)
    close()
  }

  const label = deviceLabels(snapshot.entries)
  const activePhase = snapshot.states[activeEntry.target.environmentId]?.phase ?? 'available'
  const triggerLabel = autoBalance
    ? zh
      ? `自动均衡 · ${label(chosenAutoEntry)}`
      : `Auto · ${label(chosenAutoEntry)}`
    : label(activeEntry)

  return (
    <div ref={anchorRef} className="min-w-0">
      <Button
        size="sm"
        variant="ghost"
        disabled={disabled}
        aria-haspopup="menu"
        aria-expanded={open}
        data-testid="composer-environment-picker-trigger"
        title={
          autoBalance
            ? zh
              ? `自动负载均衡（当前选中：${label(chosenAutoEntry)}）`
              : `Auto load-balanced (currently: ${label(chosenAutoEntry)})`
            : `${label(activeEntry)} (${activePhase})`
        }
        onClick={() => setOpen((prev) => !prev)}
      >
        {autoBalance ? (
          <Scale size={13} aria-hidden="true" />
        ) : (
          <DeviceGlyph kind={activeEntry.target.kind} size={13} />
        )}
        <span className="max-w-32 truncate">{triggerLabel}</span>
      </Button>
      {open && !disabled && (
        <WorkspacePickerMenu anchor={anchorRef} preferredWidth={322} preferAbove onClose={close}>
          <div className="px-2.5 py-1.5 text-[11px] font-medium text-[var(--text-muted)]">
            {zh ? '选择执行设备' : 'Run on'}
          </div>
          <button
            type="button"
            role="menuitemradio"
            aria-checked={autoBalance}
            data-testid="composer-env-option-auto"
            onClick={selectAutoBalance}
            className={`kv-menu-row kv-menu-row--lg hover:bg-[var(--theme-surface-hover)] focus-visible:bg-[var(--theme-surface-hover)]${
              autoBalance ? ' bg-[var(--theme-surface-hover)]' : ''
            }`}
          >
            <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-[var(--accent-soft)] text-[var(--accent)]"><Scale size={17} aria-hidden="true" /></span>
            <span className="flex min-w-0 flex-1 flex-col py-1 text-left">
              <span className="truncate font-medium text-[var(--text)]">
                {zh ? '自动负载均衡' : 'Auto balance'}
              </span>
              <span className="truncate text-[11px] text-[var(--text-muted)]">
                {loadBalancedEnvId
                  ? zh
                    ? `建议使用 ${label(chosenAutoEntry)}`
                    : `Suggested host · ${label(chosenAutoEntry)}`
                  : zh
                    ? '按 CPU / 内存空闲率与常驻优先级自动分配'
                    : 'Routes by idle CPU/RAM & always-on priority'}
              </span>
            </span>
            {autoBalance && <Check size={14} aria-hidden="true" />}
          </button>

          <div className="my-1 border-t border-[var(--theme-surface-border)]" />

          <div className="custom-scrollbar max-h-48 space-y-0.5 overflow-y-auto py-0.5">
            {snapshot.entries.map((entry) => {
              const envId = entry.target.environmentId
              const selected = !autoBalance && envId === activeEntry.target.environmentId
              const phase = snapshot.states[envId]?.phase ?? 'available'
              const resourceSummary = formatResourceSummary(zh, snapshot.resources[envId]?.snapshot)
              const hasRepoMatch = siblingEnvironmentIds?.has(envId) ?? false
              const phaseLabel =
                phase === 'connected' || entry.target.kind === 'PrimaryLocal'
                  ? zh
                    ? '已连接'
                    : 'Connected'
                  : phase === 'connecting' || phase === 'backoff'
                    ? zh
                      ? '连接中'
                      : 'Connecting'
                    : zh
                      ? '离线'
                      : 'Offline'
              return (
                <button
                  key={envId}
                  type="button"
                  role="menuitemradio"
                  aria-checked={selected}
                  data-testid={`composer-env-option-${envId}`}
                  onClick={() => selectSpecificEnvironment(envId)}
                  className={`kv-menu-row kv-menu-row--lg hover:bg-[var(--theme-surface-hover)] focus-visible:bg-[var(--theme-surface-hover)]${
                    selected ? ' bg-[var(--theme-surface-hover)]' : ''
                  }`}
                >
                  <span className="relative grid size-8 shrink-0 place-items-center rounded-lg bg-[var(--theme-surface-muted)]">
                    <DeviceGlyph kind={entry.target.kind} size={20} />
                    <i aria-hidden="true" className={`absolute bottom-0 right-0 size-2 rounded-full ring-2 ring-[var(--theme-surface)] ${
                      phase === 'connected' || entry.target.kind === 'PrimaryLocal' ? 'bg-[var(--success)]' : 'bg-[var(--text-faint)]'
                    }`} />
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col py-1 text-left">
                    <span className="flex items-center gap-1.5">
                      <span className="truncate text-[var(--text)]">{label(entry)}</span>
                      {hasRepoMatch && (
                        <span className="rounded bg-[var(--theme-surface-soft)] px-1 py-0.5 text-[10px] text-[var(--text-muted)]">
                          {zh ? '同仓库' : 'Repo match'}
                        </span>
                      )}
                    </span>
                    <span className="flex min-w-0 items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
                      <span>{phaseLabel}</span>
                      {resourceSummary && (
                        <>
                          <span>·</span>
                          <Cpu size={10} aria-hidden="true" />
                          <span className="truncate">{resourceSummary}</span>
                        </>
                      )}
                    </span>
                  </span>
                  {selected && <Check size={14} aria-hidden="true" />}
                </button>
              )
            })}
          </div>
        </WorkspacePickerMenu>
      )}
    </div>
  )
}
