use serde::{Deserialize, Serialize};

/// Agent 运行时种类：内置 loop 或外部 CLI。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentRuntimeKind {
    #[default]
    Builtin,
    /// Built-in conversational runtime: research tools only (search/fetch/KB/read-only MCP).
    Chat,
    External,
}

/// 对话级 Agent 运行时配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentRuntimeConfig {
    #[serde(default)]
    pub kind: AgentRuntimeKind,
    #[serde(default)]
    pub external_agent_id: Option<String>,
    #[serde(default)]
    pub external_model: Option<String>,
    #[serde(default)]
    pub external_reasoning: Option<String>,
    #[serde(default)]
    pub external_service_tier: Option<String>,
    /// External-CLI sandbox/permission level (claude --permission-mode / codex --sandbox).
    #[serde(default)]
    pub external_sandbox: Option<String>,
    /// dsh Agent preset：`standard` / `code` / `minimal` / `cordis`。其它 CLI 忽略。
    #[serde(default)]
    pub external_agent_preset: Option<String>,
}

impl Default for AgentRuntimeConfig {
    fn default() -> Self {
        Self {
            kind: AgentRuntimeKind::Builtin,
            external_agent_id: None,
            external_model: None,
            external_reasoning: None,
            external_service_tier: None,
            external_sandbox: None,
            external_agent_preset: None,
        }
    }
}

impl AgentRuntimeConfig {
    pub fn is_external(&self) -> bool {
        self.kind == AgentRuntimeKind::External
            && self
                .external_agent_id
                .as_ref()
                .is_some_and(|id| !id.trim().is_empty())
    }

    pub fn is_chat(&self) -> bool {
        self.kind == AgentRuntimeKind::Chat
    }
}
