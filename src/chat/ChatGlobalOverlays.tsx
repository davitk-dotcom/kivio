import { lazy, memo, Suspense, type RefObject } from 'react'
import { AppDialogHost } from '../components/AppDialog'
import type { Lang } from '../components/i18n'
import { getSharedEnvironmentRegistry, openEnvironmentRoute } from '../environment-runtime/public/index'
import { UpdateCard } from '../settings/public/updates'
import type { BotEndpoint } from './bots/crossDeviceDelivery'
import { conversationHash } from './chatRoutes'
import type { DeviceWorkbenchTarget } from './devices/DeviceWorkbench'
import { PeerThreadViewerDrawer } from './devices/PeerThreadViewerDrawer'
import { ThreadHandoffModal } from './devices/ThreadHandoffModal'
import { ReleaseHighlightsModal } from './releaseHighlights/ReleaseHighlightsModal'
import type { ReleaseHighlightAction, ReleaseHighlightEntry } from './releaseHighlights/catalog'

const DeviceWorkbench = lazy(() => import('./devices/DeviceWorkbench').then((m) => ({
  default: m.DeviceWorkbench,
})))

const VoiceStage = lazy(() => import('./voice/VoiceStage').then((module) => ({
  default: module.VoiceStage,
})))

function handlePeerThreadConnect(envId: string, threadId: string) {
  openEnvironmentRoute(getSharedEnvironmentRegistry(), envId, conversationHash(threadId))
}

export interface ChatGlobalOverlaysProps {
  lang: Lang
  popoutNotice: string | null
  voiceAudioRef: RefObject<HTMLAudioElement>
  voiceStageOpen: boolean
  voiceSidebarOffset: string
  onOpenConversation: (conversationId: string) => void
  updateCardSuppressed: boolean
  activeHighlight: ReleaseHighlightEntry | null
  onCloseHighlight: () => void
  onHighlightAction: (action: ReleaseHighlightAction) => void
  devicesOpen: { initialBot?: BotEndpoint; inbox?: boolean } | null
  onCloseDevices: () => void
  onNavigateDevice: (target: DeviceWorkbenchTarget) => void
  handoffConversationId: string | null
  handoffConversationTitle?: string
  onCloseHandoff: () => void
  onHandoffCompleted: () => void
}

/**
 * 聊天窗口级全局浮层宿主：语音舞台、更新卡、重大更新导览、确认框、多设备工作台、
 * 跨设备会话查看抽屉、会话交接弹窗与独立窗口提示条。
 */
export const ChatGlobalOverlays = memo(function ChatGlobalOverlays({
  lang,
  popoutNotice,
  voiceAudioRef,
  voiceStageOpen,
  voiceSidebarOffset,
  onOpenConversation,
  updateCardSuppressed,
  activeHighlight,
  onCloseHighlight,
  onHighlightAction,
  devicesOpen,
  onCloseDevices,
  onNavigateDevice,
  handoffConversationId,
  handoffConversationTitle,
  onCloseHandoff,
  onHandoffCompleted,
}: ChatGlobalOverlaysProps) {
  return (
    <>
      {popoutNotice && (
        <div className="pointer-events-none absolute bottom-5 left-1/2 z-50 -translate-x-1/2 rounded-lg bg-neutral-900/90 px-3 py-1.5 text-[12px] text-neutral-50 shadow-lg">
          {popoutNotice}
        </div>
      )}
      <audio ref={voiceAudioRef} autoPlay className="hidden" />
      {voiceStageOpen && (
        <Suspense fallback={null}>
          <VoiceStage
            lang={lang}
            sidebarOffset={voiceSidebarOffset}
            onOpenConversation={onOpenConversation}
          />
        </Suspense>
      )}
      <UpdateCard lang={lang} suppressed={updateCardSuppressed} />
      <ReleaseHighlightsModal
        entry={activeHighlight}
        lang={lang}
        onClose={onCloseHighlight}
        onAction={onHighlightAction}
      />
      <AppDialogHost />
      {devicesOpen && (
        <Suspense fallback={null}>
          <DeviceWorkbench
            initialInbox={devicesOpen.inbox}
            initialBot={devicesOpen.initialBot}
            lang={lang}
            onClose={onCloseDevices}
            onNavigate={onNavigateDevice}
          />
        </Suspense>
      )}
      <PeerThreadViewerDrawer
        lang={lang}
        onConnectedToInteract={handlePeerThreadConnect}
      />
      <ThreadHandoffModal
        open={Boolean(handoffConversationId)}
        conversationId={handoffConversationId}
        conversationTitle={handoffConversationTitle}
        lang={lang}
        onClose={onCloseHandoff}
        onHandoffCompleted={onHandoffCompleted}
      />
    </>
  )
})
