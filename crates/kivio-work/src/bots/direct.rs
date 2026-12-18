//! Pure helpers for Bot-to-Bot direct mail framing, receipts, and round settlement.

use kivio_chat_core::types::ChatMessage;
use serde_json::{json, Value};

use super::store::{direct::DirectMessage, BotStore};

pub use super::store::direct::DIRECT_MESSAGE_PREFIX as PREFIX;
pub const CHANGED: &str = "bot-direct-message-changed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectQueueStatus {
    Pending,
    Completed,
    Failed,
    Interrupted,
    Cancelled,
}

pub fn reference(m: &DirectMessage) -> Value {
    json!({
        "messageId": m.message_id,
        "threadId": m.thread_id,
        "senderBotId": m.from_bot_id,
        "recipientBotId": m.to_bot_id,
    })
}

pub fn receipt(store: &BotStore, m: &DirectMessage) -> Result<Value, String> {
    Ok(json!({
        "status": "saved",
        "messageId": m.message_id,
        "threadId": m.thread_id,
        "message_id": m.message_id,
        "thread_id": m.thread_id,
        "botDirectMessage": reference(m),
        "toBotId": m.to_bot_id,
        "toBotName": store.get_bot(&m.to_bot_id)?.name,
        "fromBotName": store.get_bot(&m.from_bot_id)?.name,
        "targetConversationId": m.target_conversation_id,
        "deliveryState": m.delivery,
        "error": m.error,
        "subject": m.subject,
    }))
}

pub fn prompt(sender: &str, subject: &str, body: &str, id: &str) -> Result<String, String> {
    let quoted = format!("来自「{sender}」 · {subject}\n{body}").replace('\n', "\n> ");
    let text = format!(
        "[Bot 私聊]\n> {quoted}\n\n本条消息 ID：{id}。请用 bot_send(action=reply, reply_to=本条消息 ID, kind=follow_up|answer|correction|blocked|progress|acknowledged|completed, body=正文) 显式发信。progress 和 acknowledged 只记录。内置运行时可读取 tool://bot_send，本地 CLI 可用 tool_search 查找 bot_send。每次新发信使用独立 operation_key，重试复用同一键。"
    );
    let host = crate::host::host();
    host.validate_queue_submission(&text)
        .map_err(|e| format!("私聊提示无法投递，请缩短消息后重试：{e}"))?;
    host.validate_automation_prompt(&text)?;
    Ok(text)
}

pub fn saved_input_id(message: &ChatMessage) -> Option<&str> {
    let id = message
        .bot_direct_message
        .as_ref()?
        .get("messageId")?
        .as_str()?;
    (message.role == "user" && id == message.id).then_some(id)
}

pub fn round_result_for_status(
    status: DirectQueueStatus,
    error: Option<&str>,
) -> Option<Result<(), String>> {
    match status {
        DirectQueueStatus::Completed => Some(Ok(())),
        DirectQueueStatus::Failed => Some(Err(error
            .map(str::to_owned)
            .unwrap_or_else(|| "接收方回合执行失败".into()))),
        DirectQueueStatus::Interrupted => Some(Err(match error {
            Some(reason) => format!("接收方回合已中断：{reason}"),
            None => "接收方回合已中断".into(),
        })),
        DirectQueueStatus::Cancelled => Some(Err("接收方回合已取消".into())),
        DirectQueueStatus::Pending => None,
    }
}

pub fn settle_round_status(
    store: &BotStore,
    message_id: &str,
    status: DirectQueueStatus,
    error: Option<&str>,
) -> Result<(), String> {
    if let Some(result) = round_result_for_status(status, error) {
        store.direct_settle_round(message_id, result.err().as_deref())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_prompt_preserves_chinese_at_the_queue_byte_limit_and_rejects_overflow() {
        let id = format!("{PREFIX}{}", uuid::Uuid::nil());
        let envelope = prompt("邮件管家", "工作邮箱", "", &id).unwrap().len();
        let body_bytes = 16 * 1024 - envelope;
        let body = "信".repeat(body_bytes / 3) + &"a".repeat(body_bytes % 3);
        let text = prompt("邮件管家", "工作邮箱", &body, &id).unwrap();
        assert_eq!(text.len(), 16 * 1024);
        assert!(text.contains(&body));
        let error = prompt("邮件管家", "工作邮箱", &(body + "信"), &id).unwrap_err();
        assert!(error.contains("缩短消息"));
    }
}
