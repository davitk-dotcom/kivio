//! Thin host bridge and re-exports for `kivio-tools::native_tools`.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use crate::host::{AppHandle, Emitter, Manager};
use crate::settings::{ChatNativeToolsConfig, ModelProvider, Settings};
use crate::state::AppState;

pub(crate) use kivio_tools::native_tools::background_registry;
#[cfg(target_os = "windows")]
pub use kivio_tools::native_tools::find_git_bash;
pub(crate) use kivio_tools::native_tools::lsp;
pub use kivio_tools::native_tools::{
    apply_plugin_bin_path, bash_foreground_timeout_ms, build_delivery_artifact_for_path,
    build_shell_command, cleanup_stale_sandbox_exports, conversation_workspace_directory,
    default_working_directory, edit_file, export_sandbox_artifacts, format_export_error,
    format_exported_paths, glob_files, html_to_text, kill_process_group, legacy_outputs_dir,
    list_dir, merge_directory_without_overwrite, ordinary_workspace_directory,
    path_under_directory, preflight_directory_merge, read_file, read_file_summary,
    read_text_content, remove_sandbox_exports_for_conversation, resolve_read_path,
    resolve_sandbox_export_file_path, resolve_tool_existing_dir, resolve_tool_read_path,
    resolve_tool_write_path, run_command_shell_hint, search_files, user_home_dir, web_fetch,
    workspace_display_path, write_file, BackgroundCommand, BackgroundCommandStatus,
    CapturedCommand, FileMutationResult, NativeToolWorkspace, ProjectWorkspaceContext,
    ReadFileResult, SandboxExportContext, ShellToolOutcome, WriteArgs, WriteFile,
    BG_CMD_LOG_PREFIX, DEFAULT_BASH_OUTPUT_WAIT_MS, MAX_READ_FILE_BYTES, TOOL_OUTPUT_MAX_BYTES,
    TOOL_OUTPUT_MAX_LINES,
};

struct VaultSecretRedactor(crate::bots::vault::VaultRedactions);

impl kivio_tools::SecretRedactor for VaultSecretRedactor {
    fn max_len(&self) -> usize {
        self.0.max_len()
    }

    fn has_partial_prefix(&self, bytes: &[u8]) -> bool {
        self.0.has_partial_prefix(bytes)
    }

    fn match_at<'a>(&'a self, bytes: &'a [u8]) -> Option<(usize, &'a [u8])> {
        self.0.match_at(bytes)
    }

    fn redact(&self, text: &str) -> String {
        self.0.redact(text)
    }
}

struct KivioToolsHost;

impl kivio_tools::ToolsHost for KivioToolsHost {
    fn app_data_dir(&self) -> Option<PathBuf> {
        crate::app_data::app_data_dir()
    }

    fn user_home_name(&self) -> &'static str {
        crate::app_data::user_home_name()
    }

    fn app_version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    fn probe_log_stack(&self, label: &str) {
        #[cfg(all(debug_assertions, target_os = "windows"))]
        crate::chat::probe::log_stack(label);
        #[cfg(not(all(debug_assertions, target_os = "windows")))]
        let _ = label;
    }

    fn build_shell_redactor(
        &self,
        environment: &[(String, String)],
        playwright_token: Option<&str>,
    ) -> Result<Arc<dyn kivio_tools::SecretRedactor>, String> {
        let mut redactions = crate::bots::vault::VaultRedactions::new(
            environment
                .iter()
                .map(|(name, value)| (name.clone(), value.as_str())),
        );
        redactions.extend(crate::bots::vault::all_redactions(None)?);
        if let Some(token) = playwright_token {
            redactions = redactions.with_playwright_token(token);
        }
        Ok(Arc::new(VaultSecretRedactor(redactions)))
    }

    fn is_reserved_mcp_server_name(&self, name: &str) -> bool {
        crate::app_mcp::is_reserved_server_name(name)
    }

    fn is_tool_on_demand(&self, tool: &kivio_tools::mcp::ChatToolDefinition) -> bool {
        crate::chat::tool_on_demand::is_on_demand(tool)
    }

    fn tool_requires_approval(
        &self,
        settings: &Settings,
        tool: &kivio_tools::mcp::ChatToolDefinition,
    ) -> bool {
        crate::chat::tool_runtime::tool_requires_approval(settings, tool)
    }

    fn native_tool_meta(&self, name: &str) -> Option<kivio_tools::NativeToolMeta> {
        crate::mcp::native_registry::find_entry(name).map(|entry| kivio_tools::NativeToolMeta {
            parallel_safe: entry.parallel_safe,
            timeout: entry.timeout,
            arguments: entry.arguments,
            read_only: entry.read_only,
            read_only_actions: entry.read_only_actions,
        })
    }

    fn list_native_builtin_tool_defs(
        &self,
        native: &ChatNativeToolsConfig,
        web_search_configured: bool,
        memory_enabled: bool,
    ) -> Vec<kivio_tools::mcp::ChatToolDefinition> {
        crate::mcp::native_registry::NATIVE_TOOLS
            .iter()
            .filter(|entry| (entry.enabled)(native, web_search_configured, memory_enabled))
            .map(|entry| (entry.def)())
            .collect()
    }

    fn image_generation_output_limit(&self, provider: &ModelProvider, model: &str) -> u64 {
        crate::chat::image_generation::output_image_limit(provider, model)
    }

    fn image_generation_timeout_ms(&self) -> u64 {
        crate::chat::image_generation::IMAGE_GENERATION_TIMEOUT_MS
    }

    fn automation_upsert_schema_hint(&self) -> String {
        crate::automation::upsert_schema_hint()
    }

    fn html_tool_definitions(&self) -> Vec<kivio_tools::mcp::ChatToolDefinition> {
        crate::html_render::tool_definitions()
            .into_iter()
            .filter_map(|mut definition| {
                let name = definition["name"].as_str()?.to_owned();
                Some(kivio_tools::mcp::ChatToolDefinition {
                    id: format!("native__{name}"),
                    name,
                    description: definition["description"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    source: "native".to_owned(),
                    server_id: None,
                    server_name: Some("Kivio".to_owned()),
                    input_schema: definition["inputSchema"].take(),
                    sensitive: false,
                    annotations: None,
                    output_schema: None,
                })
            })
            .collect()
    }

    fn build_mcp_app_csp(&self, csp: Option<&Value>) -> String {
        crate::html_preview::build_mcp_app_csp(csp)
    }

    fn is_desktop_runtime(&self) -> bool {
        DESKTOP_RUNTIME.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn spawn_task(&self, fut: kivio_tools::host::BoxFuture<'static, ()>) {
        crate::host::async_runtime::spawn(fut);
    }
}

static DESKTOP_RUNTIME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Marks this process as running the desktop GUI shell (as opposed to headless `kivio up`).
pub(crate) fn mark_desktop_runtime() {
    DESKTOP_RUNTIME.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Registers the `src-tauri` [`kivio_tools::ToolsHost`] implementation once per process.
pub(crate) fn ensure_host_installed() {
    kivio_tools::install_host(Arc::new(KivioToolsHost));
}

impl kivio_tools::ShellToolRuntime for AppState {
    fn playwright_extension_token(&self) -> String {
        self.settings_read()
            .chat_tools
            .playwright_extension_token
            .clone()
    }

    fn background_commands(&self) -> Arc<background_registry::BackgroundCommandRegistry> {
        self.background_commands_handle()
    }
}

/// Shared [`kivio_tools::SettingsMcpHost`] bridge backed by `AppHandle` + `AppState`.
pub(crate) struct AppSettingsMcpHost {
    app: AppHandle,
}

impl AppSettingsMcpHost {
    pub(crate) fn new(app: AppHandle) -> Self {
        ensure_host_installed();
        Self { app }
    }
}

impl kivio_tools::SettingsMcpHost for AppSettingsMcpHost {
    fn settings_snapshot(&self) -> Settings {
        self.app.state::<AppState>().settings_read().clone()
    }

    fn update_settings(
        &self,
        change: Box<dyn FnOnce(&mut Settings) -> Result<(), String> + Send>,
    ) -> Result<Settings, String> {
        let state = self.app.state::<AppState>();
        crate::state::update_settings(&self.app, &state, change)
            .map(|snapshot| snapshot.settings)
            .map_err(|err| err.to_string())
    }

    fn mcp_disconnect_server<'a>(
        &'a self,
        server_id: &'a str,
    ) -> kivio_tools::host::BoxFuture<'a, ()> {
        Box::pin(async move {
            self.app
                .state::<AppState>()
                .mcp_disconnect_server(server_id)
                .await;
        })
    }

    fn spawn_mcp_disconnect(&self, server_id: String) {
        let app = self.app.clone();
        crate::host::async_runtime::spawn(async move {
            app.state::<AppState>()
                .mcp_disconnect_server(&server_id)
                .await;
        });
    }

    fn spawn_mcp_warmup(&self, server_id: String) {
        let app = self.app.clone();
        crate::host::async_runtime::spawn(async move {
            let state = app.state::<AppState>();
            let server = {
                let settings = state.settings_read();
                settings
                    .chat_tools
                    .servers
                    .iter()
                    .find(|s| s.id == server_id && s.enabled)
                    .cloned()
            };
            let Some(server) = server else {
                return;
            };
            if let Err(err) = state.mcp_list_tools(Some(&app), &server).await {
                eprintln!("[plugins] MCP warmup for {} failed: {err}", server.id);
            }
        });
    }

    fn invalidate_chat_resources(&self) {
        self.app.state::<AppState>().chat_resources().invalidate();
    }

    fn list_mcp_tool_defs<'a>(
        &'a self,
        server_id: &'a str,
    ) -> kivio_tools::host::BoxFuture<
        'a,
        Result<Vec<kivio_tools::mcp::registry::ConnectorToolInfo>, String>,
    > {
        let app = self.app.clone();
        let server_id = server_id.to_string();
        Box::pin(async move {
            let state = app.state::<AppState>();
            crate::mcp::registry::chat_mcp_list_tool_defs(app.clone(), state, server_id).await
        })
    }

    fn emit_event(&self, event: &str, payload: Value) {
        let _ = self.app.emit(event, payload);
    }

    fn resources_dir(&self) -> Option<PathBuf> {
        self.app.path().resource_dir().ok()
    }

    fn bundled_skills_dir(&self) -> Option<PathBuf> {
        self.app
            .path()
            .resource_dir()
            .ok()
            .map(|dir| dir.join("skills"))
            .filter(|dir| dir.is_dir())
    }

    fn open_external_url(&self, url: &str) -> Result<(), String> {
        #[cfg(feature = "desktop")]
        {
            use tauri_plugin_shell::ShellExt;
            #[allow(deprecated)]
            self.app
                .desktop()
                .map_err(|err| err.to_string())?
                .shell()
                .open(url, None)
                .map_err(|err| err.to_string())
        }
        #[cfg(not(feature = "desktop"))]
        {
            let _ = url;
            Err("Desktop shell browser opener is unavailable".to_string())
        }
    }
}

pub async fn run_captured_command(
    command: &str,
    cwd: PathBuf,
    timeout_ms: u64,
    state: Option<&AppState>,
) -> Result<CapturedCommand, String> {
    ensure_host_installed();
    kivio_tools::native_tools::run_captured_command(
        command,
        cwd,
        timeout_ms,
        state.map(|s| s as &dyn kivio_tools::ShellToolRuntime),
    )
    .await
}

pub async fn run_command(
    workspace: &NativeToolWorkspace,
    arguments: &Value,
    state: Option<&AppState>,
    conversation_id: Option<&str>,
) -> Result<String, String> {
    ensure_host_installed();
    kivio_tools::native_tools::run_command(
        workspace,
        arguments,
        state.map(|s| s as &dyn kivio_tools::ShellToolRuntime),
        conversation_id,
    )
    .await
}

pub(crate) async fn run_command_with_outcome(
    workspace: &NativeToolWorkspace,
    arguments: &Value,
    state: Option<&AppState>,
    conversation_id: Option<&str>,
    environment: &[(String, String)],
) -> Result<(String, ShellToolOutcome), String> {
    ensure_host_installed();
    kivio_tools::native_tools::run_command_with_outcome(
        workspace,
        arguments,
        state.map(|s| s as &dyn kivio_tools::ShellToolRuntime),
        conversation_id,
        environment,
    )
    .await
}

pub async fn bash_output(
    state: &AppState,
    arguments: &Value,
    conversation_id: Option<&str>,
) -> Result<String, String> {
    ensure_host_installed();
    kivio_tools::native_tools::bash_output(state, arguments, conversation_id).await
}

pub(crate) async fn bash_output_with_outcome(
    state: &AppState,
    arguments: &Value,
    conversation_id: Option<&str>,
) -> Result<(String, ShellToolOutcome), String> {
    ensure_host_installed();
    kivio_tools::native_tools::bash_output_with_outcome(state, arguments, conversation_id).await
}

pub fn list_background(
    state: &AppState,
    arguments: &Value,
    conversation_id: Option<&str>,
) -> Result<String, String> {
    kivio_tools::native_tools::list_background(state, arguments, conversation_id)
}

pub fn kill_background(
    state: &AppState,
    arguments: &Value,
    conversation_id: Option<&str>,
) -> Result<String, String> {
    kivio_tools::native_tools::kill_background(state, arguments, conversation_id)
}
