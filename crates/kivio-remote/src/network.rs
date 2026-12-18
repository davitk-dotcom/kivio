//! Outbound HTTP/WebSocket transport hook so `kivio-remote` honors the host's
//! app-wide `network_proxy` configuration without coupling to `src-tauri`.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::{
    handshake::client::Response as WsResponse, http::Request as WsRequest, Error as WsError,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub type ProxiedWsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub type BoxWsConnectFuture =
    Pin<Box<dyn Future<Output = Result<(ProxiedWsStream, WsResponse), WsError>> + Send>>;

pub trait OutboundNetwork: Send + Sync + 'static {
    fn http_client_builder(&self) -> reqwest::ClientBuilder;
    fn connect_websocket(&self, request: WsRequest<()>) -> BoxWsConnectFuture;
}

static OUTBOUND: OnceLock<Arc<dyn OutboundNetwork>> = OnceLock::new();

/// Installs the process-wide outbound network hook (first writer wins).
pub fn install_outbound_network(network: Arc<dyn OutboundNetwork>) {
    let _ = OUTBOUND.set(network);
}

pub fn http_client_builder() -> reqwest::ClientBuilder {
    if let Some(network) = OUTBOUND.get() {
        network.http_client_builder()
    } else {
        reqwest::Client::builder()
    }
}

pub async fn connect_websocket(
    request: WsRequest<()>,
) -> Result<(ProxiedWsStream, WsResponse), WsError> {
    if let Some(network) = OUTBOUND.get() {
        network.connect_websocket(request).await
    } else {
        tokio_tungstenite::connect_async(request).await
    }
}
