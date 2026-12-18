//! Thin host bridge & re-exports for `kivio_chat_core::storage`.
//!
//! Installs `KivioChatCoreHost` lazily on first `AppHandle` storage access (or
//! explicitly via `ensure_host_installed()`) and binds `ChatDataRoot` to
//! `crate::host::AppHandle` so all `crate::chat::storage::*` paths remain
//! 100% backward compatible.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::host::{AppHandle, Manager};
pub use kivio_chat_core::storage::*;

struct KivioChatCoreHost;

impl kivio_chat_core::ChatCoreHost for KivioChatCoreHost {
    fn app_data_dir(&self) -> Option<PathBuf> {
        crate::app_data::app_data_dir()
    }

    fn ordinary_workspace_directory(
        &self,
        configured_root: &str,
        conversation_id: &str,
    ) -> Result<PathBuf, String> {
        crate::native_tools::ordinary_workspace_directory(configured_root, conversation_id)
    }

    fn conversation_workspace_directory(
        &self,
        configured_root: &str,
        conversation_id: &str,
    ) -> Result<PathBuf, String> {
        crate::native_tools::conversation_workspace_directory(configured_root, conversation_id)
    }

    fn remove_sandbox_exports_for_conversation(&self, conversation_id: &str) {
        crate::native_tools::remove_sandbox_exports_for_conversation(conversation_id);
    }

    fn preflight_directory_merge(&self, source: &Path, target: &Path) -> Result<(), String> {
        crate::native_tools::preflight_directory_merge(source, target)
    }

    fn merge_directory_without_overwrite(
        &self,
        source: &Path,
        target: &Path,
    ) -> Result<(), String> {
        crate::native_tools::merge_directory_without_overwrite(source, target)
    }

    fn prettify_conversation_mentions(&self, text: &str) -> String {
        crate::chat::conversation_mentions::prettify_conversation_mentions(text)
    }

    fn html_to_text(&self, html: &str) -> String {
        crate::native_tools::html_to_text(html)
    }

    fn reveal_file_in_manager(&self, path: &Path) -> Result<(), String> {
        #[cfg(feature = "desktop")]
        {
            crate::dock::fs::reveal_file_in_manager(path)
        }
        #[cfg(not(feature = "desktop"))]
        {
            let _ = path;
            Err("当前运行环境不支持打开文件位置".to_string())
        }
    }

    fn history_boundary_directory(
        &self,
        metadata: &crate::chat::Conversation,
        indices: &HashMap<String, usize>,
    ) -> Vec<serde_json::Value> {
        crate::chat::commands::catalog::history_boundary_directory(metadata, indices)
    }

    fn apply_pending_subagent_progress(
        &self,
        app_data_dir: &Path,
        conversation: &mut crate::chat::Conversation,
    ) -> Vec<String> {
        let root = app_data_dir.to_path_buf();
        let Ok(pending) = crate::chat::sub_agent::progress::pending(&root, &conversation.id) else {
            return Vec::new();
        };
        crate::chat::sub_agent::progress::apply(conversation, &pending)
            .into_iter()
            .filter_map(|p| p.into_os_string().into_string().ok())
            .collect()
    }

    fn clear_applied_subagent_progress(
        &self,
        _app_data_dir: &Path,
        _conversation_id: &str,
        applied: &[String],
    ) {
        let paths: Vec<PathBuf> = applied.iter().map(PathBuf::from).collect();
        crate::chat::sub_agent::progress::clear_applied(&paths);
    }

    fn merge_subagent_message(
        &self,
        previous: &crate::chat::ChatMessage,
        next: &mut crate::chat::ChatMessage,
    ) {
        crate::chat::sub_agent::progress::merge_message(previous, next);
    }

    fn restore_subagent_snapshot(
        &self,
        message: &mut crate::chat::ChatMessage,
        update: kivio_host_core::chat_protocol::ChatSubagentSnapshot,
    ) {
        use crate::chat::sub_agent::progress::{merge_tool, TaskProgressRecord};
        let kivio_host_core::chat_protocol::ChatSubagentSnapshot::SubagentUpdated {
            parent_tool_call_id,
            external_session_id,
            task_id,
            name,
            model,
            generation,
            child_run_id,
            progress,
            depth,
            status,
            preview,
            steps,
        } = update;
        let interrupted = matches!(status.as_str(), "pending" | "running");
        let status = if interrupted {
            "aborted".into()
        } else {
            status
        };
        if external_session_id.is_none() {
            if let Some(tool) = message
                .tool_calls
                .iter_mut()
                .find(|tool| tool.source == "native" && tool.id == parent_tool_call_id)
            {
                merge_tool(
                    tool,
                    &TaskProgressRecord {
                        timeline: None,
                        message_id: Some(message.id.clone()),
                        tool_call_id: parent_tool_call_id,
                        task_id,
                        name,
                        model,
                        generation,
                        run_id: child_run_id,
                        progress,
                        depth,
                        status,
                        preview,
                        steps,
                    },
                    interrupted,
                );
            }
        }
    }

    fn apply_run_compaction(
        &self,
        conversation: &mut crate::chat::Conversation,
        boundaries: Vec<kivio_host_core::chat_types::CompactionBoundaryRecord>,
        summary: Option<kivio_host_core::chat_types::ConversationContextSummary>,
    ) {
        crate::chat::commands::context::apply_run_compaction(conversation, boundaries, summary);
    }

    fn build_recovered_assistant_message(
        &self,
        message_id: String,
        content: String,
        reasoning: Option<String>,
        artifacts: Vec<kivio_agent_sdk::model::types::ModelArtifact>,
        tool_calls: Vec<kivio_host_core::chat_types::ToolCallRecord>,
        segments: Vec<kivio_host_core::chat_types::ChatMessageSegment>,
        stream_outcome: Option<&str>,
        group_meta: Option<(String, String, String)>,
    ) -> crate::chat::ChatMessage {
        crate::chat::commands::build_assistant_message(
            message_id,
            content,
            reasoning,
            artifacts,
            tool_calls,
            Vec::new(),
            segments,
            None,
            None,
            stream_outcome,
            None,
            None,
            None,
            group_meta,
        )
    }

    fn is_placeholder_title(&self, title: &str) -> bool {
        crate::chat::commands::title::is_placeholder_title(title)
    }

    fn subagent_irc_model_input(
        &self,
        incoming: &kivio_host_core::chat_types::SubagentIrcMessage,
    ) -> serde_json::Value {
        crate::chat::sub_agent::view::model_input(incoming)
    }

    fn subagent_report_input(&self, content: &str) -> serde_json::Value {
        crate::chat::sub_agent::delivery::report_input(content)
    }

    fn native_branch_owner(
        &self,
        chat: &crate::chat::Conversation,
    ) -> kivio_host_core::chat_types::AgentIdentity {
        crate::chat::agent_handoff::native_branch_owner(chat)
    }

    fn restore_native_branch(
        &self,
        chat: &mut crate::chat::Conversation,
        owner: Option<kivio_host_core::chat_types::AgentIdentity>,
    ) -> Result<(), String> {
        crate::chat::agent_handoff::restore_native_branch(chat, owner)
    }

    fn restore_after_truncation(
        &self,
        chat: &mut crate::chat::Conversation,
        before: &crate::chat::Conversation,
        prefix_end: usize,
    ) -> Result<(), String> {
        crate::chat::agent_handoff::restore_after_truncation(chat, before, prefix_end)
    }

    fn legacy_outputs_dir(&self, conversation_id: &str) -> Result<PathBuf, String> {
        crate::native_tools::legacy_outputs_dir(conversation_id)
    }

    fn normalize_history_message(&self, message: &mut crate::chat::ChatMessage) {
        crate::chat::commands::catalog::normalize_history_message(message);
    }
}

/// Registers Kivio's `ChatCoreHost` implementation once per process. Idempotent.
pub(crate) fn ensure_host_installed() {
    kivio_chat_core::install_host(Arc::new(KivioChatCoreHost));
}

impl ChatDataRoot for AppHandle {
    fn chat_data_root(&self) -> Result<PathBuf, String> {
        ensure_host_installed();
        self.path()
            .app_data_dir()
            .map_err(|e| format!("app_data_dir unavailable: {e}"))
    }

    fn notify_shell_project_upserted(&self, project: &crate::chat::ChatProject) {
        crate::remote_web::record_shell_project_upserted(self, project);
    }

    fn notify_shell_project_deleted(&self, project_id: &str) {
        crate::remote_web::record_shell_project_deleted(self, project_id);
    }

    fn notify_shell_projects_upserted(&self, projects: &[crate::chat::ChatProject]) {
        crate::remote_web::record_shell_projects_upserted(self, projects);
    }

    fn notify_shell_set_upserted(&self, set: &crate::chat::ChatSet) {
        crate::remote_web::record_shell_set_upserted(self, set);
    }

    fn notify_shell_set_deleted(&self, set_id: &str) {
        crate::remote_web::record_shell_set_deleted(self, set_id);
    }

    fn notify_shell_sets_upserted(&self, sets: &[crate::chat::ChatSet]) {
        crate::remote_web::record_shell_sets_upserted(self, sets);
    }

    fn notify_shell_conversation_pins_changed(&self, changed: &[(String, bool)]) {
        crate::remote_web::record_shell_conversation_pins_changed(self, changed);
    }

    fn resolve_bot_home(&self, bot_id: &str) -> Result<Option<PathBuf>, String> {
        match crate::bots::resolve_bot_home(self, bot_id) {
            Ok(path) => Ok(Some(path)),
            Err(_) => Ok(None),
        }
    }

    fn configured_working_directory(&self) -> String {
        self.try_state::<crate::state::AppState>()
            .map(|state| {
                state
                    .settings_read()
                    .chat_tools
                    .native_tools
                    .working_directory
                    .clone()
            })
            .unwrap_or_default()
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn update_project(
    app: &AppHandle,
    project_id: &str,
    name: Option<String>,
    description: Option<String>,
    description_set: bool,
    color: Option<String>,
    color_set: bool,
    root_path: Option<String>,
    root_path_set: bool,
) -> Result<crate::chat::ChatProject, String> {
    let repo = crate::chat::repository::repository(app);
    kivio_chat_core::storage::update_project_with_repo(
        &repo,
        app,
        project_id,
        name,
        description,
        description_set,
        color,
        color_set,
        root_path,
        root_path_set,
    )
    .await
}

pub async fn delete_project(app: &AppHandle, project_id: &str) -> Result<(), String> {
    let repo = crate::chat::repository::repository(app);
    kivio_chat_core::storage::delete_project_with_repo(&repo, app, project_id).await
}

pub async fn delete_set(app: &AppHandle, set_id: &str) -> Result<(), String> {
    let repo = crate::chat::repository::repository(app);
    kivio_chat_core::storage::delete_set_with_repo(&repo, app, set_id).await
}

pub async fn migrate_ordinary_conversation_workspaces(
    app: &AppHandle,
    old_root: &str,
    new_root: &str,
) -> Result<(), String> {
    let repo = crate::chat::repository::repository(app);
    kivio_chat_core::storage::migrate_ordinary_conversation_workspaces_with_repo(
        &repo, app, old_root, new_root,
    )
    .await
}
