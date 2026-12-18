//! Single execution port (`RemoteBackend`) and shared RPC response / argument helpers.
//!
//! Business command dispatch (~295+ host commands and development sub-dispatch) stays in
//! `src-tauri`'s thin assembly layer behind `RemoteBackend::rpc`.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use axum::http::StatusCode;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use crate::kivio_link::auth::AuthenticatedEnvironmentSession;
use crate::kivio_link::shell::{
    build_trimmed_shell_snapshot, ShellAggregateChange, ShellAggregateKind, ShellConversationRow,
    ShellResolvedChangeRow, ShellSnapshot,
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Wire representation shared by HTTP, WebSocket and the receipt journal.
pub enum RpcBody {
    Json(String),
    Raw(Vec<u8>),
}

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub Value);

impl ApiError {
    pub fn internal() -> Self {
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Remote Web operation failed".into(),
        )
    }

    pub fn forbidden() -> Self {
        Self(
            StatusCode::FORBIDDEN,
            "This operation is unavailable in Remote Web".into(),
        )
    }
}

pub type ApiResult<T> = Result<T, ApiError>;
pub type EventHandler = Box<dyn Fn(Value) + Send + Sync>;
pub type Unlisten = Box<dyn FnOnce() + Send>;

pub struct FrontendAsset {
    pub bytes: Vec<u8>,
    pub mime_type: String,
}

#[derive(Clone, Debug)]
pub struct DevViteConfig {
    pub project_root: PathBuf,
    pub vite_addr: String,
}

/// Host storage hydration request when replaying an admitted RPC receipt after disconnect.
pub enum ReceiptReconcileKind<'a> {
    MarketSnapshot,
    ScheduledTaskRun {
        run_id: &'a str,
        task_id: &'a str,
    },
    Conversation {
        conversation_id: &'a str,
        user_message_id: Option<&'a str>,
        has_sequence: bool,
    },
}

/// Single execution port bridging `kivio-remote`'s HTTP/WS gateway to the host runtime.
pub trait RemoteBackend: Send + Sync + 'static {
    fn rpc<'a>(
        &'a self,
        cmd: String,
        args: Value,
        session: &'a AuthenticatedEnvironmentSession,
        reserved_creation_id: Option<String>,
    ) -> BoxFuture<'a, ApiResult<RpcBody>>;

    fn listen(&self, event: &str, handler: EventHandler) -> Unlisten;

    fn build_shell_snapshot<'a>(
        &'a self,
        snapshot_sequence: u64,
        omit_idle_subagents: bool,
        omit_older_settled: bool,
    ) -> BoxFuture<'a, ApiResult<ShellSnapshot>> {
        Box::pin(async move {
            Ok(build_trimmed_shell_snapshot(
                snapshot_sequence,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                omit_idle_subagents,
                omit_older_settled,
            ))
        })
    }

    fn shell_lineage_rows<'a>(
        &'a self,
        _woken_id: &'a str,
    ) -> BoxFuture<'a, ApiResult<Vec<ShellConversationRow>>> {
        Box::pin(async { Err(ApiError::internal()) })
    }

    fn resolve_shell_change_rows<'a>(
        &'a self,
        _changes: &'a [ShellAggregateChange],
    ) -> BoxFuture<'a, ApiResult<Option<Vec<ShellResolvedChangeRow>>>> {
        Box::pin(async { Err(ApiError::internal()) })
    }

    fn reconcile_receipt<'a>(
        &'a self,
        _kind: ReceiptReconcileKind<'a>,
    ) -> BoxFuture<'a, ApiResult<String>> {
        Box::pin(async {
            Err(ApiError(
                StatusCode::CONFLICT,
                "提交结果待确认，请刷新原设备核对执行状态。".into(),
            ))
        })
    }

    fn allowed_workspace_roots(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn serve_html_preview<'a>(
        &'a self,
        _request: axum::http::Request<Vec<u8>>,
    ) -> BoxFuture<'a, ApiResult<axum::http::Response<Vec<u8>>>> {
        Box::pin(async { Err(ApiError::internal()) })
    }

    fn paired_bot_transfer<'a>(&'a self, _payload: Value) -> BoxFuture<'a, ApiResult<Value>> {
        Box::pin(async { Err(ApiError::forbidden()) })
    }

    fn supports_workspace_watch(&self) -> bool {
        false
    }

    fn resolve_workspace_workdir(&self, _workdir: &str, _developer: bool) -> Option<PathBuf> {
        None
    }

    fn is_desktop_dev_host(&self) -> bool {
        false
    }

    fn resolve_frontend_asset<'a>(
        &'a self,
        _relative: &'a str,
        _has_dist_file: bool,
    ) -> BoxFuture<'a, Result<Option<FrontendAsset>, StatusCode>> {
        Box::pin(async { Ok(None) })
    }

    fn dev_vite_config(&self) -> Option<DevViteConfig> {
        None
    }

    fn debug_dist_dir(&self) -> Option<PathBuf> {
        None
    }

    fn package_version(&self) -> String {
        crate::KIVIO_APP_VERSION.to_owned()
    }

    fn data_root(&self) -> Option<ApiResult<PathBuf>> {
        None
    }
}

pub fn req_arg<T: DeserializeOwned>(args: &Value, camel: &str, snake: &str) -> ApiResult<T> {
    let val = args
        .get(camel)
        .or_else(|| (camel != snake).then(|| args.get(snake)).flatten())
        .cloned()
        .ok_or_else(|| {
            ApiError(
                StatusCode::BAD_REQUEST,
                format!("missing required argument `{camel}`").into(),
            )
        })?;
    serde_json::from_value(val).map_err(|err| {
        ApiError(
            StatusCode::BAD_REQUEST,
            format!("invalid argument `{camel}`: {err}").into(),
        )
    })
}

pub fn opt_arg<T: DeserializeOwned>(
    args: &Value,
    camel: &str,
    snake: &str,
) -> ApiResult<Option<T>> {
    let Some(val) = args
        .get(camel)
        .or_else(|| (camel != snake).then(|| args.get(snake)).flatten())
    else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    serde_json::from_value(val.clone())
        .map(Some)
        .map_err(|err| {
            ApiError(
                StatusCode::BAD_REQUEST,
                format!("invalid argument `{camel}`: {err}").into(),
            )
        })
}

pub fn vec_arg<T: DeserializeOwned>(args: &Value, camel: &str, snake: &str) -> ApiResult<Vec<T>> {
    Ok(opt_arg::<Vec<T>>(args, camel, snake)?.unwrap_or_default())
}

pub fn ok_body<T: Serialize>(val: T) -> ApiResult<RpcBody> {
    serde_json::to_string(&val)
        .map(RpcBody::Json)
        .map_err(|err| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("encode RPC response: {err}").into(),
            )
        })
}

pub fn ok_result<T: Serialize, E: Serialize>(res: Result<T, E>) -> ApiResult<RpcBody> {
    match res {
        Ok(val) => ok_body(val),
        Err(err) => {
            let err_val = serde_json::to_value(err)
                .unwrap_or_else(|_| Value::String("Command failed".into()));
            Err(ApiError(StatusCode::BAD_REQUEST, err_val))
        }
    }
}

pub async fn run_blocking<F, R>(f: F) -> ApiResult<R>
where
    F: FnOnce() -> ApiResult<R> + Send + 'static,
    R: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| ApiError::internal())?
}

pub type ChangedRows = HashMap<(ShellAggregateKind, String), Value>;

pub fn resolve_changes(
    changes: &[ShellAggregateChange],
    mut rows: ChangedRows,
) -> ApiResult<Option<Vec<ShellResolvedChangeRow>>> {
    let mut result = Vec::with_capacity(changes.len());
    for change in changes {
        let row = rows.remove(&(change.aggregate_kind, change.aggregate_id.clone()));
        // Some command invalidations identify a collection or an interaction,
        // not a row. These require an authoritative snapshot on both transports.
        if row.is_none() && !change.event_type.ends_with(".deleted") {
            if change.event_type.starts_with("chat_")
                || change.event_type.starts_with("bots_")
                || change.event_type.ends_with(".patched")
            {
                return Ok(None);
            }
            return Err(ApiError::internal());
        }
        result.push(ShellResolvedChangeRow {
            aggregate_kind: change.aggregate_kind,
            aggregate_id: change.aggregate_id.clone(),
            sequence: change.sequence,
            deleted: row.is_none(),
            row,
            acknowledges_command: change.acknowledged_sequence == change.sequence
                && change.acknowledged_sequence > 0,
        });
    }
    Ok(Some(result))
}
