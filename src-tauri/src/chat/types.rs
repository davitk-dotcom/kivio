use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat::model::ModelMessage;
use crate::mcp::types::ChatToolArtifact;
pub use kivio_host_core::chat_types::*;

fn deserialize_tool_history<'de, D>(deserializer: D) -> Result<Vec<ToolCallRecord>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let mut records = Vec::<ToolCallRecord>::deserialize(deserializer)?;
    for record in &mut records {
        crate::external_agents::ask_user::restore_codex_question_privacy(record);
    }
    Ok(records)
}

/// 对话消息
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_model: Option<Box<TurnModel>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_diff: Option<crate::chat::turn_diff::TurnDiffSummary>,
    pub id: String,
    pub role: String, // "user" | "assistant"
    pub content: String,
    /// Task that woke this turn. The original content remains the provider's input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_task_id: Option<String>,
    /// Link to the original Bot message. Keep the full prompt for provider history.
    #[serde(
        default,
        rename = "botDirectMessage",
        skip_serializing_if = "Option::is_none"
    )]
    pub bot_direct_message: Option<Value>,
    /// Private message deliberately selected by the human author of this chat turn.
    #[serde(
        default,
        rename = "botDirectReplyTo",
        skip_serializing_if = "Option::is_none"
    )]
    pub bot_direct_reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub irc_message: Option<crate::chat::sub_agent::view::SubagentIrcMessage>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub reasoning: Option<String>,
    #[serde(default)]
    pub artifacts: Vec<ChatToolArtifact>,
    #[serde(default, deserialize_with = "deserialize_tool_history")]
    pub tool_calls: Vec<ToolCallRecord>,
    #[serde(default)]
    pub segments: Vec<ChatMessageSegment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_plan: Option<AgentPlanState>,
    /// Hidden OpenAI-compatible transcript messages produced while answering this UI message.
    ///
    /// Tool calls stay rendered as metadata in `tool_calls`, but strict tool-calling
    /// providers such as DeepSeek need the original assistant `tool_calls` messages
    /// and matching `role: tool` results replayed in later requests.
    #[serde(default)]
    pub api_messages: Vec<Value>,
    /// Canonical provider-agnostic transcript messages produced while answering this UI message.
    ///
    /// New replay paths prefer this field. `api_messages` stays readable for legacy
    /// conversations and OpenAI-compatible debugging.
    #[serde(default)]
    pub model_messages: Vec<ModelMessage>,
    #[serde(default)]
    pub active_skill_id: Option<String>,
    /// How this assistant message was produced: `send` or `regenerate`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_entry: Option<String>,
    /// Final stream outcome for this assistant message: `completed`, `cancelled`, or `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_outcome: Option<String>,
    /// For a failed external turn, whether its request may have reached the native session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_possibly_sent: Option<bool>,
    /// Elapsed time from reply start through generation, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_duration_ms: Option<u64>,
    /// 降级兜底的结构化描述：模型调用失败、但本轮已有工具结果时填充。
    /// 前端渲染成独立错误卡片；正文 `content` 不再混入故障文案。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded: Option<crate::chat::recovery_policy::DegradedAnswer>,
    /// Provider-reported usage accumulated across all model calls of this reply
    /// (planning/synthesis/compaction). None when the provider reports no usage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::chat::model::ModelUsage>,
    /// Provider-reported usage of the **last** model call of this reply (真实用量锚点)。
    /// 与累计 `usage` 区分：累计是多步 prompt 之和、会虚高数倍，不能当锚点；锚点必须是单次调用
    /// 的 usage，代表「本轮结束时整个对话 prompt 的真实大小」。下一轮 / footer 据此把上下文占用
    /// 锚定到 provider 实报值（见 `chat/agent/context_estimate.rs`）。旧会话无字段 → None → 回落估算。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_usage: Option<crate::chat::model::ModelUsage>,
    /// Sum of this reply's complete cache pairs. Missing telemetry is absent, not zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_pair_input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_pair_read: Option<u64>,
    /// 多模型一问多答（任务 06-30）：同一条 user 消息 fan-out 出的 N 条 assistant 共享同一个
    /// group_id；单模型回答为 None（旧会话缺字段反序列化为 None，向后兼容）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    /// 该 assistant 实际所用 provider id（多模型时每条各记自己的；单模型为 None，回退会话级
    /// `Conversation.provider_id`）。供前端列头「model | provider」展示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// 该 assistant 实际所用 model（多模型时每条各记自己的；单模型为 None，回退会话级
    /// `Conversation.model`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub timestamp: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExternalHistoryTransition {
    pub id: String,
    pub committed_revision: u64,
    pub through_message_id: Option<String>,
    pub method: ExternalHistoryMethod,
    #[serde(default)]
    pub allow_provider_resume: bool,
    pub delivery: ExternalHistoryDelivery,
}

impl ExternalHistoryTransition {
    pub(crate) fn new(conversation: &Conversation, method: ExternalHistoryMethod) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            committed_revision: conversation.revision.saturating_add(1),
            through_message_id: conversation
                .messages
                .last()
                .map(|message| message.id.clone()),
            method: if !conversation.agent_handoffs.is_empty()
                || conversation
                    .external_history
                    .as_ref()
                    .is_some_and(|old| old.method == ExternalHistoryMethod::ProviderHandoff)
            {
                ExternalHistoryMethod::ProviderHandoff
            } else {
                method
            },
            allow_provider_resume: false,
            delivery: ExternalHistoryDelivery::Ready,
        }
    }

    pub(crate) fn prefix<'a>(
        &self,
        conversation: &'a Conversation,
    ) -> Result<&'a [ChatMessage], String> {
        match &self.through_message_id {
            None => Ok(&[]),
            Some(id) => conversation
                .messages
                .iter()
                .position(|message| &message.id == id)
                .map(|index| &conversation.messages[..=index])
                .ok_or_else(|| "External history boundary no longer exists".into()),
        }
    }
}

/// 完整对话数据（存储在 conversations/{id}.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    /// Monotonic on-disk revision maintained by `ConversationRepository`.
    /// Keep it before the history so freshness checks read only the header.
    /// Legacy conversation files deserialize as revision 0.
    #[serde(default)]
    pub revision: u64,
    /// Keep this before both histories, including an explicit null for ordinary chats.
    #[serde(default)]
    pub goal_state: Option<GoalState>,
    #[serde(default)]
    pub agent_runtime: AgentRuntimeConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin_history: Option<Box<crate::chat::session_history::BuiltinHistory>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_history: Option<ExternalHistoryTransition>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_handoffs: Vec<AgentHandoff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_cwd: Option<String>,
    /// 新对话选择「新建 worktree」后，agent 在这个独立工作树里读写。发出第一条消息前确定，之后不再改变。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<ConversationWorktree>,
    /// Derived at the storage boundary; never accepted from persisted JSON.
    #[serde(default, skip_deserializing)]
    pub runtime_locked: bool,
    pub title: String,
    pub provider_id: String,
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub active_skill_id: Option<String>,
    #[serde(default)]
    pub assistant_id: Option<String>,
    #[serde(default)]
    pub assistant_snapshot: Option<ChatAssistantSnapshot>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub pinned: bool,
    /// 对话库归档：侧栏默认隐藏，对话库「归档」书架可见。旧文件缺字段 = false。
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    /// 所属「集」(人设分组) id。与 `project_id`、`bot_id` 互斥：至多一个有值。
    #[serde(default)]
    pub set_id: Option<String>,
    /// 所属「Bot」id。与 `project_id`、`set_id` 严格互斥。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub context_state: ConversationContextState,
    #[serde(default)]
    pub agent_todo_state: AgentTodoState,
    #[serde(default)]
    pub agent_plan_state: AgentPlanState,
    /// 本会话挂载的知识库 id 列表；`knowledge_search` 缺省检索这些库。
    #[serde(default)]
    pub knowledge_base_ids: Vec<String>,
    /// 强制检索：开启后系统提示要求模型回答前必须先调用 `knowledge_search`。默认关。
    #[serde(default)]
    pub force_knowledge_search: bool,
    /// Folders this conversation may read/write besides the project working
    /// directory. Does not change which 项目 the conversation belongs to, and
    /// does not change the working directory used to import/resume a native session.
    #[serde(default)]
    pub additional_directories: Vec<AdditionalDirectory>,
    /// 每对话「思考等级」：`"off"|"low"|"medium"|"high"`，`None` = 跟随全局思考开关。
    #[serde(default)]
    pub thinking_level: Option<String>,
    /// 会话级联网搜索模式（任务 07-23）。`None` = 未设置，运行时回退全局 `nativeTools.webSearch`。
    #[serde(default)]
    pub web_search_mode: Option<WebSearchMode>,
    /// 多模型一问多答（任务 06-30，决策 D2）：会话级持久化的多答模型集合（上限 4）。
    /// 空或单元素 = 单模型现状。一条 user 消息会 fan-out 给这些模型并发回答。
    #[serde(default)]
    pub reply_models: Vec<ModelRef>,
    /// 多答组的「选中条」（决策 D5）：group_id → 被采纳进下一轮历史的 assistant message_id。
    /// 无记录时取该组顺序第一条。serde default 为空（旧会话兼容）。
    #[serde(default)]
    pub group_selections: HashMap<String, String>,
    /// 对话分支来源（方案 B）：非 None 表示本对话是从某对话某消息处分叉而来。
    /// serde default ⇒ 旧对话 JSON 缺字段正常反序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<ForkOrigin>,
}

impl Conversation {
    pub(crate) fn matches_new_expert(&self, expert: &ChatAssistantSnapshot) -> bool {
        if self.knowledge_base_ids != expert.defaults.knowledge_base_ids {
            return false;
        }
        // On a new chat every default library is mounted by the expert.
        let mut expected = expert.clone();
        expected
            .mounted_default_ids
            .clone_from(&expert.defaults.knowledge_base_ids);
        self.assistant_snapshot.as_ref() == Some(&expected)
    }

    pub(crate) fn apply_assistant(&mut self, snapshot: Option<ChatAssistantSnapshot>) {
        if let Some(previous) = &self.assistant_snapshot {
            self.knowledge_base_ids
                .retain(|id| !previous.mounted_default_ids.contains(id));
        }
        let mut snapshot = snapshot;
        if let Some(next) = &mut snapshot {
            let mut mounted = Vec::new();
            for id in &next.defaults.knowledge_base_ids {
                if !self.knowledge_base_ids.contains(id) {
                    self.knowledge_base_ids.push(id.clone());
                    mounted.push(id.clone());
                }
            }
            next.mounted_default_ids = mounted;
        }
        self.active_skill_id = None;
        self.assistant_id = snapshot.as_ref().map(|assistant| assistant.id.clone());
        self.assistant_snapshot = snapshot;
    }

    pub(crate) fn set_knowledge_bases(&mut self, ids: Vec<String>) {
        if let Some(snapshot) = &mut self.assistant_snapshot {
            snapshot.mounted_default_ids.retain(|id| ids.contains(id));
        }
        self.knowledge_base_ids = ids;
    }

    pub(crate) fn attach_manual_knowledge_bases(&mut self, ids: &[String]) {
        if let Some(snapshot) = &mut self.assistant_snapshot {
            snapshot.mounted_default_ids.retain(|id| !ids.contains(id));
        }
        for id in ids {
            if !id.is_empty() && !self.knowledge_base_ids.contains(id) {
                self.knowledge_base_ids.push(id.clone());
            }
        }
    }

    /// Changing a selected answer also changes the input represented by a saved
    /// summary/tail. Callers validate membership before selecting an answer.
    pub(crate) fn select_group_answer(&mut self, group_id: String, message_id: String) {
        if self.group_selections.get(&group_id) == Some(&message_id) {
            return;
        }
        // Use the earliest sibling, not the newly selected answer: a new answer
        // can follow the snapshot while replacing one already inside it.
        if let Some(index) = self.messages.iter().position(|message| {
            message.role == "assistant" && message.group_id.as_deref() == Some(&group_id)
        }) {
            self.invalidate_summary_from(index);
        }
        self.group_selections.insert(group_id, message_id);
    }

    pub(crate) fn invalidate_summary_from(&mut self, changed_index: usize) {
        let Some(summary) = self.context_state.summary.as_mut() else {
            return;
        };
        let through = summary
            .replay
            .as_ref()
            .map(|replay| replay.through_message_id.as_str())
            .unwrap_or(&summary.source_until_message_id);
        let boundary = self
            .messages
            .iter()
            .position(|message| message.id == through);
        if boundary.map(|index| changed_index <= index).unwrap_or(true) {
            summary.stale = true;
            self.context_state.status = "stale".to_string();
        }
    }

    /// Inclusive index of the last message discarded by the latest context clear.
    ///
    /// If the cutoff message was deleted but later messages remain, fall back to
    /// the last remaining message at or before the clear timestamp. If the user
    /// rewound past the clear (cutoff gone and no later messages), returns `None`
    /// so those restored messages re-enter the live context.
    pub(crate) fn context_clear_until_index(&self) -> Option<usize> {
        let last = self.context_state.clear_boundaries.last()?;
        if let Some(idx) = self
            .messages
            .iter()
            .position(|message| message.id == last.source_until_message_id)
        {
            return Some(idx);
        }
        let has_later = self
            .messages
            .iter()
            .any(|message| message.timestamp > last.created_at);
        if !has_later {
            return None;
        }
        self.messages
            .iter()
            .enumerate()
            .filter(|(_, message)| message.timestamp <= last.created_at)
            .map(|(idx, _)| idx)
            .last()
    }

    /// First message index that still belongs to the live model context after a clear.
    /// Equal to `len` when the cutoff is the last message (empty live window).
    pub(crate) fn context_clear_start_index(&self) -> usize {
        self.context_clear_until_index()
            .map(|idx| idx + 1)
            .unwrap_or(0)
    }
}

/// 对话列表项（index.json 中的元数据）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationListItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) legacy_header: Option<LegacyIndexHeader>,
    pub id: String,
    /// `None` identifies a legacy index entry that must be reconciled from the
    /// conversation file before the index can be trusted again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    pub title: String,
    pub preview: String, // 最后一条消息的前 100 字符
    pub provider_id: String,
    pub model: String,
    pub message_count: usize,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub pinned: bool,
    /// 对话库归档（与 Conversation.archived 同步进 index）。
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    /// 所属「集」id（与 project_id、bot_id 互斥）。
    #[serde(default)]
    pub set_id: Option<String>,
    /// 所属「Bot」id（与 project_id、set_id 互斥）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    #[serde(default)]
    pub assistant_id: Option<String>,
    #[serde(default)]
    pub assistant_name: Option<String>,
    #[serde(default)]
    pub agent_runtime: AgentRuntimeConfig,
    /// 对话分支来源（方案 B）。旧索引缺字段正常反序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<ForkOrigin>,
    /// 独立 worktree 工作目录与分支。旧索引缺字段正常反序列化。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<ConversationWorktree>,
}

/// 侧栏全局搜索命中：在列表元数据上附带首个匹配位置，供高亮片段与跳转消息。
/// `#[serde(flatten)]` 保持旧字段扁平，前端可当 ConversationListItem 用。
#[derive(Debug, Clone, Serialize)]
pub struct ConversationSearchHit {
    #[serde(flatten)]
    pub item: ConversationListItem,
    /// title | preview | folder | assistant | model | content | reasoning
    pub match_field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_message_id: Option<String>,
    /// 围绕关键词的上下文片段（已折叠空白）；标题/文件夹命中时可能为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_snippet: Option<String>,
}

/// 对话索引文件结构
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConversationIndex {
    pub conversations: Vec<ConversationListItem>,
}

impl From<&Conversation> for ConversationListItem {
    fn from(conv: &Conversation) -> Self {
        let preview = conv
            .messages
            .iter()
            .rev()
            .find(|m| {
                (m.role == "user" || m.role == "assistant")
                    && !(m.role == "user" && crate::bots::types::is_bot_kickoff_message(&m.content))
            })
            .map(|m| {
                let text = m.content.trim();
                crate::chat::agent::execute::truncate_chars(text, 100)
            })
            .unwrap_or_default();

        ConversationListItem {
            legacy_header: None,
            id: conv.id.clone(),
            revision: Some(conv.revision),
            title: conv.title.clone(),
            preview,
            provider_id: conv.provider_id.clone(),
            model: conv.model.clone(),
            message_count: conv.messages.len(),
            created_at: conv.created_at,
            updated_at: conv.updated_at,
            pinned: conv.pinned,
            archived: conv.archived,
            folder: conv.folder.clone(),
            project_id: conv.project_id.clone(),
            set_id: conv.set_id.clone(),
            bot_id: conv.bot_id.clone(),
            assistant_id: conv.assistant_id.clone(),
            assistant_name: conv
                .assistant_snapshot
                .as_ref()
                .map(|snapshot| snapshot.name.clone()),
            agent_runtime: conv.agent_runtime.clone(),
            forked_from: conv.forked_from.clone(),
            worktree: conv.worktree.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn loading_legacy_codex_questions_recovers_privacy_from_the_native_arguments() {
        let input = serde_json::json!({"questions":[
            {"id":"pin","question":"Private code?","isSecret":true},
            {"id":"color","question":"Color?"}
        ]});
        let msg: super::ChatMessage = serde_json::from_value(serde_json::json!({
            "id":"m","role":"assistant","content":"","timestamp":1,"tool_calls":[{
                "id":"t","name":"requestUserInput","status":"success","arguments":input.to_string(),
                "result_preview":"entered private-example","error":"error with private-example",
                "structured_content":{"askUser":{"phase":"answered","questions":[{"id":"pin"},{"id":"color"}],
                    "answers":{"pin":{"custom_text":"private-example"},"color":{"custom_text":"Blue"}}}}
            }]
        })).unwrap();
        let card = &msg.tool_calls[0].structured_content.as_ref().unwrap()["askUser"];
        assert_eq!(card["questions"][0]["is_secret"], true);
        assert_eq!(card["answers"]["color"]["custom_text"], "Blue");
        assert!(!serde_json::to_string(&msg)
            .unwrap()
            .contains("private-example"));
    }
    use super::*;

    // 多模型一问多答（任务 06-30 步骤 2）：旧会话 JSON 缺新字段时反序列化不崩（R9/AC6）。

    #[test]
    fn chat_message_deserializes_without_multi_model_fields() {
        // 旧版 assistant 消息，没有 group_id / provider_id / model。
        let json = r#"{
            "id": "msg_old",
            "role": "assistant",
            "content": "hello",
            "timestamp": 123
        }"#;
        let msg: ChatMessage = serde_json::from_str(json).expect("legacy ChatMessage parses");
        assert_eq!(msg.id, "msg_old");
        assert!(msg.group_id.is_none());
        assert!(msg.provider_id.is_none());
        assert!(msg.model.is_none());
    }

    // 会话级三态联网搜索（任务 07-23，R1）：老会话 web_search_mode 缺字段反序列化为 None，
    // 且有效模式回退全局 nativeTools.webSearch，保证旧对话行为逐字节不变。
    #[test]
    fn conversation_deserializes_without_web_search_mode_field() {
        // 只给必需字段的最小老会话 JSON（无 web_search_mode）。
        let json = r#"{
            "id": "conv_old",
            "title": "old",
            "provider_id": "openai",
            "model": "gpt-4o",
            "messages": [],
            "created_at": 1,
            "updated_at": 1
        }"#;
        let conv: Conversation =
            serde_json::from_str(json).expect("legacy Conversation parses without web_search_mode");
        assert!(conv.web_search_mode.is_none());
    }

    #[test]
    fn web_search_mode_resolve_falls_back_to_global() {
        let mut settings = crate::settings::Settings::default();
        // None（老会话/未设置）→ 依全局开关：on ⇒ ThirdParty，off ⇒ Off。
        settings.chat_tools.native_tools.web_search = true;
        assert_eq!(
            WebSearchMode::resolve(None, &settings),
            WebSearchMode::ThirdParty
        );
        settings.chat_tools.native_tools.web_search = false;
        assert_eq!(WebSearchMode::resolve(None, &settings), WebSearchMode::Off);
        // 显式设过 ⇒ 无视全局，原样返回（即便全局 off 也保留会话选择）。
        assert_eq!(
            WebSearchMode::resolve(Some(WebSearchMode::Builtin), &settings),
            WebSearchMode::Builtin
        );
        assert_eq!(
            WebSearchMode::resolve(Some(WebSearchMode::Off), &settings),
            WebSearchMode::Off
        );
        settings.chat_tools.native_tools.web_search = true;
        assert_eq!(
            WebSearchMode::resolve(Some(WebSearchMode::Off), &settings),
            WebSearchMode::Off
        );
    }

    #[test]
    fn chat_message_roundtrips_multi_model_fields() {
        let json = r#"{
            "id": "msg_new",
            "role": "assistant",
            "content": "hi",
            "group_id": "grp_1",
            "provider_id": "openai",
            "model": "gpt-4o",
            "timestamp": 9
        }"#;
        let msg: ChatMessage = serde_json::from_str(json).expect("new ChatMessage parses");
        assert_eq!(msg.group_id.as_deref(), Some("grp_1"));
        assert_eq!(msg.provider_id.as_deref(), Some("openai"));
        assert_eq!(msg.model.as_deref(), Some("gpt-4o"));
        // 重新序列化再反序列化保持一致。
        let again: ChatMessage =
            serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
        assert_eq!(again.group_id, msg.group_id);
        assert_eq!(again.model, msg.model);
    }

    #[test]
    fn conversation_deserializes_without_multi_model_fields() {
        // 旧版会话，没有 reply_models / group_selections。
        let json = r#"{
            "id": "conv_old",
            "title": "t",
            "provider_id": "p",
            "model": "m",
            "messages": [],
            "created_at": 1,
            "updated_at": 2
        }"#;
        let conv: Conversation = serde_json::from_str(json).expect("legacy Conversation parses");
        assert_eq!(conv.id, "conv_old");
        assert!(conv.reply_models.is_empty());
        assert!(conv.group_selections.is_empty());
    }

    #[test]
    fn conversation_roundtrips_multi_model_fields() {
        let json = r#"{
            "id": "conv_new",
            "title": "t",
            "provider_id": "p",
            "model": "m",
            "messages": [],
            "reply_models": [
                {"provider_id": "openai", "model": "gpt-4o"},
                {"provider_id": "anthropic", "model": "claude-3"}
            ],
            "group_selections": {"grp_1": "msg_a"},
            "created_at": 1,
            "updated_at": 2
        }"#;
        let conv: Conversation = serde_json::from_str(json).expect("new Conversation parses");
        assert_eq!(conv.reply_models.len(), 2);
        assert_eq!(conv.reply_models[0].provider_id, "openai");
        assert_eq!(conv.reply_models[0].model, "gpt-4o");
        assert_eq!(
            conv.group_selections.get("grp_1").map(String::as_str),
            Some("msg_a")
        );
    }
}
