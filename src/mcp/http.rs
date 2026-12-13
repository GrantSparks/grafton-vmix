//! Streamable HTTP for MCP clients that connect by URL.
//!
//! Serve [named switchers](VmixServer::from_switchers) on one URL. All
//! clients use the same names, independent of their HTTP session.
//!
//! ```no_run
//! use grafton_vmix::{Client, mcp::{Access, VmixServer, http::local_config}};
//! # async fn start(client: Client) -> std::io::Result<()> {
//! let listener = tokio::net::TcpListener::bind("127.0.0.1:9000").await?;
//! let config = local_config(listener.local_addr()?);
//! let service = VmixServer::new(client).access(Access::ReadOnly).http_service(config);
//! let app = axum::Router::new().route_service("/mcp", service);
//! axum::serve(listener, app).await
//! # }
//! ```

use std::{io, net::SocketAddr};

use axum::{
    http::{Method, StatusCode},
    response::Response,
};
use tokio::net::TcpListener;

use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

use super::VmixServer;

/// Configure rmcp for the actual address of a loopback listener. Requests
/// must name this address or localhost at its port. Browser origins, if
/// present, must match one of those HTTP origins. This provides no client
/// authentication. Bind the listener to a loopback address.
#[must_use]
pub fn local_config(address: SocketAddr) -> StreamableHttpServerConfig {
    let hosts = [address.to_string(), format!("localhost:{}", address.port())];
    let origins = hosts.each_ref().map(|host| format!("http://{host}"));
    StreamableHttpServerConfig::default()
        .with_json_response(true)
        .with_allowed_hosts(hosts)
        .with_allowed_origins(origins)
}

// rmcp finishes closing the legacy session before returning an empty 202.
// Some clients, including the Python SDK, expect 200 or 204 for a completed
// DELETE. Keep 202 for POST notifications and preserve all errors.
async fn session_closed(method: Method, mut response: Response) -> Response {
    if method == Method::DELETE && response.status() == StatusCode::ACCEPTED {
        *response.status_mut() = StatusCode::NO_CONTENT;
    }
    response
}

impl VmixServer {
    /// Serve Streamable HTTP at `/mcp` until `shutdown` completes.
    /// Local clients share the same switchers. This convenience server
    /// requires a loopback listener and provides no authentication.
    ///
    /// # Errors
    ///
    /// Returns an I/O error for a non-loopback listener or a failure to
    /// serve it. For other deployments use [`Self::http_service`] with
    /// your own application and access controls.
    pub async fn serve_local_http(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> io::Result<()> {
        let address = listener.local_addr()?;
        if !address.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a loopback listener is required",
            ));
        }
        let config = local_config(address);
        let cancel = config.cancellation_token.clone();
        let app = axum::Router::new()
            .route_service("/mcp", self.http_service(config))
            .layer(axum::middleware::map_response(session_closed));
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                shutdown.await;
                cancel.cancel();
            })
            .await
    }

    /// Build an rmcp Tower service backed by an in-memory session manager.
    /// MCP sessions share the vMix connection and access policy, each with
    /// its own resource subscriptions. Both request-scoped and legacy
    /// session-based clients can use the same URL.
    ///
    /// Use [`local_config`] on loopback. For a network deployment, configure
    /// allowed hosts and origins, protect the route with authentication and
    /// use TLS. The service itself does not authenticate callers.
    #[must_use]
    pub fn http_service(
        self,
        config: StreamableHttpServerConfig,
    ) -> StreamableHttpService<Self, LocalSessionManager> {
        StreamableHttpService::new(move || Ok(self.clone()), Default::default(), config)
    }
}
