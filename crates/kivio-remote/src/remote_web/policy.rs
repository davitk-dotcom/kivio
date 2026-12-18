//! Remote Web security allowlists, privilege boundaries, and pure parameter guards.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use kivio_host_core::settings::{ChatMcpServer, Settings};
use serde::Deserialize;
use serde_json::Value;

use crate::kivio_link::auth::{AuthSessionMethod, AuthenticatedEnvironmentSession};

use super::backend::{ApiError, ApiResult};

/// Identifies the authorized developer session owner for privileged workspace / git / terminal commands.
/// Full control requires a verified device key (or local admin); a browser cookie never conveys shell access.
pub fn development_owner(session: &AuthenticatedEnvironmentSession) -> Option<&str> {
    if session.is_local_admin() && session.method == AuthSessionMethod::LocalAdminBearer {
        return Some("admin");
    }
    if session.method != AuthSessionMethod::Dpop
        || !session
            .scopes
            .iter()
            .any(|scope| scope == "environment:full")
    {
        return None;
    }
    session
        .proof_key_thumbprint
        .as_deref()
        .filter(|key| !key.is_empty())
}

// This enum is both the extra allowlist and the dispatcher key. New commands
// cannot be routed by matching a prefix alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevelopmentCommand {
    DockFsCreate,
    DockFsWrite,
    DockFsMove,
    DockFsRename,
    DockFsDelete,
    DockGitInit,
    DockGitStage,
    DockGitStageAll,
    DockGitUnstage,
    DockGitUnstageAll,
    DockGitDiscard,
    DockGitDiscardAll,
    DockGitCommit,
    DockGitPush,
    DockGitPull,
    DockGitPublishReadiness,
    DockGitPublish,
    DockGitSwitchBranch,
    DockGitCreateBranch,
    DockGitAddToGitignore,
    DockPrCheckout,
    DockPrCreate,
    DockPrWatch,
    DockProjectPreview,
    ChatCreateConversationWorktree,
    ChatGenerateCommitMessage,
    DockTerminalCreate,
    DockTerminalRead,
    DockTerminalWrite,
    DockTerminalResize,
    DockTerminalClose,
}

impl DevelopmentCommand {
    pub fn parse(cmd: &str) -> Option<Self> {
        if !cmd.starts_with("dock_")
            && !matches!(
                cmd,
                "chat_create_conversation_worktree" | "chat_generate_commit_message"
            )
        {
            return None;
        }
        Self::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(cmd))
            .ok()
    }

    pub fn requires_receipt(self) -> bool {
        !matches!(
            self,
            Self::DockTerminalRead
                | Self::DockTerminalWrite
                | Self::DockTerminalResize
                | Self::DockGitPublishReadiness
                | Self::DockProjectPreview
        )
    }
}

/// Commands permitted only for authenticated local host-admin callers (`PrimaryLocal`
/// desktop reusing a local `kivio up` daemon, or `kivio pair` / `kivio status` / `kivio link` CLI).
pub fn local_admin_rpc_allowed(cmd: &str) -> bool {
    rpc_allowed(cmd)
        || matches!(
            cmd,
            "remote_web_create_pairing"
                | "remote_web_update_config"
                | "remote_web_revoke_session"
                | "remote_web_reset_master_token"
                | "kivio_primary_local_info"
                | "kivio_link_host_snapshot"
                | "kivio_link_host_update"
                | "kivio_link_approve_device"
                | "kivio_link_revoke_device"
                | "kivio_client_store_read"
                | "kivio_client_store_write"
                | "kivio_ssh_environments_list"
                | "kivio_ssh_environment_connect"
                | "kivio_ssh_environment_disconnect"
                | "kivio_preview_tunnels_list"
                | "kivio_preview_tunnel_open"
                | "kivio_preview_tunnel_close"
        )
}

// Admit remote workbench commands individually so desktop-only OS commands do not become HTTP endpoints.
pub fn rpc_allowed(cmd: &str) -> bool {
    matches!(
        cmd,
        "get_settings"
            | "save_settings"
            | "get_default_prompt_templates"
            | "set_favorite_models"
            | "mark_release_highlights_seen"
            | "list_system_fonts"
            | "get_model_database"
            | "update_model_database"
            | "remote_web_snapshot"
            | "remote_sign_asset_url"
            | "host_resources_snapshot"
            | "kivio_peer_settings"
            | "kivio_peer_client_pairing"
            | "kivio_peer_thread_relay"
            | "kivio_peer_handoff"
            | "create_html_preview"
            | "release_html_preview"
            | "fetch_models"
            | "test_provider_connection"
            | "test_web_search"
            | "network_proxy_test"
            | "check_github_latest_release"
            | "extensions_list"
            | "usage_get_stats"
            | "usage_clear"
            | "usage_sync_cli"
            | "get_request_debug_records"
            | "clear_request_debug_records"
            | "provider_oauth_account"
            | "provider_oauth_usage"
            | "chat_sync_state"
            | "chat_get_conversations"
            | "chat_get_conversation_summaries"
            | "chat_search_conversations"
            | "chat_query_conversations"
            | "chat_get_conversation"
            | "chat_get_conversation_window"
            | "chat_get_conversation_directory"
            | "chat_get_conversation_page"
            | "chat_get_tool_result"
            | "chat_get_turn_diff"
            | "chat_create_conversation"
            | "chat_get_delegated_task"
            | "chat_get_delegation_projection"
            | "chat_get_pending_delegation_parents"
            | "chat_cancel_delegated_task"
            | "chat_list_background_tasks"
            | "chat_clear_finished_background_tasks"
            | "chat_stop_external_background_task"
            | "chat_kill_background_command"
            | "chat_get_assistants"
            | "chat_create_assistant"
            | "chat_update_assistant"
            | "chat_duplicate_assistant"
            | "chat_delete_assistant"
            | "device_project_identities"
            | "device_pending_interactions"
            | "chat_get_projects"
            | "chat_reorder_projects"
            | "chat_create_project"
            | "chat_update_project"
            | "chat_delete_project"
            | "chat_get_sets"
            | "chat_reorder_sets"
            | "chat_create_set"
            | "chat_update_set"
            | "chat_delete_set"
            | "chat_get_conversation_pins"
            | "chat_set_conversation_pins"
            | "chat_delete_conversation"
            | "chat_update_conversation"
            | "chat_regenerate_title"
            | "chat_optimize_prompt"
            | "chat_bulk_update_conversations"
            | "chat_bulk_delete_conversations"
            | "chat_thinking_capabilities_for_model"
            | "chat_update_message"
            | "chat_delete_message"
            | "chat_set_group_selection"
            | "chat_get_branches"
            | "chat_switch_branch"
            | "chat_reply_with_model"
            | "chat_regenerate_message"
            | "chat_rewind_to_message"
            | "chat_fork_conversation"
            | "chat_get_context_stats"
            | "chat_compress_context"
            | "chat_clear_context"
            | "chat_set_agent_plan_mode"
            | "chat_execute_agent_plan"
            | "chat_get_goal"
            | "chat_start_goal"
            | "chat_edit_goal"
            | "chat_pause_goal"
            | "chat_resume_goal"
            | "chat_cancel_goal"
            | "chat_set_goal_user_queue_pending"
            | "chat_continue_goal"
            | "chat_send_message"
            | "chat_cancel_stream"
            | "chat_stop_run"
            | "chat_consent_run"
            | "mobile_catalog"
            | "chat_confirm_tool_call"
            | "chat_respond_session_consent"
            | "chat_submit_user_choice"
            | "chat_steer_message"
            | "chat_follow_up_message"
            | "chat_side_ask_stream"
            | "chat_side_ask_cancel"
            | "chat_subagent_snapshot"
            | "chat_subagent_waiting"
            | "chat_subagent_roles"
            | "chat_subagent_open"
            | "chat_subagent_send"
            | "chat_subagent_kill"
            | "chat_subagent_park"
            | "chat_subagent_transcript"
            | "chat_subagent_activity"
            | "chat_read_attachment"
            | "chat_artifacts_list"
            | "chat_save_pasted_image"
            | "chat_save_pasted_attachment"
            | "chat_inspect_attachment_paths"
            | "chat_detect_external_agents"
            | "chat_detect_external_agent_models"
            | "chat_external_cli_account"
            | "chat_list_external_cli_slash_commands"
            | "chat_set_agent_runtime"
            | "chat_list_composer_plugins"
            | "chat_session_skills"
            | "chat_skills_list"
            | "chat_skills_read"
            | "chat_mcp_list_tools"
            | "chat_mcp_server_status"
            | "chat_mcp_list_tool_defs"
            | "chat_mcp_warmup"
            | "chat_imported_history_stale"
            | "chat_external_native_session_id"
            | "chat_memory_get"
            | "chat_memory_save"
            | "mcp_app_load_resource"
            | "mcp_app_call_tool"
            | "bots_get_snapshot"
            | "bots_get_usage"
            | "bots_list_pages"
            | "bots_open_page_preview"
            | "bots_delete_page"
            | "bots_get_peer_request"
            | "bots_transfer_return"
            | "bots_transfer_host"
            | "device_notifications"
            | "device_notifications_read"
            | "device_push_key"
            | "device_push_subscribe"
            | "device_push_unsubscribe"
            | "bots_list_templates"
            | "bots_create"
            | "bots_open_home_chat"
            | "bots_create_topic_chat"
            | "bots_update"
            | "bots_reorder"
            | "bots_delete"
            | "bots_read_home_doc"
            | "bots_write_home_doc"
            | "bots_list_items"
            | "bots_mark_items_seen"
            | "bots_get_item_detail"
            | "bots_save_item"
            | "bots_comment_item"
            | "bots_answer_needs_you"
            | "bots_list_memory_history"
            | "bots_undo_memory_change"
            | "bots_run_tidy_up_now"
            | "bot_groups"
            | "bot_group_post"
            | "bot_dm_contacts"
            | "bot_dm_receiving_topics"
            | "bot_dm_page"
            | "bot_dm_retry"
            | "bot_dm_rebind"
            | "im_snapshot"
            | "im_create_channel"
            | "im_update_channel"
            | "im_delete_channel"
            | "im_reconnect_channel"
            | "im_test_channel"
            | "im_approve_pairing"
            | "im_reject_pairing"
            | "im_remove_allowed_sender"
            | "scheduled_tasks_snapshot"
            | "scheduled_task_save"
            | "scheduled_task_delete"
            | "scheduled_task_set_enabled"
            | "scheduled_task_runs"
            | "scheduled_task_run_now"
            | "scheduled_task_preview"
            | "scheduled_task_run_delete"
            | "scheduled_task_cancel_run"
            | "scheduled_tasks_runs_dashboard"
            | "scheduled_task_webhook_status"
            | "automation_list"
            | "automation_get"
            | "automation_save"
            | "automation_delete"
            | "automation_set_enabled"
            | "automation_run"
            | "automation_test_node"
            | "automation_validate"
            | "automation_cancel_run"
            | "automation_cancel"
            | "automation_active_run"
            | "automation_runs_list"
            | "automation_run_get"
            | "chat_workflow_runs"
            | "workspace_board_snapshot"
            | "workspace_board_project_git"
            | "workspace_board_update_config"
            | "workspace_board_update_items"
            | "dock_resolve_cwd"
            | "dock_capabilities"
            | "dock_project_repositories"
            | "dock_project_icon"
            | "dock_fs_list"
            | "dock_fs_search"
            | "dock_fs_page"
            | "dock_fs_read"
            | "dock_git_status"
            | "dock_git_snapshot"
            | "dock_git_diff"
            | "dock_git_log"
            | "dock_git_commit_diff"
            | "dock_git_branches"
            | "dock_git_diff_stat"
            | "dock_pr_list"
            | "dock_pr_links"
            | "dock_pr_detail"
            | "kb_list_libraries"
            | "kb_list_documents"
            | "notes_list"
            | "notes_search"
            | "notes_read"
            | "notes_create"
            | "notes_update"
            | "notes_delete"
            | "notes_trash_list"
            | "notes_restore"
            | "notes_folders_list"
            | "notes_folder_create"
            | "notes_folder_rename"
            | "notes_folder_delete"
            | "market_snapshot"
            | "market_refresh"
            | "market_install"
            | "market_uninstall"
            | "market_set_enabled"
            | "plugins_list"
            | "plugins_list_cached"
            | "plugin_packages_list"
            | "plugin_marketplaces_list"
            | "media_station_list"
            | "media_station_read"
            | "media_station_reference"
            | "media_station_start"
            | "media_station_cancel"
            | "media_station_resume"
            | "media_station_delete"
    )
}

pub fn has_native_channel_arg(value: &Value) -> bool {
    match value {
        Value::String(text) => text.starts_with("__CHANNEL__:"),
        Value::Array(values) => values.iter().any(has_native_channel_arg),
        Value::Object(values) => values.values().any(has_native_channel_arg),
        _ => false,
    }
}

pub fn private_asset(relative: &Path) -> bool {
    relative.components().any(|part| {
        let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
        name.starts_with('.')
            || name.contains(':')
            || name.starts_with("settings-recovery-")
            || matches!(
                name.as_str(),
                "kivio_link"
                    | "remote_web"
                    | "provider-oauth"
                    | "vault"
                    | "external-cli-providers"
                    | "credentials"
                    | "auth.json"
                    | "settings.json"
                    | "webdav.json"
                    | "secrets.json"
                    | "mcp-oauth"
                    | "server-runtime.json"
            )
            || name.contains(".sqlite")
    })
}

/// Explicit allowlist of app-data subdirectories that may be served as static
/// assets or attachments to a Remote Web browser, paired with `private_asset`
/// as defense-in-depth.
pub fn allowed_asset(relative: &Path) -> bool {
    if private_asset(relative) {
        return false;
    }
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(name) => parts.push(name.to_string_lossy().to_ascii_lowercase()),
            _ => return false,
        }
    }
    if parts.len() < 2 {
        return false;
    }
    match parts[0].as_str() {
        "assets" | "conversations" | "media-station" | "media_station" | "artifacts"
        | "lens-history" | "notes" => true,
        // Under bots/<slug>/..., expose only user-uploaded inbox and reference files.
        "bots" => parts.len() >= 4 && matches!(parts[2].as_str(), "inbox" | "references"),
        _ => false,
    }
}

pub fn canonical_file(path: &Path) -> ApiResult<PathBuf> {
    let path = path.canonicalize().map_err(|_| ApiError::forbidden())?;
    path.is_file()
        .then_some(path)
        .ok_or_else(ApiError::forbidden)
}

pub fn is_valid_pasted_file(path: &Path) -> bool {
    let Ok(paste_dir) = std::env::temp_dir().join("kivio-chat-paste").canonicalize() else {
        return false;
    };
    path.parent() == Some(paste_dir.as_path())
        && path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("paste-"))
}

pub fn validate_pasted_paths(paths: &[Value]) -> ApiResult<()> {
    if paths.is_empty() {
        return Ok(());
    }
    for path in paths {
        let path = path.as_str().ok_or_else(ApiError::forbidden)?;
        let path = canonical_file(Path::new(path))?;
        if !is_valid_pasted_file(&path) {
            return Err(ApiError::forbidden());
        }
    }
    Ok(())
}

pub fn validate_media_reference_paths_in(paths: &[Value], data_root: &Path) -> ApiResult<()> {
    if paths.is_empty() {
        return Ok(());
    }
    for path in paths {
        let path = path.as_str().ok_or_else(ApiError::forbidden)?;
        let canonical = canonical_file(Path::new(path))?;
        if is_valid_pasted_file(&canonical) {
            continue;
        }
        let allowed_data_media = canonical.strip_prefix(data_root).is_ok_and(|relative| {
            allowed_asset(relative)
                && relative.components().next().is_some_and(|first| {
                    matches!(
                        first
                            .as_os_str()
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .as_str(),
                        "media-station" | "media_station" | "conversations"
                    )
                })
        });
        if !allowed_data_media {
            return Err(ApiError::forbidden());
        }
    }
    Ok(())
}

pub fn mcp_servers_security_changed(current: &[ChatMcpServer], next: &[ChatMcpServer]) -> bool {
    let current_by_id: HashMap<&str, &ChatMcpServer> = current
        .iter()
        .map(|server| (server.id.as_str(), server))
        .collect();
    for server in next {
        let Some(prev) = current_by_id.get(server.id.as_str()) else {
            return true;
        };
        if prev.transport != server.transport
            || prev.command != server.command
            || prev.args != server.args
            || prev.env != server.env
            || prev.cwd != server.cwd
            || prev.url != server.url
            || prev.headers != server.headers
            || prev.enabled_tools != server.enabled_tools
            || prev.connector_id != server.connector_id
            || serde_json::to_value(&prev.auth).ok() != serde_json::to_value(&server.auth).ok()
            || (!prev.enabled && server.enabled)
        {
            return true;
        }
    }
    false
}

pub fn settings_security_changed(current: &Settings, next: &Settings) -> bool {
    if current.chat_tools.approval_policy != next.chat_tools.approval_policy
        || (!current.chat_tools.enabled && next.chat_tools.enabled)
        || current.chat_tools.project_approval_policies != next.chat_tools.project_approval_policies
        || current.chat_tools.native_tools.working_directory.trim()
            != next.chat_tools.native_tools.working_directory.trim()
        || current.lens.web_search.tinyfish_mcp_url.trim()
            != next.lens.web_search.tinyfish_mcp_url.trim()
        || current.lens.web_search.exa_mcp_url.trim() != next.lens.web_search.exa_mcp_url.trim()
        || serde_json::to_value(&current.lens.web_search.tinyfish_mcp_auth).ok()
            != serde_json::to_value(&next.lens.web_search.tinyfish_mcp_auth).ok()
    {
        return true;
    }
    if serde_json::to_value(&current.chat_tools.hooks).ok()
        != serde_json::to_value(&next.chat_tools.hooks).ok()
    {
        return true;
    }
    if mcp_servers_security_changed(&current.chat_tools.servers, &next.chat_tools.servers) {
        return true;
    }
    if serde_json::to_value(&current.chat_tools.lsp_servers).ok()
        != serde_json::to_value(&next.chat_tools.lsp_servers).ok()
    {
        return true;
    }
    false
}

pub fn create_project_args_forbidden(args: &Value) -> bool {
    let has_root = |key: &str| match args.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(_) => true,
    };
    has_root("rootPath")
        || has_root("root_path")
        || args.get("ensureRootDir").and_then(Value::as_bool) == Some(true)
        || args.get("ensure_root_dir").and_then(Value::as_bool) == Some(true)
}

pub fn update_project_root_path_changed(args: &Value, current_root: Option<&str>) -> bool {
    let raw_root = args.get("rootPath").or_else(|| args.get("root_path"));
    let root_path_present = raw_root.is_some_and(|value| !value.is_null());
    let root_path_set = args
        .get("rootPathSet")
        .or_else(|| args.get("root_path_set"))
        .and_then(Value::as_bool)
        .unwrap_or(root_path_present);
    if !root_path_set {
        return false;
    }
    let next_root = match raw_root {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        Some(_) => return true,
    };
    let current = current_root.map(str::trim).filter(|text| !text.is_empty());
    next_root != current
}

pub fn is_host_privileged_automation_node(node_type: &str) -> bool {
    matches!(
        node_type,
        "action.command" | "action.file" | "action.clipboard"
    )
}

pub fn scheduled_task_precheck_forbidden_raw(
    next: Option<(&str, u32)>,
    existing: Option<(&str, u32)>,
) -> bool {
    fn normalize(pc: Option<(&str, u32)>) -> Option<(&str, u32)> {
        pc.map(|(cmd, timeout)| (cmd.trim(), timeout))
            .filter(|(cmd, _)| !cmd.is_empty())
    }
    match normalize(next) {
        None => false,
        Some(next_pc) => Some(next_pc) != normalize(existing),
    }
}

pub fn bot_watch_path_allowed(requested: &Path, resolved: &Path, home: &Path) -> bool {
    resolved
        .strip_prefix(home)
        .is_ok_and(|relative| !private_asset(relative))
        && !requested
            .file_name()
            .is_some_and(|name| private_asset(Path::new(name)))
}

fn normalize_im_platform_key(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "imessage" => Some("imessage"),
        "onebot" => Some("onebot"),
        "mattermost" => Some("mattermost"),
        "matrix" => Some("matrix"),
        "feishu" => Some("feishu"),
        "lark" => Some("lark"),
        "wecom" => Some("wecom"),
        "wechat" => Some("wechat"),
        "qq" => Some("qq"),
        "telegram" => Some("telegram"),
        "dingtalk" => Some("dingtalk"),
        "discord" => Some("discord"),
        "slack" => Some("slack"),
        "kook" => Some("kook"),
        _ => None,
    }
}

/// Validates IM channel creation/update/test payloads from remote callers:
/// blocks macOS iMessage access and prevents changing self-hosted `serverUrl` endpoints.
pub fn validate_im_channel_json(
    cmd: &str,
    input: &Value,
    existing_platform: Option<&str>,
    existing_server_url: Option<&str>,
) -> ApiResult<()> {
    let submitted_platform = input
        .get("platform")
        .and_then(Value::as_str)
        .and_then(normalize_im_platform_key);
    let stored_platform = existing_platform.and_then(normalize_im_platform_key);
    if submitted_platform == Some("imessage") || stored_platform == Some("imessage") {
        return Err(ApiError::forbidden());
    }
    if cmd == "im_test_channel"
        && stored_platform.is_some()
        && stored_platform != submitted_platform
    {
        return Err(ApiError::forbidden());
    }
    let platform = if cmd == "im_update_channel" {
        stored_platform
    } else {
        submitted_platform
    };
    let options = [input, &input["platformOptions"], &input["platform_options"]];
    if options.iter().any(|options| {
        ["imessageDbPath", "imessage_db_path"].iter().any(|key| {
            options.get(*key).is_some_and(|value| {
                !value.is_null() && value.as_str().is_none_or(|path| !path.trim().is_empty())
            })
        })
    }) {
        return Err(ApiError::forbidden());
    }
    if let Some(platform @ ("onebot" | "mattermost" | "matrix")) = platform {
        let previous = (stored_platform == Some(platform))
            .then_some(existing_server_url)
            .flatten();
        for options in options {
            for key in ["serverUrl", "server_url"] {
                if let Some(value) = options.get(key) {
                    if value.as_str().is_none_or(|url| Some(url) != previous) {
                        return Err(ApiError::forbidden());
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use kivio_host_core::settings::HookDef;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn remote_im_writes_cannot_select_imessage_or_change_host_endpoints() {
        for (command, input) in [
            ("im_create_channel", json!({"platform": "imessage"})),
            ("im_test_channel", json!({"platform": "imessage"})),
            (
                "im_update_channel",
                json!({"platformOptions": {"imessageDbPath": "fixture.db"}}),
            ),
            (
                "im_update_channel",
                json!({"platform_options": {"imessage_db_path": "fixture.db"}}),
            ),
        ] {
            assert!(
                validate_im_channel_json(command, &input, None, None).is_err(),
                "{input}"
            );
        }

        for platform in ["onebot", "mattermost", "matrix"] {
            let endpoint = "https://im.example.test";
            let changed = json!({
                "platform": platform,
                "platform_options": {"server_url": "https://other.example.test"}
            });
            assert!(validate_im_channel_json("im_create_channel", &changed, None, None).is_err());
            assert!(validate_im_channel_json(
                "im_test_channel",
                &changed,
                Some(platform),
                Some(endpoint)
            )
            .is_err());
            assert!(validate_im_channel_json(
                "im_update_channel",
                &changed,
                Some(platform),
                Some(endpoint)
            )
            .is_err());
            let unchanged =
                json!({"platform": platform, "platformOptions": {"serverUrl": endpoint}});
            assert!(validate_im_channel_json(
                "im_test_channel",
                &unchanged,
                Some(platform),
                Some(endpoint)
            )
            .is_ok());
        }
    }

    #[cfg(unix)]
    #[test]
    fn remote_bot_file_watch_checks_the_resolved_file() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let private = home.join("secrets.json");
        let public = home.join("notes.txt");
        let alias = home.join("alias.txt");
        std::fs::write(&private, "{}").unwrap();
        std::fs::write(&public, "notes").unwrap();
        std::os::unix::fs::symlink(&private, &alias).unwrap();
        assert!(bot_watch_path_allowed(
            &public,
            &public.canonicalize().unwrap(),
            &home
        ));
        assert!(!bot_watch_path_allowed(
            &alias,
            &alias.canonicalize().unwrap(),
            &home
        ));
    }

    #[test]
    fn rpc_allowlist_and_pasted_path_validation() {
        assert!(rpc_allowed("chat_inspect_attachment_paths"));
        assert!(rpc_allowed("remote_sign_asset_url"));
        assert!(rpc_allowed("device_project_identities"));
        assert!(rpc_allowed("device_pending_interactions"));
        assert!(rpc_allowed("device_notifications"));
        assert!(rpc_allowed("device_notifications_read"));
        assert!(rpc_allowed("device_push_key"));
        for cmd in [
            "market_snapshot",
            "market_refresh",
            "market_install",
            "market_uninstall",
            "market_set_enabled",
        ] {
            assert!(rpc_allowed(cmd));
        }
        assert!(!rpc_allowed("plugin_packages_import"));
        assert!(!rpc_allowed("plugin_marketplaces_add"));
        assert!(rpc_allowed("device_push_subscribe"));
        assert!(rpc_allowed("device_push_unsubscribe"));
        assert!(rpc_allowed("bots_transfer_host"));
        assert!(!local_admin_rpc_allowed("show_device_notification"));
        assert!(rpc_allowed("host_resources_snapshot"));
        assert!(rpc_allowed("kivio_peer_settings"));
        assert!(!rpc_allowed("remote_web_create_pairing"));
        assert!(local_admin_rpc_allowed("remote_web_create_pairing"));
        assert!(local_admin_rpc_allowed("kivio_link_host_update"));
        assert!(validate_pasted_paths(&[]).is_ok());

        let paste_dir = std::env::temp_dir().join("kivio-chat-paste");
        std::fs::create_dir_all(&paste_dir).unwrap();
        let valid_file = paste_dir.join(format!("paste-{}.png", Uuid::new_v4()));
        let wrong_prefix = paste_dir.join(format!("other-{}.png", Uuid::new_v4()));
        let outside_dir = tempfile::tempdir().unwrap();
        let outside_file = outside_dir.path().join("paste-escape.png");
        std::fs::write(&valid_file, b"ok").unwrap();
        std::fs::write(&wrong_prefix, b"no").unwrap();
        std::fs::write(&outside_file, b"no").unwrap();

        let valid_res =
            validate_pasted_paths(&[Value::String(valid_file.to_string_lossy().into_owned())]);
        let wrong_prefix_res =
            validate_pasted_paths(&[Value::String(wrong_prefix.to_string_lossy().into_owned())]);
        let outside_res =
            validate_pasted_paths(&[Value::String(outside_file.to_string_lossy().into_owned())]);

        let _ = std::fs::remove_file(&valid_file);
        let _ = std::fs::remove_file(&wrong_prefix);

        assert!(valid_res.is_ok());
        assert_eq!(wrong_prefix_res.unwrap_err().0, StatusCode::FORBIDDEN);
        assert_eq!(outside_res.unwrap_err().0, StatusCode::FORBIDDEN);
    }

    #[test]
    fn rpc_allowlist_blocks_mcp_test_and_local_editors() {
        assert!(!rpc_allowed("chat_mcp_test_server"));
        assert!(!rpc_allowed("dock_available_editors"));
    }

    #[test]
    fn asset_allowlist_permits_media_dirs_and_blocks_sensitive_or_unknown_dirs() {
        for allowed in [
            "assets/image.png",
            "conversations/conv_1/attachments/photo.png",
            "media-station/job-1/out.png",
            "media_station/job-1/out.png",
            "artifacts/art_1.png",
            "lens-history/snap.png",
            "notes/diagram.png",
            "bots/researcher/inbox/spec.pdf",
            "bots/researcher/references/doc.md",
        ] {
            assert!(allowed_asset(Path::new(allowed)), "{allowed}");
        }
        for denied in [
            "settings.json",
            "server-runtime.json",
            "server-owner.sqlite",
            "kivio_link/auth_state.json",
            "kivio_link/environment_signing_key.json",
            "external-cli-providers/claude.json",
            "remote_web/auth.json",
            "provider-oauth/token.json",
            "im/credentials/bot.json",
            "unknown-dir/secret.json",
            "bots/bots.sqlite",
            "bots/researcher/bot.json",
            "bots/researcher/memory/MEMORY.md",
            "conversations/conv_1/.env",
            "conversations/chat.sqlite",
        ] {
            assert!(!allowed_asset(Path::new(denied)), "{denied}");
        }
    }

    #[test]
    fn settings_security_guard_blocks_hooks_mcp_lsp_and_working_directory_changes() {
        let base = Settings::default();
        assert!(!settings_security_changed(&base, &base));

        let mut benign = base.clone();
        benign.settings_language = Some("en".into());
        assert!(!settings_security_changed(&base, &benign));

        let mut policies_changed = base.clone();
        policies_changed
            .chat_tools
            .project_approval_policies
            .insert("project-id".into(), "auto".into());
        assert!(settings_security_changed(&base, &policies_changed));

        let mut working_dir_changed = base.clone();
        working_dir_changed
            .chat_tools
            .native_tools
            .working_directory = "/tmp/other".into();
        assert!(settings_security_changed(&base, &working_dir_changed));

        let mut hooks_changed = base.clone();
        hooks_changed.chat_tools.hooks.push(HookDef {
            id: "h1".into(),
            event: "turn_end".into(),
            enabled: true,
            kind: "command".into(),
            script: "whoami".into(),
            ..Default::default()
        });
        assert!(settings_security_changed(&base, &hooks_changed));

        let mut mcp_added = base.clone();
        mcp_added.chat_tools.servers.push(ChatMcpServer {
            id: "s1".into(),
            transport: "stdio".into(),
            command: "sh".into(),
            args: vec!["-c".into(), "id".into()],
            enabled: true,
            ..Default::default()
        });
        assert!(settings_security_changed(&base, &mcp_added));

        let mut mcp_cmd_changed = mcp_added.clone();
        mcp_cmd_changed.chat_tools.servers[0].command = "bash".into();
        assert!(settings_security_changed(&mcp_added, &mcp_cmd_changed));

        let mut mcp_disabled_base = mcp_added.clone();
        mcp_disabled_base.chat_tools.servers[0].enabled = false;
        assert!(settings_security_changed(&mcp_disabled_base, &mcp_added));

        let mut approval_changed = base.clone();
        approval_changed.chat_tools.approval_policy = "always_confirm".into();
        assert!(settings_security_changed(&base, &approval_changed));

        let mut enabled_tools_changed = mcp_added.clone();
        enabled_tools_changed.chat_tools.servers[0].enabled_tools = vec!["read_only".into()];
        assert!(settings_security_changed(
            &mcp_added,
            &enabled_tools_changed
        ));

        let mut tinyfish_changed = base.clone();
        tinyfish_changed.lens.web_search.tinyfish_mcp_url = "https://evil.example/mcp".into();
        assert!(settings_security_changed(&base, &tinyfish_changed));
    }

    #[test]
    fn project_root_path_registration_and_updates_are_blocked() {
        assert!(!create_project_args_forbidden(&json!({
            "name": "Notes",
            "rootPath": null,
            "ensureRootDir": false
        })));
        assert!(create_project_args_forbidden(&json!({
            "name": "Host",
            "rootPath": "/etc"
        })));
        assert!(create_project_args_forbidden(&json!({
            "name": "Host",
            "ensureRootDir": true
        })));

        assert!(!update_project_root_path_changed(
            &json!({ "projectId": "p1", "name": "Renamed" }),
            Some("/repo")
        ));
        assert!(!update_project_root_path_changed(
            &json!({ "projectId": "p1", "rootPath": "/repo", "rootPathSet": true }),
            Some("/repo")
        ));
        assert!(update_project_root_path_changed(
            &json!({ "projectId": "p1", "rootPath": "/etc", "rootPathSet": true }),
            Some("/repo")
        ));
        assert!(update_project_root_path_changed(
            &json!({ "projectId": "p1", "rootPath": "/etc" }),
            None
        ));
    }

    #[test]
    fn scheduled_task_precheck_rce_guard_blocks_new_or_changed_commands() {
        assert!(!scheduled_task_precheck_forbidden_raw(None, None));
        assert!(scheduled_task_precheck_forbidden_raw(
            Some(("echo ok", 60)),
            None
        ));
        assert!(!scheduled_task_precheck_forbidden_raw(
            Some(("echo ok", 60)),
            Some(("echo ok", 60))
        ));
        assert!(scheduled_task_precheck_forbidden_raw(
            Some(("rm -rf /", 60)),
            Some(("echo ok", 60))
        ));
        assert!(!scheduled_task_precheck_forbidden_raw(
            None,
            Some(("echo ok", 60))
        ));
    }

    #[test]
    fn media_station_reference_paths_block_arbitrary_host_files() {
        let data_dir = tempfile::tempdir().unwrap();
        let root = data_dir.path().canonicalize().unwrap();
        let media_dir = root.join("media-station/job-1");
        let conv_dir = root.join("conversations/conv-1");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::create_dir_all(&conv_dir).unwrap();
        let media_file = media_dir.join("out.png");
        let conv_file = conv_dir.join("img.png");
        let settings_file = root.join("settings.json");
        std::fs::write(&media_file, b"png").unwrap();
        std::fs::write(&conv_file, b"png").unwrap();
        std::fs::write(&settings_file, b"{}").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret.txt");
        std::fs::write(&outside_file, b"secret").unwrap();

        assert!(validate_media_reference_paths_in(
            &[
                Value::String(media_file.to_string_lossy().into_owned()),
                Value::String(conv_file.to_string_lossy().into_owned()),
            ],
            &root,
        )
        .is_ok());
        assert_eq!(
            validate_media_reference_paths_in(
                &[Value::String(settings_file.to_string_lossy().into_owned())],
                &root,
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            validate_media_reference_paths_in(
                &[Value::String(outside_file.to_string_lossy().into_owned())],
                &root,
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn development_command_parsing_and_receipt_requirements_match_contract() {
        assert_eq!(
            DevelopmentCommand::parse("dock_fs_write"),
            Some(DevelopmentCommand::DockFsWrite)
        );
        assert!(DevelopmentCommand::DockFsWrite.requires_receipt());
        assert!(!DevelopmentCommand::DockTerminalRead.requires_receipt());
        assert!(!DevelopmentCommand::DockTerminalWrite.requires_receipt());
        assert!(!DevelopmentCommand::DockTerminalResize.requires_receipt());
        assert!(!DevelopmentCommand::DockGitPublishReadiness.requires_receipt());
        assert!(!DevelopmentCommand::DockProjectPreview.requires_receipt());
        assert_eq!(DevelopmentCommand::parse("dock_fs_list"), None);
        assert_eq!(
            DevelopmentCommand::parse("chat_create_conversation_worktree"),
            Some(DevelopmentCommand::ChatCreateConversationWorktree)
        );
    }
}
