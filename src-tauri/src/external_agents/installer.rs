//! Thin host command adapter over `kivio_external_agents::installer`.

pub use kivio_external_agents::installer::*;

use crate::host::{AppHandle, Emitter, State};
use crate::state::AppState;

pub async fn chat_external_cli_install_info(
    state: State<'_, AppState>,
    agent_id: String,
) -> Result<InstallInfo, String> {
    super::ensure_host_installed();
    kivio_external_agents::installer::install_info(&state.http(), agent_id).await
}

pub async fn chat_external_cli_install(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: String,
    plan_id: String,
) -> Result<InstallOutcome, String> {
    super::ensure_host_installed();
    kivio_external_agents::installer::install_with_events(
        &state.http(),
        state.external_live_sessions(),
        agent_id,
        plan_id,
        &|event| {
            let _ = app.emit("external-cli-install", event);
        },
    )
    .await
}
