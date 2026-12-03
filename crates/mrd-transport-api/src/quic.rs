//! Host-side QUIC handles. The backend owns listener and connection objects.
pub use crate::quic_wire::*;
use crate::{backend, TransportFuture};
use bytes::Bytes;
use mrd_kernel::BackendSource;
use std::{
    fmt,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

pub type QuicResult<T> = Result<T, QuinnTransportError>;

pub trait PreparedServer: Send + Sync {
    fn certificate_der(&self) -> &[u8];
    fn bind(
        self: Box<Self>,
        bind_addr: &str,
    ) -> TransportFuture<'_, QuicResult<(QuinnServerListener, QuinnServerBootstrap)>>;
}
pub trait ServerListener: Send + Sync {
    fn local_addr(&self) -> SocketAddr;
    fn accept(
        self: Box<Self>,
        expected_ip: Option<IpAddr>,
    ) -> TransportFuture<'static, QuicResult<QuinnDatagramEndpoint>>;
}
pub trait DatagramEndpoint: Send + Sync {
    fn metadata(&self) -> &QuicTransportMetadata;
    fn max_datagram_size(&self) -> Option<usize>;
    fn send_datagram(&self, payload: Bytes) -> QuicResult<()>;
    fn close_immediately(&self, reason: &[u8]) -> ();
    fn send_datagram_wait<'a>(&'a self, payload: Bytes) -> TransportFuture<'a, QuicResult<()>>;
    fn read_datagram<'a>(&'a self) -> TransportFuture<'a, QuicResult<Bytes>>;
    fn send_reliable_message<'a>(&'a self, payload: Bytes) -> TransportFuture<'a, QuicResult<()>>;
    fn read_reliable_message<'a>(
        &'a self,
        max_len: usize,
    ) -> TransportFuture<'a, QuicResult<Bytes>>;
    fn read_reliable_message_with_stream_id<'a>(
        &'a self,
        max_len: usize,
    ) -> TransportFuture<'a, QuicResult<(u64, Bytes)>>;
    fn send_reliable_message_persistent<'a>(
        &'a self,
        payload: Bytes,
    ) -> TransportFuture<'a, QuicResult<()>>;
    fn read_reliable_message_persistent<'a>(
        &'a self,
        max_len: usize,
    ) -> TransportFuture<'a, QuicResult<Bytes>>;
    fn read_reliable_message_persistent_with_timeout<'a>(
        &'a self,
        max_len: usize,
        read_timeout: Duration,
    ) -> TransportFuture<'a, QuicResult<Bytes>>;
    fn send_reliable_lane_message<'a>(
        &'a self,
        lane: QuinnReliableLane,
        payload: Bytes,
    ) -> TransportFuture<'a, QuicResult<()>>;
    fn read_reliable_lane_message<'a>(
        &'a self,
        lane: QuinnReliableLane,
        max_len: usize,
    ) -> TransportFuture<'a, QuicResult<Bytes>>;
}
pub struct QuinnPreparedServer(Box<dyn PreparedServer>);
impl QuinnPreparedServer {
    pub fn from_backend(server: Box<dyn PreparedServer>) -> Self {
        Self(server)
    }
    pub fn generate() -> QuicResult<Self> {
        Self::generate_with(&BackendSource::Installed)
    }
    pub fn generate_with(source: &BackendSource) -> QuicResult<Self> {
        (backend(source).map_err(backend_error)?.quic_prepare)()
    }
    pub fn certificate_der(&self) -> &[u8] {
        self.0.certificate_der()
    }
    pub fn certificate_fingerprint_sha256(&self) -> [u8; 32] {
        certificate_fingerprint_sha256(self.certificate_der())
    }
    pub async fn bind(
        self,
        bind_addr: &str,
    ) -> QuicResult<(QuinnServerListener, QuinnServerBootstrap)> {
        self.0.bind(bind_addr).await
    }
}
pub struct QuinnServerListener(Box<dyn ServerListener>);
impl QuinnServerListener {
    pub fn from_backend(listener: Box<dyn ServerListener>) -> Self {
        Self(listener)
    }
    pub fn local_addr(&self) -> SocketAddr {
        self.0.local_addr()
    }
    pub async fn bind(bind_addr: &str) -> QuicResult<(Self, QuinnServerBootstrap)> {
        QuinnPreparedServer::generate()?.bind(bind_addr).await
    }
    pub async fn accept(self) -> QuicResult<QuinnDatagramEndpoint> {
        self.0.accept(None).await
    }
    pub async fn accept_from(self, expected_peer_ip: IpAddr) -> QuicResult<QuinnDatagramEndpoint> {
        self.0.accept(Some(expected_peer_ip)).await
    }
}

#[derive(Clone)]
pub struct QuinnDatagramEndpoint(Arc<dyn DatagramEndpoint>);
impl fmt::Debug for QuinnDatagramEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("QuinnDatagramEndpoint")
            .field(&self.metadata())
            .finish()
    }
}
impl QuinnDatagramEndpoint {
    pub fn from_backend(endpoint: Arc<dyn DatagramEndpoint>) -> Self {
        Self(endpoint)
    }
    pub async fn connect_client(
        bind_addr: &str,
        bootstrap: &QuinnServerBootstrap,
    ) -> QuicResult<Self> {
        Self::connect_with(&BackendSource::Installed, bind_addr, bootstrap).await
    }
    pub async fn connect_with(
        source: &BackendSource,
        bind_addr: &str,
        bootstrap: &QuinnServerBootstrap,
    ) -> QuicResult<Self> {
        (backend(source).map_err(backend_error)?.quic_connect)(bind_addr, bootstrap).await
    }
    pub fn metadata(&self) -> &QuicTransportMetadata {
        self.0.metadata()
    }

    pub fn max_datagram_size(&self) -> Option<usize> {
        self.0.max_datagram_size()
    }

    pub fn send_datagram(&self, payload: Bytes) -> QuicResult<()> {
        self.0.send_datagram(payload)
    }

    pub fn close_immediately(&self, reason: &[u8]) -> () {
        self.0.close_immediately(reason)
    }

    pub async fn send_datagram_wait(&self, payload: Bytes) -> QuicResult<()> {
        self.0.send_datagram_wait(payload).await
    }

    pub async fn read_datagram(&self) -> QuicResult<Bytes> {
        self.0.read_datagram().await
    }

    pub async fn send_reliable_message(&self, payload: Bytes) -> QuicResult<()> {
        self.0.send_reliable_message(payload).await
    }

    pub async fn read_reliable_message(&self, max_len: usize) -> QuicResult<Bytes> {
        self.0.read_reliable_message(max_len).await
    }

    pub async fn read_reliable_message_with_stream_id(
        &self,
        max_len: usize,
    ) -> QuicResult<(u64, Bytes)> {
        self.0.read_reliable_message_with_stream_id(max_len).await
    }

    pub async fn send_reliable_message_persistent(&self, payload: Bytes) -> QuicResult<()> {
        self.0.send_reliable_message_persistent(payload).await
    }

    pub async fn read_reliable_message_persistent(&self, max_len: usize) -> QuicResult<Bytes> {
        self.0.read_reliable_message_persistent(max_len).await
    }

    pub async fn read_reliable_message_persistent_with_timeout(
        &self,
        max_len: usize,
        read_timeout: Duration,
    ) -> QuicResult<Bytes> {
        self.0
            .read_reliable_message_persistent_with_timeout(max_len, read_timeout)
            .await
    }

    pub async fn send_reliable_lane_message(
        &self,
        lane: QuinnReliableLane,
        payload: Bytes,
    ) -> QuicResult<()> {
        self.0.send_reliable_lane_message(lane, payload).await
    }

    pub async fn read_reliable_lane_message(
        &self,
        lane: QuinnReliableLane,
        max_len: usize,
    ) -> QuicResult<Bytes> {
        self.0.read_reliable_lane_message(lane, max_len).await
    }
}
pub struct QuinnDatagramPair {
    pub client: QuinnDatagramEndpoint,
    pub server: QuinnDatagramEndpoint,
}
impl QuinnDatagramPair {
    pub async fn loopback() -> QuicResult<Self> {
        let (listener, bootstrap) = QuinnServerListener::bind("127.0.0.1:0").await?;
        let (server, client) = tokio::try_join!(
            listener.accept(),
            QuinnDatagramEndpoint::connect_client("127.0.0.1:0", &bootstrap),
        )?;
        Ok(Self { client, server })
    }
}
fn backend_error(error: anyhow::Error) -> QuinnTransportError {
    QuinnTransportError::Message(format!("QUIC backend unavailable: {error:#}"))
}
