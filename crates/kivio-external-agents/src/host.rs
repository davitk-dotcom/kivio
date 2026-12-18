//! Narrow host callback interface severing cyclic dependencies between external CLI adapters
//! and the `src-tauri` application shell (`app_data`, `path_env`, `native_tools`, `chat`, `skills`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use kivio_host_core::model_database::model_database_entry;
use kivio_host_core::storage::atomic_write_file;
use serde_json::Value;

const FALLBACK_CONTEXT_WINDOW_TOKENS: usize = 200_000;

/// Narrow host capability contract implemented by the embedding Kivio host (`src-tauri`).
///
/// Every method has a pure, Tauri-free default implementation so `kivio-external-agents`
/// compiles and passes all unit/replay tests standalone without a GUI or `AppState`.
pub trait ExternalAgentHost: Send + Sync + 'static {
    /// Returns Kivio's per-app data directory (matching `app_data::app_data_dir()`).
    fn app_data_dir(&self) -> Option<PathBuf> {
        default_app_data_dir()
    }

    /// Re-reads the live OS `PATH` (registry/common install directories) without mutating process env.
    fn refreshed_path(&self) -> String {
        std::env::var("PATH").unwrap_or_default()
    }

    /// Merges enabled host plugin `bin/` directories into `cmd`'s `PATH` before spawning a terminal.
    fn apply_plugin_bin_path(&self, _cmd: &mut tokio::process::Command) {}

    /// Builds the platform shell command (`bash -c` / PowerShell / `sh -c`) for ACP terminal execution.
    fn build_shell_command(&self, command: &str) -> tokio::process::Command {
        default_build_shell_command(command)
    }

    /// Looks up `(context_window_tokens, is_estimated)` for a model ID from the host model database.
    fn context_window_for_model(&self, model: &str) -> (usize, bool) {
        default_context_window_for_model(model)
    }

    /// Validates that a skill `SKILL.md` source path is a regular file outside symlink escapes.
    fn ensure_skill_source(&self, path: &Path) -> Result<(), String> {
        default_ensure_skill_source(path)
    }

    /// Atomically replaces `target` with `bytes`. Defaults to `kivio_host_core::storage::atomic_write_file`.
    fn atomic_write_bytes(&self, target: &Path, bytes: &[u8], label: &str) -> Result<(), String> {
        atomic_write_file(target, bytes, label)
    }

    /// Opens a local file or folder in the user's OS default handler (desktop shell integration).
    fn open_local_path(&self, _path: &Path) -> Result<(), String> {
        Err("当前运行环境不支持直接打开本地路径".to_string())
    }
}

struct DefaultExternalAgentHost;

impl ExternalAgentHost for DefaultExternalAgentHost {}

static HOST: OnceLock<Arc<dyn ExternalAgentHost>> = OnceLock::new();
static FALLBACK_HOST: DefaultExternalAgentHost = DefaultExternalAgentHost;

/// Registers the process-wide [`ExternalAgentHost`] implementation.
///
/// Safe to call multiple times (only the first registration takes effect).
pub fn install_host(host: Arc<dyn ExternalAgentHost>) {
    let _ = HOST.set(host);
}

/// Returns the active [`ExternalAgentHost`], falling back to the standalone default in tests.
pub fn host() -> &'static dyn ExternalAgentHost {
    HOST.get()
        .map(|installed| installed.as_ref())
        .unwrap_or(&FALLBACK_HOST)
}

pub fn default_app_data_dir() -> Option<PathBuf> {
    if let Some(raw) = std::env::var_os("KIVIO_DATA_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(raw));
    }
    let identifier = if kivio_host_core::settings::is_dev_channel() {
        "com.zmair.kivio.dev"
    } else {
        "com.zmair.kivio"
    };
    directories::BaseDirs::new().map(|base| base.data_dir().join(identifier))
}

pub fn default_build_shell_command(command: &str) -> tokio::process::Command {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = tokio::process::Command::new("powershell");
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            command,
        ]);
        cmd
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

pub fn default_context_window_for_model(model: &str) -> (usize, bool) {
    if let Some(tokens) = model_database_entry(model)
        .and_then(|entry| entry.get("contextWindow").and_then(Value::as_u64))
        .and_then(|tokens| usize::try_from(tokens).ok())
        .filter(|tokens| *tokens > 0)
    {
        return (tokens, false);
    }

    let lower = model.to_ascii_lowercase();
    let known = [
        ("1m", 1_000_000usize),
        ("256k", 262_144usize),
        ("200k", 200_000usize),
        ("128k", 128_000usize),
        ("100k", 100_000usize),
        ("64k", 64_000usize),
        ("32k", 32_000usize),
        ("16k", 16_000usize),
        ("8k", 8_000usize),
    ];
    for (needle, tokens) in known {
        if lower.contains(needle) {
            return (tokens, false);
        }
    }
    if lower.contains("claude") {
        return (200_000, false);
    }
    if lower.contains("gpt-4o")
        || lower.contains("gpt-4.1")
        || lower.contains("gpt-5")
        || lower.contains("deepseek")
        || lower.contains("qwen")
        || lower.contains("gemini")
    {
        return (128_000, true);
    }
    (FALLBACK_CONTEXT_WINDOW_TOKENS, true)
}

pub fn default_ensure_skill_source(path: &Path) -> Result<(), String> {
    if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(format!(
            "Skill {} is no longer a regular file",
            path.display()
        ));
    }
    let Some(parent) = path
        .parent()
        .filter(|dir| dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
    else {
        return Err("Skill directory must not be a symbolic link".into());
    };
    if let Some(bot_skills) = parent.ancestors().find(|directory| {
        directory.file_name().is_some_and(|name| name == "skills")
            && directory
                .parent()
                .is_some_and(|home| home.join("bot.json").is_file())
    }) {
        if parent
            .ancestors()
            .take_while(|part| *part != bot_skills)
            .chain(std::iter::once(bot_skills))
            .any(|part| !part.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
        {
            return Err("Bot skill must stay in its original directory".into());
        }
    }
    Ok(())
}
