//! Thin host-callback bridge connecting `kivio-external-agents` to `src-tauri`'s
//! app data directory, PATH enrichment, native shell tools, model metadata, skill checks,
//! atomic storage hooks, and first-party `Kivio-server` MCP credentials.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kivio_external_agents::{ExternalAgentHost, McpCredentialHandle};

struct KivioExternalAgentHost;

impl ExternalAgentHost for KivioExternalAgentHost {
    fn app_data_dir(&self) -> Option<PathBuf> {
        crate::app_data::app_data_dir()
    }

    fn refreshed_path(&self) -> String {
        crate::path_env::refreshed_path()
    }

    fn apply_plugin_bin_path(&self, cmd: &mut tokio::process::Command) {
        crate::native_tools::apply_plugin_bin_path(cmd);
    }

    fn build_shell_command(&self, command: &str) -> tokio::process::Command {
        crate::native_tools::build_shell_command(command)
    }

    fn context_window_for_model(&self, model: &str) -> (usize, bool) {
        crate::chat::model_metadata::context_window_for_model(None, model)
    }

    fn ensure_skill_source(&self, path: &Path) -> Result<(), String> {
        crate::skills::ensure_skill_source(path)
    }

    fn atomic_write_bytes(&self, target: &Path, bytes: &[u8], label: &str) -> Result<(), String> {
        crate::chat::storage::atomic_write_bytes(target, bytes, label)
    }
}

/// Registers Kivio's host implementation once per process. Idempotent and lock-free after init.
pub(crate) fn ensure_host_installed() {
    kivio_external_agents::install_host(Arc::new(KivioExternalAgentHost));
}

/// Wraps a host `app_mcp::McpCredential` into a type-erased [`McpCredentialHandle`] so
/// `kivio-external-agents` drivers can inject and revoke credentials on drop without depending
/// on `crate::app_mcp`.
pub(crate) fn wrap_mcp_credential(
    credential: crate::app_mcp::McpCredential,
) -> McpCredentialHandle {
    let url = credential.url.clone();
    let authorization = credential.authorization.clone();
    let tool_names = credential.tool_names();
    let listed_tool_names: Vec<String> = credential
        .listed_tool_names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    McpCredentialHandle::new(
        url,
        authorization,
        tool_names,
        listed_tool_names,
        credential,
    )
}
