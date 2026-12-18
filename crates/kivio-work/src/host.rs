//! Narrow process-wide host capability contract decoupling `kivio-work` from `src-tauri`
//! (`app_data`, `native_tools`, `skills`, `html_render`, desktop notifications/hotkeys).

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Maximum rendered HTML page size in bytes (matching `html_render::MAX_PAGE_BYTES`).
pub const DEFAULT_MAX_PAGE_BYTES: usize = 25 * 1024 * 1024;

/// Parsed frontmatter metadata for a Bot exclusive skill (`SKILL.md`).
#[derive(Debug, Clone)]
pub struct ParsedSkillMeta {
    pub name: String,
    pub description: String,
}

/// Narrow process-wide host contract implemented by `src-tauri`.
///
/// Every method has a pure, Tauri-free default implementation so `kivio-work`
/// compiles and passes all unit tests standalone.
pub trait WorkHost: Send + Sync + 'static {
    /// Returns Kivio's per-app data directory (matching `app_data::app_data_dir()`).
    fn app_data_dir(&self) -> Option<PathBuf> {
        default_app_data_dir()
    }

    /// Returns the user's home directory (matching `native_tools::user_home_dir()`).
    fn user_home_dir(&self) -> Result<PathBuf, String> {
        default_user_home_dir()
    }

    /// Resolves the default working directory from a configured root string.
    fn default_working_directory(&self, configured_root: &str) -> Result<PathBuf, String> {
        default_working_directory(self.app_data_dir().as_deref(), configured_root)
    }

    /// Resolves the ordinary workspace directory for a conversation.
    fn ordinary_workspace_directory(
        &self,
        configured_root: &str,
        conversation_id: &str,
    ) -> Result<PathBuf, String> {
        let _ = conversation_id;
        self.default_working_directory(configured_root)
    }

    /// Parses `SKILL.md` frontmatter metadata (`name`, `description`) for Bot exclusive skills.
    fn parse_skill_meta(&self, raw: &str, _path: &str) -> Option<ParsedSkillMeta> {
        default_parse_skill_meta(raw)
    }

    /// Maximum bytes accepted for a Bot rendered HTML page.
    fn max_page_bytes(&self) -> usize {
        DEFAULT_MAX_PAGE_BYTES
    }

    /// Validates an automated/scheduled/bot prompt (rejecting empty text, slash commands,
    /// or plan approval strings).
    fn validate_automation_prompt(&self, content: &str) -> Result<(), String> {
        default_validate_automation_prompt(content)
    }

    /// Validates an orchestration queue submission text (non-empty and <= 16 KiB).
    fn validate_queue_submission(&self, text: &str) -> Result<(), String> {
        default_validate_queue_submission(text)
    }

    /// Validates a peer bot orchestration queue submission text (96 KiB for remote messages,
    /// 16 KiB for local messages).
    fn validate_peer_queue_submission(&self, text: &str, message_id: &str) -> Result<(), String> {
        default_validate_peer_queue_submission(text, message_id)
    }
}

struct DefaultWorkHost;
impl WorkHost for DefaultWorkHost {}

static HOST: OnceLock<Arc<dyn WorkHost>> = OnceLock::new();
static FALLBACK_HOST: DefaultWorkHost = DefaultWorkHost;

/// Registers the process-wide [`WorkHost`] implementation.
///
/// Safe to call multiple times (only the first registration takes effect).
pub fn install_host(host: Arc<dyn WorkHost>) {
    let _ = HOST.set(host);
}

/// Returns the active [`WorkHost`], falling back to the standalone default in tests.
pub fn host() -> &'static dyn WorkHost {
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

pub fn default_user_home_dir() -> Result<PathBuf, String> {
    directories::UserDirs::new()
        .map(|d| d.home_dir().to_path_buf())
        .ok_or_else(|| "无法确定用户主目录".to_string())
}

pub fn default_working_directory(
    app_data_dir: Option<&Path>,
    configured_root: &str,
) -> Result<PathBuf, String> {
    let trimmed = configured_root.trim();
    if !trimmed.is_empty() {
        return Ok(PathBuf::from(trimmed));
    }
    Ok(app_data_dir
        .map(Path::to_path_buf)
        .or_else(default_app_data_dir)
        .ok_or_else(|| "app_data_dir unavailable".to_string())?
        .join("chat-workspaces"))
}

/// Lightweight standalone YAML-frontmatter parser for `SKILL.md` (`name:` / `description:`).
pub fn default_parse_skill_meta(raw: &str) -> Option<ParsedSkillMeta> {
    let normalized = raw.replace("\r\n", "\n");
    let rest = normalized.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    let fm = &rest[..end];
    let mut name = String::new();
    let mut description = String::new();
    for line in fm.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("name:") {
            name = unquote_yaml_scalar(val);
        } else if let Some(val) = trimmed.strip_prefix("description:") {
            description = unquote_yaml_scalar(val);
        }
    }
    if name.is_empty() && description.is_empty() {
        return None;
    }
    Some(ParsedSkillMeta { name, description })
}

fn unquote_yaml_scalar(val: &str) -> String {
    let s = val.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

pub fn default_validate_automation_prompt(content: &str) -> Result<(), String> {
    if content.trim().is_empty() {
        return Err("Message text is required".into());
    }
    let is_plan_approval = matches!(
        content.trim(),
        "开始执行" | "按计划执行" | "执行计划" | "按这条计划开始执行。"
    );
    if content.trim_start().starts_with('/')
        || !kivio_external_agents::slash_ranges::command_ranges(content).is_empty()
        || is_plan_approval
    {
        return Err("Automated messages cannot execute slash commands or approve plans".into());
    }
    Ok(())
}

pub const MAX_QUEUE_SUBMISSION_BYTES: usize = 16 * 1024;

pub fn default_validate_queue_submission(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("Message text is required".into());
    }
    if text.len() > MAX_QUEUE_SUBMISSION_BYTES {
        return Err(format!(
            "Message text exceeds maximum size of {MAX_QUEUE_SUBMISSION_BYTES} bytes"
        ));
    }
    Ok(())
}

pub const MAX_REMOTE_PEER_SUBMISSION_BYTES: usize = 96 * 1024;

pub fn default_validate_peer_queue_submission(text: &str, message_id: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("Message text is required".into());
    }
    let limit = if crate::bots::remote::is_remote_message(message_id) {
        MAX_REMOTE_PEER_SUBMISSION_BYTES
    } else {
        MAX_QUEUE_SUBMISSION_BYTES
    };
    if text.len() > limit {
        return Err(format!(
            "Message text exceeds maximum size of {limit} bytes"
        ));
    }
    Ok(())
}
