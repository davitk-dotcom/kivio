import { parseBotAvatarValue } from '../../api/botContracts'
import { BotAvatar } from './BotAvatar'

// A path on another host must never be fetched through the active device.
export function DeviceBotAvatar({ bot, size = 26 }: {
  bot: { avatar?: unknown; color?: string | null; paused?: boolean }
  size?: number
}) {
  const avatar = parseBotAvatarValue(bot.avatar)
  const portable = avatar && (avatar.kind !== 'image' || avatar.dataUrl.startsWith('data:image/'))
  return <span aria-hidden="true" className="inline-flex shrink-0">
    <BotAvatar avatar={portable ? avatar : { kind: 'mascot', id: 'seahorse' }}
      size={size} paused={bot.paused} color={bot.color ?? undefined} />
  </span>
}
