use axum::body::Body;
use axum::extract::ws::{CloseFrame, Message as AxumWsMessage, WebSocket};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures::{SinkExt, Stream, StreamExt};
use kivio_link_proto::{
    StreamWindow, TunnelFrame, WsTunnelFrameKind, DEFAULT_INITIAL_STREAM_WINDOW,
    TUNNEL_IDLE_PING_INTERVAL_SECS, TUNNEL_PROTOCOL_VERSION,
};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::future::{poll_fn, Future};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

use crate::crypto::now_epoch_ms;
use crate::db::LinkDatabase;
use crate::error::ApiError;

// Legacy hosts ignore response window updates. Allow one full host outbound
// queue (256 x 64 KiB) per reader, then reset only the stalled stream.
// A frame cap also bounds tiny events. Keep a final slot for disconnect/reset.
const MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;
const MAX_QUEUED_EVENTS: usize = 1024;

#[derive(Debug)]
pub enum InboundStreamEvent {
    HttpResponseStart {
        status: u16,
        headers: Vec<(String, String)>,
        end_stream: bool,
    },
    HttpResponseBody {
        data: Vec<u8>,
        end_stream: bool,
    },
    WsOpenAck {
        status: u16,
        selected_subprotocol: Option<String>,
        headers: Vec<(String, String)>,
    },
    WsFrame {
        frame_kind: WsTunnelFrameKind,
        data: Vec<u8>,
    },
    WsClose {
        code: Option<u16>,
        reason: Option<String>,
    },
    Reset {
        reason: String,
    },
    TunnelClosed,
}

impl InboundStreamEvent {
    fn queued_bytes(&self) -> usize {
        match self {
            Self::HttpResponseBody { data, .. } | Self::WsFrame { data, .. } => data.len(),
            Self::HttpResponseStart { headers, .. } | Self::WsOpenAck { headers, .. } => headers
                .iter()
                .map(|(key, value)| {
                    key.len() + value.len() + std::mem::size_of::<(String, String)>()
                })
                .sum(),
            _ => 0,
        }
    }
}

#[derive(Debug)]
struct StreamFlowState {
    queued_bytes: AtomicUsize,
    window: Mutex<StreamWindow>,
    notify: Notify,
    closed: AtomicBool,
}

impl StreamFlowState {
    fn new(initial_window: u32) -> Self {
        Self {
            queued_bytes: AtomicUsize::new(0),
            window: Mutex::new(StreamWindow::new(initial_window)),
            notify: Notify::new(),
            closed: AtomicBool::new(false),
        }
    }

    fn credit_send(&self, delta: u32) {
        let _ = self.window.lock().credit_send_window(delta);
        self.notify.notify_waiters();
    }

    fn mark_closed(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    fn record_consumed(&self, bytes: usize) -> Option<u32> {
        self.window.lock().record_consumed(bytes)
    }
}

struct RegisteredStream {
    inbound_tx: mpsc::Sender<InboundStreamEvent>,
    flow: Arc<StreamFlowState>,
}

pub struct TunnelSession {
    pub environment_id: String,
    pub user_id: String,
    pub generation: i64,
    outbound_tx: mpsc::Sender<TunnelFrame>,
    shutdown_tx: mpsc::Sender<()>,
    next_stream_id: AtomicU32,
    streams: Mutex<HashMap<u32, RegisteredStream>>,
    closed: AtomicBool,
}

impl std::fmt::Debug for TunnelSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelSession")
            .field("environment_id", &self.environment_id)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

pub struct ActiveTunnelStream {
    pub stream_id: u32,
    session: Arc<TunnelSession>,
    inbound_rx: mpsc::Receiver<InboundStreamEvent>,
    pending_credit: Option<Pin<Box<dyn Future<Output = InboundStreamEvent> + Send + Sync>>>,
    flow: Arc<StreamFlowState>,
    finished_cleanly: bool,
}

impl Drop for ActiveTunnelStream {
    fn drop(&mut self) {
        if self.session.remove_stream(self.stream_id)
            && !self.finished_cleanly
            && !self.session.is_closed()
        {
            let _ = self.session.outbound_tx.try_send(TunnelFrame::StreamReset {
                stream_id: self.stream_id,
                reason: "stream_dropped".to_string(),
            });
        }
    }
}

impl ActiveTunnelStream {
    pub fn poll_recv_event(&mut self, cx: &mut Context<'_>) -> Poll<Option<InboundStreamEvent>> {
        if let Some(pending) = &mut self.pending_credit {
            let evt = ready!(pending.as_mut().poll(cx));
            self.pending_credit = None;
            return Poll::Ready(Some(evt));
        }
        let Some(evt) = ready!(self.inbound_rx.poll_recv(cx)) else {
            return Poll::Ready(None);
        };
        let bytes = evt.queued_bytes();
        self.flow.queued_bytes.fetch_sub(bytes, Ordering::Relaxed);
        match &evt {
            InboundStreamEvent::HttpResponseStart {
                end_stream: true, ..
            }
            | InboundStreamEvent::HttpResponseBody {
                end_stream: true, ..
            }
            | InboundStreamEvent::WsClose { .. }
            | InboundStreamEvent::Reset { .. }
            | InboundStreamEvent::TunnelClosed => self.finished_cleanly = true,
            InboundStreamEvent::HttpResponseBody { .. } | InboundStreamEvent::WsFrame { .. }
                if bytes > 0 && !self.flow.closed.load(Ordering::SeqCst) =>
            {
                if let Some(delta_bytes) = self.flow.record_consumed(bytes) {
                    let update = TunnelFrame::StreamWindowUpdate {
                        stream_id: self.stream_id,
                        delta_bytes,
                    };
                    let tx = &self.session.outbound_tx;
                    match tx.try_send(update) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            return Poll::Ready(Some(InboundStreamEvent::TunnelClosed))
                        }
                        Err(mpsc::error::TrySendError::Full(update)) => {
                            // A lost credit can stall the host forever. Keep both the event and
                            // its send future on this stream across cancelled select! polls.
                            let tx = tx.clone();
                            self.pending_credit = Some(Box::pin(async move {
                                if tx.send(update).await.is_ok() {
                                    evt
                                } else {
                                    InboundStreamEvent::TunnelClosed
                                }
                            }));
                            return self.poll_recv_event(cx);
                        }
                    }
                }
            }
            _ => {}
        }
        Poll::Ready(Some(evt))
    }

    pub async fn recv(&mut self) -> Option<InboundStreamEvent> {
        poll_fn(|cx| self.poll_recv_event(cx)).await
    }

    pub async fn send_http_request_body_chunk(
        &self,
        mut data: &[u8],
        end_stream: bool,
    ) -> Result<(), String> {
        if data.is_empty() {
            return self
                .session
                .send_frame(TunnelFrame::HttpRequestBody {
                    stream_id: self.stream_id,
                    data: Vec::new(),
                    end_stream,
                })
                .await;
        }
        while !data.is_empty() {
            let budget = self.acquire_send_budget(data.len()).await?;
            let (chunk, rest) = data.split_at(budget);
            data = rest;
            let is_last = data.is_empty() && end_stream;
            self.session
                .send_frame(TunnelFrame::HttpRequestBody {
                    stream_id: self.stream_id,
                    data: chunk.to_vec(),
                    end_stream: is_last,
                })
                .await?;
        }
        Ok(())
    }

    pub async fn send_ws_frame(
        &self,
        frame_kind: WsTunnelFrameKind,
        data: Vec<u8>,
    ) -> Result<(), String> {
        if !data.is_empty() {
            let mut remaining = data.len();
            while remaining > 0 {
                let granted = self.acquire_send_budget(remaining).await?;
                remaining -= granted;
            }
        }
        self.session
            .send_frame(TunnelFrame::WsFrame {
                stream_id: self.stream_id,
                frame_kind,
                data,
            })
            .await
    }

    pub async fn send_ws_close(&mut self, code: Option<u16>, reason: Option<String>) {
        self.finished_cleanly = true;
        let _ = self
            .session
            .send_frame(TunnelFrame::WsClose {
                stream_id: self.stream_id,
                code,
                reason,
            })
            .await;
    }

    async fn acquire_send_budget(&self, wanted: usize) -> Result<usize, String> {
        loop {
            let notified = self.flow.notify.notified();
            if self.flow.closed.load(Ordering::SeqCst) || self.session.is_closed() {
                return Err("tunnel stream closed while awaiting flow-control window".to_string());
            }
            {
                let mut guard = self.flow.window.lock();
                let granted = guard.consume_send_budget(wanted);
                if granted > 0 {
                    return Ok(granted);
                }
            }
            tokio::time::timeout(Duration::from_secs(30), notified)
                .await
                .map_err(|_| "timed out waiting for tunnel stream window update".to_string())?;
        }
    }
}

impl TunnelSession {
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn open_stream(self: &Arc<Self>) -> Result<ActiveTunnelStream, String> {
        let mut guard = self.streams.lock();
        if self.is_closed() {
            return Err("tunnel session is closed".to_string());
        }
        let mut stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        if stream_id == 0 {
            stream_id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
        }
        let (inbound_tx, inbound_rx) = mpsc::channel(MAX_QUEUED_EVENTS + 1);
        let flow = Arc::new(StreamFlowState::new(DEFAULT_INITIAL_STREAM_WINDOW));
        guard.insert(
            stream_id,
            RegisteredStream {
                inbound_tx,
                flow: Arc::clone(&flow),
            },
        );
        drop(guard);

        Ok(ActiveTunnelStream {
            stream_id,
            session: Arc::clone(self),
            inbound_rx,
            pending_credit: None,
            flow,
            finished_cleanly: false,
        })
    }

    pub async fn send_frame(&self, frame: TunnelFrame) -> Result<(), String> {
        self.outbound_tx
            .send(frame)
            .await
            .map_err(|_| "tunnel connection closed".to_string())
    }

    fn remove_stream(&self, stream_id: u32) -> bool {
        if let Some(reg) = self.streams.lock().remove(&stream_id) {
            reg.flow.mark_closed();
            return true;
        }
        false
    }

    fn handle_inbound_frame(&self, frame: TunnelFrame) {
        let stream_id = frame.stream_id();
        let event = match frame {
            TunnelFrame::Ping { seq, sent_at_ms } => {
                let _ = self.outbound_tx.try_send(TunnelFrame::Pong {
                    seq,
                    sent_at_ms,
                    echoed_at_ms: now_epoch_ms(),
                });
                return;
            }
            TunnelFrame::HttpResponseStart {
                status,
                headers,
                end_stream,
                ..
            } => InboundStreamEvent::HttpResponseStart {
                status,
                headers,
                end_stream,
            },
            TunnelFrame::HttpResponseBody {
                data, end_stream, ..
            } => InboundStreamEvent::HttpResponseBody { data, end_stream },
            TunnelFrame::WsOpenAck {
                status,
                selected_subprotocol,
                headers,
                ..
            } => InboundStreamEvent::WsOpenAck {
                status,
                selected_subprotocol,
                headers,
            },
            TunnelFrame::WsFrame {
                frame_kind, data, ..
            } => InboundStreamEvent::WsFrame { frame_kind, data },
            TunnelFrame::WsClose { code, reason, .. } => {
                InboundStreamEvent::WsClose { code, reason }
            }
            TunnelFrame::StreamReset { reason, .. } => InboundStreamEvent::Reset { reason },
            TunnelFrame::StreamWindowUpdate { delta_bytes, .. } => {
                if let Some(reg) = self.streams.lock().get(&stream_id) {
                    reg.flow.credit_send(delta_bytes);
                }
                return;
            }
            TunnelFrame::Hello { .. }
            | TunnelFrame::Pong { .. }
            | TunnelFrame::HttpRequestStart { .. }
            | TunnelFrame::HttpRequestBody { .. }
            | TunnelFrame::WsOpen { .. } => return,
        };
        let mut streams = self.streams.lock();
        let Some(reg) = streams.get(&stream_id) else {
            return;
        };
        let terminal = matches!(
            event,
            InboundStreamEvent::WsClose { .. } | InboundStreamEvent::Reset { .. }
        );
        let size = event.queued_bytes();
        let total = reg.flow.queued_bytes.fetch_add(size, Ordering::Relaxed) + size;
        if terminal {
            reg.flow.mark_closed();
            let _ = reg.inbound_tx.try_send(event);
            streams.remove(&stream_id);
        } else if reg.inbound_tx.capacity() <= 1 || total > MAX_QUEUED_BYTES {
            reg.flow.mark_closed();
            let reason = "downstream_backlog".to_owned();
            let _ = reg.inbound_tx.try_send(InboundStreamEvent::Reset {
                reason: reason.clone(),
            });
            streams.remove(&stream_id);
            let _ = self
                .outbound_tx
                .try_send(TunnelFrame::StreamReset { stream_id, reason });
        } else {
            let _ = reg.inbound_tx.try_send(event);
        }
    }

    async fn drive_socket(
        &self,
        mut ws_sink: impl futures::Sink<AxumWsMessage> + Unpin,
        mut ws_stream: impl Stream<Item = Result<AxumWsMessage, axum::Error>> + Unpin,
        mut outbound_rx: mpsc::Receiver<TunnelFrame>,
        mut shutdown_rx: mpsc::Receiver<()>,
    ) {
        // Poll both halves independently. A slow upload must not prevent a
        // response, a credit update or a superseding connection from arriving.
        let interval = Duration::from_secs(TUNNEL_IDLE_PING_INTERVAL_SECS);
        let idle = interval * 3;
        let writer = async {
            let mut ping =
                tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
            ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut seq = 0;
            loop {
                let frame = tokio::select! {
                    _ = ping.tick() => {
                        seq += 1;
                        TunnelFrame::Ping { seq, sent_at_ms: now_epoch_ms() }
                    }
                    next = outbound_rx.recv() => match next {
                        Some(frame) => frame,
                        None => break,
                    },
                };
                let msg = AxumWsMessage::Binary(Bytes::from(frame.encode_binary()));
                if !matches!(
                    tokio::time::timeout(idle, ws_sink.send(msg)).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        };
        let reader = async {
            while let Ok(Some(Ok(msg))) = tokio::time::timeout(idle, ws_stream.next()).await {
                let parsed = match msg {
                    AxumWsMessage::Binary(bytes) => TunnelFrame::decode_ws_message(true, &bytes),
                    AxumWsMessage::Text(text) => {
                        TunnelFrame::decode_ws_message(false, text.as_bytes())
                    }
                    // Axum responds to WebSocket control pings automatically.
                    AxumWsMessage::Ping(_) | AxumWsMessage::Pong(_) => continue,
                    AxumWsMessage::Close(_) => break,
                };
                if let Ok(frame) = parsed {
                    self.handle_inbound_frame(frame);
                }
            }
        };
        tokio::select! {
            biased;
            _ = shutdown_rx.recv() => {}
            _ = writer => {}
            _ = reader => {}
        }
    }

    fn close_all_streams(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let drained: Vec<(u32, RegisteredStream)> = self.streams.lock().drain().collect();
        for (_, reg) in drained {
            reg.flow.mark_closed();
            let _ = reg.inbound_tx.try_send(InboundStreamEvent::TunnelClosed);
        }
        let _ = self.shutdown_tx.try_send(());
    }
}

#[derive(Debug, Default, Clone)]
pub struct TunnelHub {
    sessions: Arc<RwLock<HashMap<String, Arc<TunnelSession>>>>,
}

impl TunnelHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, environment_id: &str) -> Option<Arc<TunnelSession>> {
        self.sessions
            .read()
            .get(environment_id)
            .filter(|s| !s.is_closed())
            .cloned()
    }

    /// Returns the total count of active non-closed reverse tunnel sessions without exposing any environment IDs.
    pub fn active_count(&self) -> usize {
        self.sessions
            .read()
            .values()
            .filter(|s| !s.is_closed())
            .count()
    }

    /// Returns the set of environment IDs with an active non-closed reverse tunnel (for private loopback admin view).
    pub fn active_environment_ids(&self) -> std::collections::HashSet<String> {
        self.sessions
            .read()
            .iter()
            .filter(|(_, s)| !s.is_closed())
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn disconnect_environment(&self, environment_id: &str) {
        if let Some(old) = self.sessions.write().remove(environment_id) {
            old.close_all_streams();
        }
    }

    fn register(&self, session: Arc<TunnelSession>) -> bool {
        // HTTP upgrades can finish out of order after a network change.
        let mut sessions = self.sessions.write();
        if sessions
            .get(&session.environment_id)
            .is_some_and(|cur| cur.generation >= session.generation)
        {
            return false;
        }
        let old = sessions.insert(session.environment_id.clone(), session);
        drop(sessions);
        if let Some(prev) = old {
            prev.close_all_streams();
        }
        true
    }

    /// Registers a newly upgraded host WebSocket tunnel and drives its read/write/heartbeat loop until disconnect.
    pub async fn run_host_tunnel_socket(
        &self,
        db: LinkDatabase,
        environment_id: String,
        user_id: String,
        generation: i64,
        ws: WebSocket,
        on_ready: impl FnOnce(Arc<TunnelSession>),
    ) {
        let (outbound_tx, outbound_rx) = mpsc::channel::<TunnelFrame>(512);
        let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>(1);

        let session = Arc::new(TunnelSession {
            environment_id: environment_id.clone(),
            user_id: user_id.clone(),
            generation,
            outbound_tx,
            shutdown_tx,
            next_stream_id: AtomicU32::new(1),
            streams: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        });

        // Advertise the receive window before the session is visible to callers.
        let _ = session
            .send_frame(TunnelFrame::Hello {
                protocol_version: TUNNEL_PROTOCOL_VERSION,
                environment_id: environment_id.clone(),
                generation,
                initial_stream_window: DEFAULT_INITIAL_STREAM_WINDOW,
                response_flow_control: true,
            })
            .await;

        if !self.register(Arc::clone(&session)) {
            return;
        }
        on_ready(Arc::clone(&session));

        let (ws_sink, ws_stream) = ws.split();
        session
            .drive_socket(ws_sink, ws_stream, outbound_rx, shutdown_rx)
            .await;
        session.close_all_streams();
        {
            let mut guard = self.sessions.write();
            if guard
                .get(&environment_id)
                .is_some_and(|cur| Arc::ptr_eq(cur, &session))
            {
                guard.remove(&environment_id);
            }
        }
        let _ = db.mark_tunnel_disconnected_if_generation(&user_id, &environment_id, generation);
    }

    /// Sends an internal JSON POST request (e.g., `/api/v1/cloud/mint` or `/api/v1/cloud/health`)
    /// directly over an environment's multiplexed tunnel and collects the response bytes.
    pub async fn post_json_over_tunnel(
        &self,
        environment_id: &str,
        path_and_query: &str,
        extra_headers: Vec<(String, String)>,
        json_body: Vec<u8>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), TunnelDispatchError> {
        self.dispatch_buffered_http(
            environment_id,
            "POST",
            path_and_query,
            {
                let mut h = vec![
                    ("content-type".to_string(), "application/json".to_string()),
                    ("accept".to_string(), "application/json".to_string()),
                ];
                h.extend(extra_headers);
                h
            },
            json_body,
            timeout,
        )
        .await
    }

    pub async fn dispatch_buffered_http(
        &self,
        environment_id: &str,
        method: &str,
        path_and_query: &str,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>), TunnelDispatchError> {
        let Some(session) = self.get(environment_id) else {
            return Err(TunnelDispatchError::Offline);
        };
        let mut stream = session
            .open_stream()
            .map_err(|_| TunnelDispatchError::Offline)?;

        let fut = async {
            let end_on_start = body.is_empty();
            session
                .send_frame(TunnelFrame::HttpRequestStart {
                    stream_id: stream.stream_id,
                    method: method.to_string(),
                    path_and_query: path_and_query.to_string(),
                    headers,
                    end_stream: end_on_start,
                })
                .await
                .map_err(|_| TunnelDispatchError::Offline)?;
            if !end_on_start {
                stream
                    .send_http_request_body_chunk(&body, true)
                    .await
                    .map_err(TunnelDispatchError::Protocol)?;
            }

            let mut status: Option<u16> = None;
            let mut out = Vec::new();
            while let Some(evt) = stream.recv().await {
                match evt {
                    InboundStreamEvent::HttpResponseStart {
                        status: st,
                        end_stream,
                        ..
                    } => {
                        status = Some(st);
                        if end_stream {
                            break;
                        }
                    }
                    InboundStreamEvent::HttpResponseBody { data, end_stream } => {
                        if out.len().saturating_add(data.len()) > 4 * 1_048_576 {
                            return Err(TunnelDispatchError::Protocol(
                                "internal tunnel response exceeded 4 MiB cap".to_string(),
                            ));
                        }
                        out.extend_from_slice(&data);
                        if end_stream {
                            break;
                        }
                    }
                    InboundStreamEvent::Reset { reason } => {
                        return Err(TunnelDispatchError::Protocol(reason));
                    }
                    InboundStreamEvent::TunnelClosed => {
                        return Err(TunnelDispatchError::Offline);
                    }
                    _ => {}
                }
            }
            let Some(st) = status else {
                return Err(TunnelDispatchError::Protocol(
                    "tunnel closed before HttpResponseStart".to_string(),
                ));
            };
            Ok((st, out))
        };

        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| TunnelDispatchError::Timeout)?
    }
}

#[derive(Debug)]
pub enum TunnelDispatchError {
    Offline,
    Timeout,
    Protocol(String),
}

/// Streams a live HTTP response body from an `ActiveTunnelStream` directly into an Axum `Body`.
/// Holding `ActiveTunnelStream` inside the stream guarantees `StreamReset` cleanup if the client drops!
pub struct TunnelHttpResponseStream {
    stream: ActiveTunnelStream,
    done: bool,
}

impl TunnelHttpResponseStream {
    pub fn new(stream: ActiveTunnelStream, already_done: bool) -> Self {
        Self {
            stream,
            done: already_done,
        }
    }
}

impl Stream for TunnelHttpResponseStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.done {
            return Poll::Ready(None);
        }
        loop {
            match self.stream.poll_recv_event(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    self.done = true;
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(evt)) => match evt {
                    InboundStreamEvent::HttpResponseBody { data, end_stream } => {
                        if end_stream {
                            self.done = true;
                        }
                        if data.is_empty() && end_stream {
                            return Poll::Ready(None);
                        }
                        if !data.is_empty() {
                            return Poll::Ready(Some(Ok(Bytes::from(data))));
                        }
                    }
                    InboundStreamEvent::Reset { reason } => {
                        self.done = true;
                        return Poll::Ready(Some(Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            reason,
                        ))));
                    }
                    InboundStreamEvent::TunnelClosed => {
                        self.done = true;
                        return Poll::Ready(Some(Err(std::io::Error::new(
                            std::io::ErrorKind::BrokenPipe,
                            "host tunnel disconnected",
                        ))));
                    }
                    _ => {}
                },
            }
        }
    }
}

///Forwards a streaming HTTP request over an `ActiveTunnelStream` and builds the streaming Axum `Response`.
pub async fn forward_streaming_http_over_tunnel(
    session: Arc<TunnelSession>,
    method: String,
    path_and_query: String,
    headers: Vec<(String, String)>,
    req_body: Body,
    offline_reason: Option<String>,
) -> Result<Response, ApiError> {
    let mut tunnel_stream = session.open_stream().map_err(|_| {
        ApiError::tunnel_unavailable(
            "tunnel_down",
            offline_reason.clone(),
            "Host tunnel offline.",
        )
    })?;
    let stream_id = tunnel_stream.stream_id;

    session
        .send_frame(TunnelFrame::HttpRequestStart {
            stream_id,
            method,
            path_and_query,
            headers,
            end_stream: false,
        })
        .await
        .map_err(|_| {
            ApiError::tunnel_unavailable(
                "tunnel_down",
                offline_reason.clone(),
                "Host tunnel closed.",
            )
        })?;

    // Stream request body chunks concurrently while waiting for response start (supports full-duplex HTTP).
    let mut body_stream = req_body.into_data_stream();
    while let Some(chunk_res) = body_stream.next().await {
        let chunk = chunk_res.map_err(|e| ApiError::bad_request("invalid_body", e.to_string()))?;
        if !chunk.is_empty() {
            tunnel_stream
                .send_http_request_body_chunk(&chunk, false)
                .await
                .map_err(|e| ApiError::tunnel_unavailable("tunnel_down", None, e))?;
        }
    }
    tunnel_stream
        .send_http_request_body_chunk(&[], true)
        .await
        .map_err(|e| ApiError::tunnel_unavailable("tunnel_down", None, e))?;

    // Await HttpResponseStart
    let start_evt = tokio::time::timeout(Duration::from_secs(60), tunnel_stream.recv())
        .await
        .map_err(|_| ApiError::tunnel_timeout("Timed out waiting for host HTTP response headers."))?
        .ok_or_else(|| {
            ApiError::tunnel_unavailable(
                "tunnel_down",
                None,
                "Host tunnel closed before sending response.",
            )
        })?;

    match start_evt {
        InboundStreamEvent::HttpResponseStart {
            status,
            headers: res_headers,
            end_stream,
        } => {
            let status_code = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            let mut header_map = HeaderMap::new();
            for (k, v) in res_headers {
                if is_hop_by_hop_header(&k) {
                    continue;
                }
                if let (Ok(name), Ok(val)) = (
                    HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(&v),
                ) {
                    header_map.append(name, val);
                }
            }
            let body = if end_stream {
                tunnel_stream.finished_cleanly = true;
                Body::empty()
            } else {
                Body::from_stream(TunnelHttpResponseStream::new(tunnel_stream, false))
            };
            let mut response = Response::new(body);
            *response.status_mut() = status_code;
            *response.headers_mut() = header_map;
            Ok(response)
        }
        InboundStreamEvent::Reset { reason } => Err(ApiError::tunnel_unavailable(
            "origin_unreachable",
            None,
            format!("Host reset stream: {reason}"),
        )),
        _ => Err(ApiError::tunnel_unavailable(
            "invalid_response",
            None,
            "Unexpected tunnel frame awaiting HTTP response start.",
        )),
    }
}

/// Bridges an upgraded client `WebSocket` bidirectionally with an already-acknowledged `ActiveTunnelStream`.
pub async fn bridge_client_websocket_over_tunnel(
    mut client_ws: WebSocket,
    mut tunnel_stream: ActiveTunnelStream,
) {
    loop {
        tokio::select! {
            maybe_client = client_ws.recv() => {
                let Some(Ok(msg)) = maybe_client else {
                    tunnel_stream.send_ws_close(Some(1000), None).await;
                    break;
                };
                match msg {
                    AxumWsMessage::Text(text) => {
                        if tunnel_stream
                            .send_ws_frame(WsTunnelFrameKind::Text, text.as_bytes().to_vec())
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    AxumWsMessage::Binary(bin) => {
                        if tunnel_stream
                            .send_ws_frame(WsTunnelFrameKind::Binary, bin.to_vec())
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    AxumWsMessage::Ping(data) => {
                        if tunnel_stream
                            .send_ws_frame(WsTunnelFrameKind::Ping, data.to_vec())
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    AxumWsMessage::Pong(data) => {
                        if tunnel_stream
                            .send_ws_frame(WsTunnelFrameKind::Pong, data.to_vec())
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    AxumWsMessage::Close(close_opt) => {
                        let (code, reason) = match close_opt {
                            Some(cf) => (Some(cf.code), Some(cf.reason.to_string())),
                            None => (Some(1000), None),
                        };
                        tunnel_stream.send_ws_close(code, reason).await;
                        break;
                    }
                }
            }
            maybe_tunnel = tunnel_stream.recv() => {
                let Some(evt) = maybe_tunnel else {
                    let _ = client_ws.send(AxumWsMessage::Close(None)).await;
                    break;
                };
                match evt {
                    InboundStreamEvent::WsFrame { frame_kind, data } => {
                        let out_msg = match frame_kind {
                            WsTunnelFrameKind::Text => match String::from_utf8(data) {
                                Ok(s) => AxumWsMessage::Text(s.into()),
                                Err(e) => AxumWsMessage::Binary(Bytes::from(e.into_bytes())),
                            },
                            WsTunnelFrameKind::Binary => AxumWsMessage::Binary(Bytes::from(data)),
                            WsTunnelFrameKind::Ping => AxumWsMessage::Ping(Bytes::from(data)),
                            WsTunnelFrameKind::Pong => AxumWsMessage::Pong(Bytes::from(data)),
                        };
                        if client_ws.send(out_msg).await.is_err() {
                            break;
                        }
                    }
                    InboundStreamEvent::WsClose { code, reason } => {
                        let cf = code.map(|c| CloseFrame {
                            code: c,
                            reason: reason.unwrap_or_default().into(),
                        });
                        let _ = client_ws.send(AxumWsMessage::Close(cf)).await;
                        break;
                    }
                    InboundStreamEvent::Reset { .. } | InboundStreamEvent::TunnelClosed => {
                        let _ = client_ws.send(AxumWsMessage::Close(None)).await;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
}

pub fn is_hop_by_hop_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "sec-websocket-key"
            | "sec-websocket-version"
            | "sec-websocket-extensions"
            | "sec-websocket-accept"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    fn session() -> (Arc<TunnelSession>, mpsc::Receiver<TunnelFrame>) {
        let (outbound_tx, rx) = mpsc::channel(1);
        let (shutdown_tx, _) = mpsc::channel(1);
        let session = Arc::new(TunnelSession {
            environment_id: "test".into(),
            user_id: "test".into(),
            generation: 1,
            outbound_tx,
            shutdown_tx,
            next_stream_id: AtomicU32::new(1),
            streams: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        });
        (session, rx)
    }

    #[test]
    fn late_socket_upgrade_cannot_replace_a_newer_tunnel() {
        let hub = TunnelHub::new();
        let (mut current, _) = session();
        Arc::get_mut(&mut current).unwrap().generation = 2;
        assert!(hub.register(current.clone()));
        assert!(!hub.register(session().0));
        assert!(!current.is_closed());
        assert!(Arc::ptr_eq(&hub.get("test").unwrap(), &current));
    }

    #[tokio::test]
    async fn blocked_upload_does_not_stop_inbound_data_or_shutdown() {
        let (mut session, out) = session();
        let (shutdown, close) = mpsc::channel(1);
        Arc::get_mut(&mut session).unwrap().shutdown_tx = shutdown;
        let mut stream = session.open_stream().unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        let (started, mut sending) = mpsc::channel(1);
        let sink = futures::sink::unfold((), move |_, _| {
            started.try_send(()).unwrap();
            std::future::pending::<Result<(), ()>>()
        });
        let source = futures::stream::poll_fn(|cx| rx.poll_recv(cx));
        session
            .send_frame(TunnelFrame::Ping {
                seq: 1,
                sent_at_ms: 0,
            })
            .await
            .unwrap();
        let drive = session.drive_socket(sink, source, out, close);
        tokio::pin!(drive);
        tokio::select! {
            _ = &mut drive => panic!("socket closed before upload"),
            Some(()) = sending.recv() => {}
        }
        let response = TunnelFrame::HttpResponseStart {
            stream_id: stream.stream_id,
            status: 200,
            headers: vec![],
            end_stream: true,
        };
        tx.try_send(Ok(AxumWsMessage::Binary(response.encode_binary().into())))
            .unwrap();
        assert!(drive.as_mut().now_or_never().is_none());
        assert!(matches!(
            stream.recv().now_or_never(),
            Some(Some(InboundStreamEvent::HttpResponseStart {
                status: 200,
                ..
            }))
        ));
        session.close_all_streams();
        assert!(drive.as_mut().now_or_never().is_some());
    }

    #[tokio::test]
    async fn congested_outbox_preserves_body_and_window_credit() {
        let (session, mut out) = session();
        let stream = session.open_stream().unwrap();
        let id = stream.stream_id;
        let mut body = TunnelHttpResponseStream::new(stream, false);
        session.handle_inbound_frame(TunnelFrame::Ping {
            seq: 1,
            sent_at_ms: 0,
        });
        let delta = DEFAULT_INITIAL_STREAM_WINDOW / 2;
        for i in 1..=2 {
            session.handle_inbound_frame(TunnelFrame::HttpResponseBody {
                stream_id: id,
                data: vec![i; delta as usize / 2],
                end_stream: false,
            });
        }
        assert_eq!(body.next().await.unwrap().unwrap()[0], 1);
        // Cancel one poll while the return path is full.
        let chunk = body.next().now_or_never();
        assert!(matches!(
            out.try_recv(),
            Ok(TunnelFrame::Pong { seq: 1, .. })
        ));
        let delivered = chunk.unwrap_or_else(|| body.next().now_or_never().unwrap());
        assert_eq!(delivered.unwrap().unwrap()[0], 2);
        assert_eq!(
            out.try_recv().unwrap(),
            TunnelFrame::StreamWindowUpdate {
                stream_id: id,
                delta_bytes: delta,
            }
        );
        assert!(body.next().now_or_never().is_none());
        assert!(out.try_recv().is_err());
    }

    #[tokio::test]
    async fn stalled_legacy_download_resets_only_its_own_stream() {
        let (session, mut out) = session();
        let slow = session.open_stream().unwrap();
        let mut fast = session.open_stream().unwrap();
        for _ in 0..=256 {
            session.handle_inbound_frame(TunnelFrame::HttpResponseBody {
                stream_id: slow.stream_id,
                data: vec![0; 64 * 1024],
                end_stream: false,
            });
        }
        assert!(
            matches!(out.try_recv(), Ok(TunnelFrame::StreamReset { stream_id, .. }) if stream_id == slow.stream_id)
        );
        session.handle_inbound_frame(TunnelFrame::Ping {
            seq: 2,
            sent_at_ms: 0,
        });
        assert!(matches!(
            out.try_recv(),
            Ok(TunnelFrame::Pong { seq: 2, .. })
        ));
        session.handle_inbound_frame(TunnelFrame::WsFrame {
            stream_id: fast.stream_id,
            frame_kind: WsTunnelFrameKind::Text,
            data: vec![42],
        });
        assert!(
            matches!(fast.recv().await, Some(InboundStreamEvent::WsFrame {data, ..}) if data == [42])
        );
        let mut body = TunnelHttpResponseStream::new(slow, false);
        while let Some(chunk) = body.next().await {
            if chunk.is_err() {
                return;
            }
        }
        panic!("a truncated response must not be treated as complete");
    }
}
