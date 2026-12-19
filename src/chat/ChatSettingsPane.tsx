import { lazy, memo, Profiler, Suspense, useCallback, type ProfilerOnRenderCallback, type Ref } from 'react'
import type { MarketPlugin } from '../api/market'
import type { Lang } from '../components/i18n'
import { ExtensionCenter } from '../extensions/public/host'
import type { SettingsShellHandle, SettingsTab } from '../settings/public/shell'
import { SettingsNavFooter, type ConversationSelectionScope, type ExtensionsNavItem } from './Sidebar'
import { PluginCenterHeading, type PluginSection } from './market/PluginCenterHeading'
import type { ConversationListItem, ConversationSearchHit } from './types'

const SettingsShell = lazy(() => import('../settings/public/shell').then((module) => ({
  default: module.SettingsShell,
})))

const SessionCenter = lazy(() => import('./public/sessionCenter').then((module) => ({
  default: module.SessionCenter,
})))

const ChatMarkdown = lazy(() => import('./public/markdown').then((module) => ({
  default: module.ChatMarkdown,
})))

const SkillCenter = lazy(() => import('./centers/SkillCenter').then((module) => ({
  default: module.SkillCenter,
})))

const McpCenter = lazy(() => import('./centers/McpCenter').then((module) => ({
  default: module.McpCenter,
})))

const MarketPage = lazy(() => import('./market/MarketPage').then((module) => ({
  default: module.MarketPage,
})))

export interface ChatSettingsPaneProps {
  settingsRef: Ref<SettingsShellHandle>
  className: string
  initialTab: SettingsTab
  onTabChange: (tab: SettingsTab) => void
  reserveTrafficLightSpace: boolean
  onClose: () => void
  onSettingsChange: () => void
  onReady: () => void
  currentConversationId?: string
  generatingConversationIds: ReadonlySet<string>
  onSelectConversation: (
    id: string,
    conversation?: ConversationListItem | ConversationSearchHit,
    scope?: ConversationSelectionScope,
  ) => void
  onConversationDeleted: () => void
  onForceDropConversation: (id: string) => void
  onConversationsChanged: () => void
  pluginSection: PluginSection
  selectedPluginId: string | null
  onSelectPlugin: (pluginId: string | null) => void
  onOpenPluginsSettings: (section: PluginSection) => void
  onOpenExtensionsItem: (item: ExtensionsNavItem) => void
  onSkillsChanged: () => void
  onMarketUse: (plugin: MarketPlugin) => Promise<void>
  dockWorkdir: string
  lang: Lang
  onOpenSettings: (tab?: 'about') => void
  onSelectLang: (lang: Lang) => void
  onOpenUsage: () => void
  onOpenReleaseHighlights: (appVersion: string) => void
  resolveReleaseHighlightsLabel: (appVersion: string, lang: Lang) => string | undefined
  onRender: ProfilerOnRenderCallback
}

/** 设置区的独立渲染边界。侧栏折叠、聊天流式状态变化不应重新执行设置页大树。 */
export const ChatSettingsPane = memo(function ChatSettingsPane({
  settingsRef,
  className,
  initialTab,
  onTabChange,
  reserveTrafficLightSpace,
  onClose,
  onSettingsChange,
  onReady,
  currentConversationId,
  generatingConversationIds,
  onSelectConversation,
  onConversationDeleted,
  onForceDropConversation,
  onConversationsChanged,
  pluginSection,
  selectedPluginId,
  onSelectPlugin,
  onOpenPluginsSettings,
  onOpenExtensionsItem,
  onSkillsChanged,
  onMarketUse,
  dockWorkdir,
  lang,
  onOpenSettings,
  onSelectLang,
  onOpenUsage,
  onOpenReleaseHighlights,
  resolveReleaseHighlightsLabel,
  onRender,
}: ChatSettingsPaneProps) {
  const renderSessionCenter = useCallback((sessionLang: Lang) => (
    <Suspense fallback={null}>
      <SessionCenter
        lang={sessionLang}
        currentConversationId={currentConversationId}
        generatingConversationIds={generatingConversationIds}
        onSelectConversation={onSelectConversation}
        onConversationDeleted={onConversationDeleted}
        onForceDropConversation={onForceDropConversation}
        onConversationsChanged={onConversationsChanged}
      />
    </Suspense>
  ), [
    currentConversationId,
    generatingConversationIds,
    onConversationDeleted,
    onConversationsChanged,
    onForceDropConversation,
    onSelectConversation,
  ])

  const renderPluginCenter = useCallback(() => (
    <Suspense fallback={null}>
      {pluginSection === 'skill' ? (
        <SkillCenter
          heading={<PluginCenterHeading value="skill" onChange={onOpenPluginsSettings} />}
          onSkillsChanged={onSkillsChanged}
          projectCwd={dockWorkdir || undefined}
        />
      ) : pluginSection === 'mcp' ? (
        <McpCenter
          conversationId={currentConversationId}
          heading={<PluginCenterHeading value="mcp" onChange={onOpenPluginsSettings} />}
        />
      ) : pluginSection === 'extensions' ? (
        <ExtensionCenter
          heading={<PluginCenterHeading value="extensions" onChange={onOpenPluginsSettings} />}
          id={null}
          onOpen={(id) => onOpenExtensionsItem(`extension:${id}`)}
        />
      ) : (
        <MarketPage
          heading={<PluginCenterHeading value="plugins" onChange={onOpenPluginsSettings} />}
          selectedId={selectedPluginId}
          onSelectId={onSelectPlugin}
          onUse={onMarketUse}
          onSkillsChanged={onSkillsChanged}
        />
      )}
    </Suspense>
  ), [
    currentConversationId,
    dockWorkdir,
    onMarketUse,
    onOpenExtensionsItem,
    onOpenPluginsSettings,
    onSelectPlugin,
    onSkillsChanged,
    pluginSection,
    selectedPluginId,
  ])

  const renderReleaseNotes = useCallback((markdown: string) => (
    <Suspense fallback={<p>{markdown}</p>}>
      <ChatMarkdown content={markdown} />
    </Suspense>
  ), [])

  // 首次懒加载期间先挂好同构双栏外壳，保证半透明模式下左栏 scrim 与右栏阅读底色零闪白。
  const fallback = (
    <div className={className}>
      <div
        className={`settings-embedded kv flex min-h-0 min-w-0 flex-1${
          reserveTrafficLightSpace ? ' settings-embedded--traffic-safe' : ''
        }`}
      >
        <aside className="settings-embedded-nav" />
        <main className="kv-content settings-embedded-main" />
      </div>
    </div>
  )

  return (
    <Suspense fallback={fallback}>
      <div className={className}>
        <Profiler id="SettingsShell" onRender={onRender}>
          <SettingsShell
            ref={settingsRef}
            variant="embedded"
            initialTab={initialTab}
            onTabChange={onTabChange}
            reserveTrafficLightSpace={reserveTrafficLightSpace}
            onClose={onClose}
            onSettingsChange={onSettingsChange}
            onReady={onReady}
            renderSessionCenter={renderSessionCenter}
            renderPluginCenter={renderPluginCenter}
            navFooter={<SettingsNavFooter lang={lang} onOpenSettings={onOpenSettings} onSelectLang={onSelectLang} onOpenUsage={onOpenUsage} />}
            renderReleaseNotes={renderReleaseNotes}
            onOpenReleaseHighlights={onOpenReleaseHighlights}
            resolveReleaseHighlightsLabel={resolveReleaseHighlightsLabel}
          />
        </Profiler>
      </div>
    </Suspense>
  )
})
