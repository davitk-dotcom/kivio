pub mod auth;
pub mod backend;
pub mod policy;
pub mod push;
pub mod server;
pub mod types;

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kivio_host_core::chat_protocol::{ChatConversationEvent, ChatProtocolEvent, ChatRunEvent};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::kivio_link::environment::{save_uptime_slot, SLOT_MILLIS};
use crate::kivio_link::ownership::{HostWritePermit, PrimaryLocalBootstrap, ServerOwnershipGuard};
use crate::kivio_link::shell::{ShellAggregateKind, ShellStateStore};
use crate::kivio_link::KivioLinkEngine;

use self::auth::{AuthError, AuthStore};
use self::backend::RemoteBackend;
use self::types::{RemoteWebBindMode, RemoteWebConfig, RemoteWebPairingInfo, RemoteWebSnapshot};

pub const CHANGED_EVENT: &str = "remote-web-changed";

pub type BoxRpcFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
pub type ExtensionRpcHandler = Arc<dyn Fn(&str, &Value) -> Option<BoxRpcFuture> + Send + Sync>;
pub type RemoteWebSnapshotListener = Arc<dyn Fn(&RemoteWebSnapshot) + Send + Sync>;

/// Owns remote access configuration, credentials, multi-device `KivioLinkEngine`,
/// single-directory ownership lock, and HTTP/WS listener state.
///
/// All fields remain strictly private behind domain methods.
pub struct RemoteWebGateway {
    root: PathBuf,
    app_data_dir: PathBuf,
    auth: Mutex<AuthStore>,
    /// Serializes durable `auth.json` writes so `auth` is never held across `fsync`.
    persist_lock: Mutex<()>,
    config: Mutex<RemoteWebConfig>,
    lifecycle: tokio::sync::Mutex<()>,
    runtime: Mutex<GatewayRuntime>,
    events: broadcast::Sender<Arc<ChatProtocolEvent>>,
    kivio_link: Arc<KivioLinkEngine>,
    ownership: Mutex<Option<(ServerOwnershipGuard, &'static str)>>,
    #[cfg(any(test, feature = "test-support"))]
    isolated_test_mode: bool,
    peer_router: Mutex<Option<axum::Router>>,
    hooks_router: Mutex<Option<axum::Router>>,
    extension_rpc: Mutex<Option<ExtensionRpcHandler>>,
    backend: Mutex<Option<Arc<dyn RemoteBackend>>>,
    snapshot_listener: Mutex<Option<RemoteWebSnapshotListener>>,
}

#[derive(Default)]
struct GatewayRuntime {
    bound_addr: Option<SocketAddr>,
    last_error: Option<String>,
    listener: Option<RunningListener>,
    active_ws_sessions: HashMap<Uuid, ActiveDevice>,
}

struct RunningListener {
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    _mdns: Option<crate::kivio_link::discovery::LanMdnsAdvertiser>,
}

struct ActiveDevice {
    count: usize,
    revoked: watch::Sender<Option<&'static str>>,
}

pub(crate) struct Connection {
    gateway: Arc<RemoteWebGateway>,
    session: Uuid,
    revoked: watch::Receiver<Option<&'static str>>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        {
            let mut runtime = self.gateway.runtime.lock();
            if let Some(device) = runtime.active_ws_sessions.get_mut(&self.session) {
                device.count -= 1;
                if device.count == 0 {
                    runtime.active_ws_sessions.remove(&self.session);
                }
            }
        }
        self.gateway.notify_changed();
    }
}

fn derive_app_data_dir(root: &Path) -> PathBuf {
    if root.file_name().is_some_and(|name| name == "remote_web") {
        if let Some(parent) = root.parent() {
            return parent.to_path_buf();
        }
    }
    root.to_path_buf()
}

impl RemoteWebGateway {
    pub fn load_owned(owner: ServerOwnershipGuard, mode: &'static str) -> Result<Self, AuthError> {
        let shell = ShellStateStore::open(&owner).map_err(AuthError::Storage)?;
        let gateway = Self::load_with_shell(owner.state_dir().join("remote_web"), shell, false)?;
        owner.write_permit().check().map_err(AuthError::Storage)?;
        gateway.set_ownership_guard(owner, mode);
        Ok(gateway)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn load_isolated(root: PathBuf) -> Result<Self, AuthError> {
        let shell = ShellStateStore::open_isolated(&derive_app_data_dir(&root))
            .map_err(AuthError::Storage)?;
        Self::load_with_shell(root, shell, true)
    }

    fn load_with_shell(
        root: PathBuf,
        shell: ShellStateStore,
        isolated_test_mode: bool,
    ) -> Result<Self, AuthError> {
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = isolated_test_mode;
        let app_data_dir = derive_app_data_dir(&root);
        let (auth, config) = AuthStore::load_or_init(&root)?;
        let default_label = {
            let host = auth::hostname();
            let trimmed = host.trim();
            if trimmed.is_empty() || trimmed == "host" {
                "Kivio Host".to_owned()
            } else {
                trimmed.to_owned()
            }
        };
        let kivio_link = KivioLinkEngine::load(app_data_dir.clone(), default_label, shell)
            .map_err(AuthError::Storage)?;
        Ok(Self {
            root,
            app_data_dir,
            auth: Mutex::new(auth),
            persist_lock: Mutex::new(()),
            config: Mutex::new(config),
            lifecycle: tokio::sync::Mutex::default(),
            runtime: Mutex::default(),
            events: broadcast::channel(2048).0,
            kivio_link,
            ownership: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            isolated_test_mode,
            peer_router: Mutex::new(None),
            hooks_router: Mutex::new(None),
            extension_rpc: Mutex::new(None),
            backend: Mutex::new(None),
            snapshot_listener: Mutex::new(None),
        })
    }

    pub fn app_data_dir(&self) -> &Path {
        &self.app_data_dir
    }

    pub fn kivio_link(&self) -> &Arc<KivioLinkEngine> {
        &self.kivio_link
    }

    pub fn set_backend(&self, backend: Arc<dyn RemoteBackend>) {
        *self.backend.lock() = Some(backend);
    }

    pub fn set_snapshot_listener(&self, listener: RemoteWebSnapshotListener) {
        *self.snapshot_listener.lock() = Some(listener);
    }

    // Durable work follows the session that authorized it, even after the
    // controller closes. Never use an open socket as proof of continued access.
    pub fn full_session_active(&self, id: Uuid) -> bool {
        let now = Utc::now();
        if self.auth.lock().session_is_valid(id, now) {
            return true;
        }
        self.kivio_link
            .auth()
            .full_session_is_valid(id, now.timestamp_millis())
    }

    fn set_ownership_guard(&self, guard: ServerOwnershipGuard, mode: &'static str) {
        self.kivio_link.auth().bind_owner(guard.owner_id());
        *self.ownership.lock() = Some((guard, mode));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn attach_ownership_guard(&self, guard: ServerOwnershipGuard, mode: &'static str) {
        self.set_ownership_guard(guard, mode);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn take_ownership_guard(&self) -> Option<ServerOwnershipGuard> {
        self.ownership.lock().take().map(|(guard, _)| guard)
    }

    pub(crate) fn check_ownership(&self) -> Result<(), String> {
        let owner = self.ownership.lock();
        match owner.as_ref() {
            Some((guard, _)) => guard.write_permit().check(),
            #[cfg(any(test, feature = "test-support"))]
            None if self.isolated_test_mode => Ok(()),
            None => Err("The host has released its data directory".into()),
        }
    }

    /// Local RPC clients discover this listener through the durable descriptor.
    /// Bind alone cannot make the daemon ready.
    fn publish_bound_runtime(&self, addr: SocketAddr) -> Result<HostWritePermit, String> {
        let owner = self.ownership.lock();
        let (guard, mode) = owner
            .as_ref()
            .ok_or("The host has released its data directory")?;
        guard.publish_runtime(
            &addr.ip().to_string(),
            addr.port(),
            self.kivio_link.descriptor_service().environment_id(),
            mode,
            crate::KIVIO_APP_VERSION,
        )?;
        Ok(guard.write_permit())
    }

    pub fn bound_addr(&self) -> Option<SocketAddr> {
        self.runtime.lock().bound_addr
    }

    pub fn is_running(&self) -> bool {
        self.runtime.lock().bound_addr.is_some()
    }

    pub fn should_auto_start(&self) -> bool {
        let config = self.config.lock();
        (config.enabled && config.auto_start) || self.kivio_link.connector().snapshot().enabled
    }

    pub fn set_peer_router(&self, router: axum::Router) {
        *self.peer_router.lock() = Some(router);
    }

    pub fn peer_router(&self) -> Option<axum::Router> {
        self.peer_router.lock().clone()
    }

    pub fn set_hooks_router(&self, router: axum::Router) {
        *self.hooks_router.lock() = Some(router);
    }

    pub fn hooks_router(&self) -> Option<axum::Router> {
        self.hooks_router.lock().clone()
    }

    pub fn set_extension_rpc_handler(&self, handler: ExtensionRpcHandler) {
        *self.extension_rpc.lock() = Some(handler);
    }

    pub fn try_dispatch_extension_rpc(&self, cmd: &str, args: &Value) -> Option<BoxRpcFuture> {
        let handler = self.extension_rpc.lock().clone()?;
        handler(cmd, args)
    }

    pub fn snapshot(&self, now: DateTime<Utc>) -> RemoteWebSnapshot {
        let config = self.config.lock().clone();
        let auth = self.auth.lock();
        let (bound_addr, last_error, active_ws_count, mut sessions) = {
            let runtime = self.runtime.lock();
            (
                runtime.bound_addr,
                runtime.last_error.clone(),
                runtime
                    .active_ws_sessions
                    .values()
                    .map(|device| device.count)
                    .sum(),
                auth.sessions(now, |id| runtime.active_ws_sessions.contains_key(&id)),
            )
        };
        let master_token_masked = auth.master_token_masked();
        drop(auth);

        let dpop_sessions = {
            let runtime = self.runtime.lock();
            self.kivio_link
                .auth()
                .dpop_sessions_snapshot(now.timestamp_millis(), |id| {
                    runtime.active_ws_sessions.contains_key(&id)
                })
        };
        if !dpop_sessions.is_empty() {
            sessions.extend(dpop_sessions);
            sessions.sort_by_key(|s| std::cmp::Reverse(s.last_seen_at));
        }

        let network = auth::detect_network_info(&config, bound_addr.map(|addr| addr.port()));
        RemoteWebSnapshot {
            config,
            running: bound_addr.is_some(),
            bound_addr: bound_addr.map(|addr| addr.to_string()),
            last_error,
            active_ws_count,
            master_token_masked,
            sessions,
            network,
        }
    }

    pub fn emit_snapshot(&self) {
        let _ = self.publish_snapshot();
    }

    pub fn publish_snapshot(&self) -> RemoteWebSnapshot {
        let snapshot = self.snapshot(Utc::now());
        let listener = self.snapshot_listener.lock().clone();
        if let Some(listener) = listener {
            listener(&snapshot);
        }
        snapshot
    }

    pub(crate) fn notify_changed(&self) {
        let _ = self.publish_snapshot();
    }

    pub async fn primary_local_info(&self) -> PrimaryLocalBootstrap {
        let bound = self.runtime.lock().bound_addr;
        let descriptor = self.kivio_link.descriptor_service().descriptor(bound).await;
        let port = bound.map_or(self.config.lock().port, |addr| addr.port());
        PrimaryLocalBootstrap {
            environment_id: descriptor.environment_id.clone(),
            label: descriptor.label.clone(),
            http_base_url: format!("http://127.0.0.1:{port}"),
            ws_base_url: format!("ws://127.0.0.1:{port}"),
            reused_daemon: false,
            descriptor: Some(descriptor),
        }
    }

    /// Returns the currently bound port if listening, or the configured stable port otherwise.
    pub fn active_or_configured_port(&self) -> u16 {
        self.runtime
            .lock()
            .bound_addr
            .map(|a| a.port())
            .filter(|p| *p != 0)
            .unwrap_or_else(|| self.config.lock().port)
    }

    /// Ensures the gateway is actively listening on its configured stable port (default 3773)
    /// so `tailscale serve --bg http://127.0.0.1:<port>` stays valid across restarts.
    pub async fn ensure_stable_port_for_tailscale(self: &Arc<Self>) -> Result<u16, String> {
        let mut cfg = self.config.lock().clone();
        if cfg.port == 0 {
            cfg.port = 3773;
        }
        let current_bound = self.runtime.lock().bound_addr;
        let already_stable =
            cfg.enabled && current_bound.is_some_and(|addr| addr.port() == cfg.port);
        if !already_stable {
            cfg.enabled = true;
            cfg.auto_start = true;
            self.apply_config(cfg.clone())
                .await
                .map_err(|e| e.to_string())?;
        }
        let bound = self.runtime.lock().bound_addr.ok_or_else(|| {
            self.runtime
                .lock()
                .last_error
                .clone()
                .unwrap_or_else(|| "Failed to start local Remote Web listener".to_owned())
        })?;
        Ok(bound.port())
    }

    /// Starts an internal loopback HTTP/WS listener on demand (e.g. when Desktop enables
    /// `Kivio Link` or requests `PrimaryLocal` info) without changing LAN exposure.
    pub async fn ensure_loopback_started(self: &Arc<Self>) {
        let _guard = self.lifecycle.lock().await;
        if self.runtime.lock().bound_addr.is_some() {
            return;
        }
        let mut cfg = self.config.lock().clone();
        cfg.enabled = true;
        if cfg.bind_mode != RemoteWebBindMode::Lan {
            cfg.port = 0;
        }
        self.reconcile_listener(&cfg).await;
    }

    /// Starts the gateway explicitly with `config` (used by headless `kivio up`).
    pub async fn start_with_override_config(
        self: &Arc<Self>,
        config: RemoteWebConfig,
    ) -> Result<SocketAddr, String> {
        let _guard = self.lifecycle.lock().await;
        *self.config.lock() = config.clone();
        self.reconcile_listener(&config).await;
        let runtime = self.runtime.lock();
        if let Some(addr) = runtime.bound_addr {
            Ok(addr)
        } else {
            Err(runtime
                .last_error
                .clone()
                .unwrap_or_else(|| "Failed to bind Remote Web listener".into()))
        }
    }

    pub async fn start(self: &Arc<Self>) {
        let _guard = self.lifecycle.lock().await;
        let mut config = self.config.lock().clone();
        if (config.enabled && config.auto_start) || self.kivio_link.connector().snapshot().enabled {
            if !config.enabled {
                config.enabled = true;
                config.bind_mode = RemoteWebBindMode::Loopback;
                config.port = 0;
            }
            self.reconcile_listener(&config).await;
            self.notify_changed();
        }
    }

    pub async fn apply_config(
        self: &Arc<Self>,
        config: RemoteWebConfig,
    ) -> Result<RemoteWebSnapshot, AuthError> {
        let _guard = self.lifecycle.lock().await;
        let root = self.root.clone();
        let config = tokio::task::spawn_blocking(move || auth::save_config(&root, config))
            .await
            .map_err(|error| AuthError::Storage(format!("Save Remote Web config: {error}")))??;
        *self.config.lock() = config.clone();
        self.reconcile_listener(&config).await;
        Ok(self.publish_snapshot())
    }

    async fn reconcile_listener(self: &Arc<Self>, config: &RemoteWebConfig) {
        let addr = SocketAddr::from((config.bind_mode.address(), config.port));
        if config.enabled && config.port != 0 && self.runtime.lock().bound_addr == Some(addr) {
            return;
        }
        self.stop_listener().await;
        self.runtime.lock().last_error = None;
        if !config.enabled {
            return;
        }

        let Some(backend) = self.backend.lock().clone() else {
            self.runtime.lock().last_error =
                Some("Remote Web host backend not attached".to_owned());
            return;
        };
        let static_root = backend.debug_dist_dir();

        let result = async {
            let listener = TcpListener::bind(addr).await?;
            let bound_addr = listener.local_addr()?;
            let permit = self
                .publish_bound_runtime(bound_addr)
                .map_err(std::io::Error::other)?;
            let shutdown = CancellationToken::new();

            // Periodically record 5-minute uptime slots while the server is active.
            let uptime_dir = self.app_data_dir.clone();
            let uptime_cancel = shutdown.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_millis(SLOT_MILLIS as u64));
                loop {
                    tokio::select! {
                        _ = uptime_cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            let dir = uptime_dir.clone();
                            let permit = permit.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                if permit.check().is_ok() {
                                    let _ = save_uptime_slot(&dir, Utc::now().timestamp_millis());
                                }
                            }).await;
                        }
                    }
                }
            });

            let task = tokio::spawn(server::serve(
                listener,
                Arc::clone(self),
                backend,
                static_root,
                shutdown.clone(),
            ));
            let mdns = if !bound_addr.ip().is_loopback() {
                let desc = self.kivio_link.descriptor_service();
                let env_id = desc.environment_id().to_owned();
                let label = desc.default_label().to_owned();
                let platform = desc.platform().clone();
                let port = bound_addr.port();
                crate::kivio_link::discovery::LanMdnsAdvertiser::start(
                    &env_id,
                    &label,
                    port,
                    &platform.os,
                    platform.machine.as_deref(),
                    None,
                )
                .ok()
            } else {
                None
            };
            let mut runtime = self.runtime.lock();
            runtime.bound_addr = Some(bound_addr);
            runtime.listener = Some(RunningListener {
                shutdown,
                task,
                _mdns: mdns,
            });
            Ok::<_, std::io::Error>(())
        }
        .await;
        if let Err(error) = result {
            self.runtime.lock().last_error = Some(format!("Could not listen on {addr}: {error}"));
        }
    }

    pub async fn stop(&self) -> Option<ServerOwnershipGuard> {
        let _guard = self.lifecycle.lock().await;
        self.kivio_link.shutdown().await;
        self.stop_listener().await;
        let owner = self.ownership.lock().take().map(|(guard, _)| guard);
        self.notify_changed();
        owner
    }

    async fn stop_listener(&self) {
        let listener = {
            let mut runtime = self.runtime.lock();
            runtime.bound_addr = None;
            runtime.listener.take()
        };
        if let Some(RunningListener {
            shutdown,
            mut task,
            _mdns,
        }) = listener
        {
            drop(_mdns);
            shutdown.cancel();
            if tokio::time::timeout(Duration::from_secs(3), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }
    }

    pub fn observe_protocol(&self, event: &ChatProtocolEvent) {
        self.observe_protocol_with_summary(event, None);
    }

    pub fn observe_protocol_with_summary(
        &self,
        event: &ChatProtocolEvent,
        summary: Option<kivio_host_core::chat_protocol::ChatConversationRunSummary>,
    ) {
        if self.events.receiver_count() > 0 {
            let _ = self.events.send(Arc::new(event.clone()));
        }
        self.kivio_link
            .connector()
            .observe_protocol_for_awareness_with_summary(event, summary);

        // Record sidebar/shell state transitions (skipping per-token stream deltas).
        // Keep `status: "running"` whenever `isRunning: true` so all mobile & desktop
        // consumers see active execution, while exposing `waitKind` separately.
        let now_secs = Utc::now().timestamp();
        match event {
            ChatProtocolEvent::Run(env) => {
                let sibling_still_running = summary.is_some_and(|s| s.is_running);
                let active_wait_kind = summary.and_then(|s| s.wait_kind);
                let (event_type, is_subagent_created, patch_payload) = match &env.event {
                    ChatRunEvent::RunStarted { .. } => (
                        "conversation.run_started",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "runId": env.run_id,
                            "isRunning": true,
                            "status": "running",
                            "waitKind": active_wait_kind,
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatRunEvent::RunCompleted { withdrawn, .. } => {
                        let mut payload = json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "runId": env.run_id,
                            "isRunning": sibling_still_running,
                            "status": if sibling_still_running { "running" } else { "idle" },
                            "waitKind": if sibling_still_running { active_wait_kind } else { None },
                        });
                        if *withdrawn != Some(true) {
                            payload["updatedAt"] = json!(now_secs);
                        }
                        ("conversation.run_completed", false, payload)
                    }
                    ChatRunEvent::RunFailed { .. } => (
                        "conversation.run_failed",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "runId": env.run_id,
                            "isRunning": sibling_still_running,
                            "status": if sibling_still_running { "running" } else { "idle" },
                            "waitKind": if sibling_still_running { active_wait_kind } else { None },
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatRunEvent::RunCancelled { .. } => (
                        "conversation.run_cancelled",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "runId": env.run_id,
                            "isRunning": sibling_still_running,
                            "status": if sibling_still_running { "running" } else { "idle" },
                            "waitKind": if sibling_still_running { active_wait_kind } else { None },
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatRunEvent::ToolApprovalRequested { .. } => (
                        "conversation.approval_requested",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "isRunning": true,
                            "status": "running",
                            "waitKind": active_wait_kind.or(Some("approval")),
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatRunEvent::SessionConsentRequested => (
                        "conversation.consent_requested",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "isRunning": true,
                            "status": "running",
                            "waitKind": active_wait_kind.or(Some("consent")),
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatRunEvent::UserPromptRequested { .. } => (
                        "conversation.input_requested",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "isRunning": true,
                            "status": "running",
                            "waitKind": active_wait_kind.or(Some("input")),
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatRunEvent::ToolApprovalWithdrawn { .. }
                    | ChatRunEvent::SessionConsentResolved
                    | ChatRunEvent::UserPromptResolved { .. } => {
                        let is_running = summary.map_or(true, |s| s.is_running);
                        (
                            "conversation.interaction_resolved",
                            false,
                            json!({
                                "id": env.conversation_id,
                                "conversationId": env.conversation_id,
                                "isRunning": is_running,
                                "status": if is_running { "running" } else { "idle" },
                                "waitKind": if is_running { active_wait_kind } else { None },
                                "updatedAt": now_secs,
                            }),
                        )
                    }
                    ChatRunEvent::SubagentUpdated { status, .. } => (
                        "conversation.subagent_updated",
                        status == "started" || status == "running",
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "updatedAt": now_secs,
                        }),
                    ),
                    _ => return,
                };
                let _ = self.kivio_link.shell().record_event(
                    ShellAggregateKind::Conversation,
                    &env.conversation_id,
                    event_type,
                    patch_payload,
                    false,
                    is_subagent_created,
                    false,
                );
            }
            ChatProtocolEvent::Conversation(env) => {
                let (event_type, is_subagent_transcript, patch_payload) = match &env.event {
                    ChatConversationEvent::TitleUpdated { title } => (
                        "conversation.title_updated",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "title": title,
                            "revision": env.revision,
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatConversationEvent::SubagentActivityAdded => (
                        "conversation.subagent_activity",
                        true,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "revision": env.revision,
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatConversationEvent::GoalUpdated { .. } => (
                        "conversation.goal_updated",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "revision": env.revision,
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatConversationEvent::PlanUpdated { .. } => (
                        "conversation.plan_updated",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "revision": env.revision,
                            "updatedAt": now_secs,
                        }),
                    ),
                    ChatConversationEvent::TodoUpdated { .. } => (
                        "conversation.todo_updated",
                        false,
                        json!({
                            "id": env.conversation_id,
                            "conversationId": env.conversation_id,
                            "revision": env.revision,
                            "updatedAt": now_secs,
                        }),
                    ),
                    _ => return,
                };
                let _ = self.kivio_link.shell().record_event(
                    ShellAggregateKind::Conversation,
                    &env.conversation_id,
                    event_type,
                    patch_payload,
                    is_subagent_transcript,
                    false,
                    false,
                );
            }
        }
    }

    pub fn reveal_master_token(&self) -> String {
        self.auth.lock().reveal_master_token().to_owned()
    }

    pub fn resolve_single_dpop_thumbprint(&self) -> Result<String, String> {
        let now_ms = Utc::now().timestamp_millis();
        let runtime = self.runtime.lock();
        self.kivio_link
            .auth()
            .single_active_thumbprint(now_ms, |id| runtime.active_ws_sessions.contains_key(&id))
    }

    pub fn create_pairing(
        &self,
        preferred_base_url: Option<&str>,
    ) -> Result<RemoteWebPairingInfo, String> {
        self.create_pairing_with_binding(preferred_base_url, None)
    }

    pub fn create_pairing_with_binding(
        &self,
        preferred_base_url: Option<&str>,
        bound_thumbprint: Option<String>,
    ) -> Result<RemoteWebPairingInfo, String> {
        let now = Utc::now();
        let snapshot = self.snapshot(now);
        let base = match preferred_base_url {
            Some(base) => {
                let url =
                    url::Url::parse(base.trim()).map_err(|_| "Invalid Remote Web base URL")?;
                if !matches!(url.scheme(), "http" | "https")
                    || url.host().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err("Use an HTTP or HTTPS URL for the Remote Web base URL".into());
                }
                if url.path() == "/" {
                    url.origin().ascii_serialization()
                } else {
                    format!(
                        "{}{}",
                        url.origin().ascii_serialization(),
                        url.path().trim_end_matches('/')
                    )
                }
            }
            None if snapshot.config.bind_mode == RemoteWebBindMode::Lan => snapshot
                .network
                .lan_urls
                .into_iter()
                .next()
                .unwrap_or(snapshot.network.local_url),
            None => snapshot.network.local_url,
        };

        if let Some(bound) = bound_thumbprint {
            let issued =
                self.kivio_link
                    .auth()
                    .issue_pairing_credential(&base, Some(bound), None, now)?;
            return Ok(RemoteWebPairingInfo {
                code: issued.code,
                expires_at: issued.expires_at,
                pairing_url: issued.pairing_url,
                qr_svg: issued.qr_svg,
                bound_thumbprint: issued.bound_thumbprint,
            });
        }

        self.auth
            .lock()
            .create_pairing(&base, now)
            .map_err(|error| error.to_string())
    }

    pub(crate) fn consume_legacy_pairing_or_master(
        &self,
        credential: &str,
        now: DateTime<Utc>,
    ) -> bool {
        self.auth.lock().consume_pairing_or_master(credential, now)
    }

    pub fn disconnect_ws_session(&self, session: Uuid, reason: &'static str) {
        if let Some(device) = self.runtime.lock().active_ws_sessions.get(&session) {
            device.revoked.send_replace(Some(reason));
        }
    }

    pub(crate) fn verify_session_cookie(&self, raw_token: &str, ip: IpAddr) -> Option<Uuid> {
        let now = Utc::now();
        let (session_id, should_flush) = self
            .auth
            .lock()
            .verify_session_cookie_in_memory(raw_token, ip, now);
        if should_flush {
            if let Some(_io) = self.persist_lock.try_lock() {
                let snapshot = self.auth.lock().stored_snapshot();
                let _ = auth::persist_auth(&self.root, &snapshot);
            }
        }
        session_id
    }

    pub(crate) fn login(
        &self,
        credential: &str,
        label: &str,
        ip: IpAddr,
    ) -> Result<String, AuthError> {
        let _io = self.persist_lock.lock();
        let now = Utc::now();
        let prepared = self.auth.lock().prepare_login(credential, label, ip, now)?;
        auth::persist_auth(&self.root, &prepared.candidate)?;
        let mut auth = self.auth.lock();
        let (_, token) = auth.commit_login(prepared);
        // Login can also evict an older device at the session limit.
        let now_ms = now.timestamp_millis();
        self.reconcile_or_expire_ws_sessions(&auth, now, now_ms, "session_expired");
        Ok(token)
    }

    fn reconcile_or_expire_ws_sessions(
        &self,
        cookie_auth: &AuthStore,
        now: DateTime<Utc>,
        now_ms: i64,
        expired_reason: &'static str,
    ) {
        let mut runtime = self.runtime.lock();
        let ids: Vec<Uuid> = runtime.active_ws_sessions.keys().copied().collect();
        for id in ids {
            if cookie_auth.session_is_valid(id, now) {
                continue;
            }
            match self.kivio_link.auth().find_live_successor_session(id, now_ms) {
                Some(successor) if successor == id => {}
                Some(successor) => {
                    if let Some(old) = runtime.active_ws_sessions.remove(&id) {
                        let target = runtime
                            .active_ws_sessions
                            .entry(successor)
                            .or_insert_with(|| ActiveDevice {
                                count: 0,
                                revoked: old.revoked.clone(),
                            });
                        target.count += old.count;
                    }
                }
                None => {
                    if let Some(device) = runtime.active_ws_sessions.get(&id) {
                        device.revoked.send_replace(Some(expired_reason));
                    }
                }
            }
        }
    }

    pub fn revoke_session(&self, session: Uuid) -> Result<(), AuthError> {
        let _ = self
            .kivio_link
            .auth()
            .revoke_dpop_session(session)
            .map_err(AuthError::Storage)?;
        let _io = self.persist_lock.lock();
        let candidate = self.auth.lock().prepare_revoke_session(session);
        if let Some(candidate) = candidate {
            auth::persist_auth(&self.root, &candidate)?;
            let mut auth = self.auth.lock();
            auth.commit_revoke_session(session);
        }
        self.disconnect_ws_session(session, "session_revoked");
        Ok(())
    }

    pub fn reset_master_token(&self) -> Result<(), AuthError> {
        let _io = self.persist_lock.lock();
        let candidate = self.auth.lock().prepare_reset_master_token();
        auth::persist_auth(&self.root, &candidate)?;
        let mut auth = self.auth.lock();
        auth.commit_reset_master_token(candidate);
        let now = Utc::now();
        let now_ms = now.timestamp_millis();
        self.reconcile_or_expire_ws_sessions(&auth, now, now_ms, "master_token_reset");
        Ok(())
    }

    pub(crate) fn issue_cookie_ws_ticket(
        &self,
        session: Uuid,
        now: DateTime<Utc>,
    ) -> Option<String> {
        self.auth.lock().issue_ws_ticket(session, now)
    }

    pub(crate) fn consume_cookie_ws_ticket(
        &self,
        ticket: &str,
        now: DateTime<Utc>,
    ) -> Option<Uuid> {
        self.auth.lock().consume_ws_ticket(ticket, now)
    }

    pub(crate) fn subscribe_protocol_events(&self) -> broadcast::Receiver<Arc<ChatProtocolEvent>> {
        self.events.subscribe()
    }

    pub(crate) fn register_connection(self: &Arc<Self>, session: Uuid) -> Option<Connection> {
        let revoked = {
            let now = Utc::now();
            let valid_cookie = self.auth.lock().session_is_valid(session, now);
            let valid_dpop = self
                .kivio_link
                .auth()
                .session_is_valid(session, now.timestamp_millis());
            if !valid_cookie && !valid_dpop {
                return None;
            }
            let mut runtime = self.runtime.lock();
            let device = runtime
                .active_ws_sessions
                .entry(session)
                .or_insert_with(|| ActiveDevice {
                    count: 0,
                    revoked: watch::channel(None).0,
                });
            device.count += 1;
            device.revoked.subscribe()
        };
        self.notify_changed();
        Some(Connection {
            gateway: Arc::clone(self),
            session,
            revoked,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn listener_requires_a_published_descriptor_and_a_live_owner() {
        use crate::kivio_link::ownership::{
            read_persisted_server_runtime, SERVER_RUNTIME_JSON_FILE,
        };

        let dir = tempfile::tempdir().unwrap();
        let owner = ServerOwnershipGuard::acquire(dir.path()).unwrap();
        let gateway = RemoteWebGateway::load_owned(owner, "headless").unwrap();
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 3773));
        let path = dir.path().join(SERVER_RUNTIME_JSON_FILE);
        std::fs::create_dir(&path).unwrap();
        assert!(gateway.publish_bound_runtime(addr).is_err());
        std::fs::remove_dir(&path).unwrap();
        let permit = gateway.publish_bound_runtime(addr).unwrap();
        let runtime = read_persisted_server_runtime(dir.path()).unwrap().unwrap();
        assert_eq!(runtime.port, addr.port());
        assert_eq!(runtime.mode, "headless");
        drop(gateway.ownership.lock().take());
        assert!(permit.check().is_err());
        assert!(gateway.publish_bound_runtime(addr).is_err());
        assert!(gateway.check_ownership().is_err());
        assert!(!path.exists());
    }

    #[test]
    fn snapshot_serializes_session_metadata_without_any_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let gateway = RemoteWebGateway::load_isolated(dir.path().to_owned()).unwrap();
        let now = Utc::now();
        let (master, session_id, token) = {
            let mut auth = gateway.auth.lock();
            let master = auth.reveal_master_token().to_owned();
            let (session_id, token) = auth
                .verify_login(&master, "Phone", IpAddr::V4(Ipv4Addr::LOCALHOST), now)
                .unwrap();
            (master, session_id, token)
        };
        let snapshot = gateway.snapshot(now);
        let json = serde_json::to_string(&snapshot).unwrap();
        assert!(!json.contains(&master));
        assert!(!json.contains(&token));
        let fields: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            fields["masterTokenMasked"],
            format!("kv_****…{}", &master[master.len() - 4..])
        );
        assert_eq!(fields["sessions"][0]["sessionId"], session_id.to_string());
        assert_eq!(fields["sessions"][0]["deviceLabel"], "Phone");
        assert_eq!(fields["sessions"][0].as_object().unwrap().len(), 7);
        assert_eq!(fields["running"], false);
        assert_eq!(fields["config"]["bindMode"], "loopback");
    }

    #[test]
    fn snapshot_reports_bound_address_and_multiple_connections_per_device() {
        let dir = tempfile::tempdir().unwrap();
        let gateway = RemoteWebGateway::load_isolated(dir.path().to_owned()).unwrap();
        let now = Utc::now();
        let session_id = {
            let mut auth = gateway.auth.lock();
            let master = auth.reveal_master_token().to_owned();
            auth.verify_login(&master, "Laptop", IpAddr::V4(Ipv4Addr::LOCALHOST), now)
                .unwrap()
                .0
        };
        {
            let mut runtime = gateway.runtime.lock();
            runtime.bound_addr = Some("127.0.0.1:4800".parse().unwrap());
            let (revoked, _) = watch::channel(None);
            runtime
                .active_ws_sessions
                .insert(session_id, ActiveDevice { count: 2, revoked });
        }
        let snapshot = gateway.snapshot(now);
        assert!(snapshot.running);
        assert_eq!(snapshot.bound_addr.as_deref(), Some("127.0.0.1:4800"));
        assert_eq!(snapshot.active_ws_count, 2);
        assert!(snapshot.sessions[0].online);
        assert_eq!(snapshot.network.local_url, "http://127.0.0.1:4800");
    }
}
