use crate::runtime::{runtime, RuntimeContext};
use bytes::Bytes;
use mrd_transport_api::{quic::*, TransportFuture};
use mrd_transport_quic_quinn as quinn;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::runtime::Runtime;

pub fn prepare() -> QuicResult<QuinnPreparedServer> {
    let runtime = runtime().map_err(QuinnTransportError::Message)?;
    let inner = runtime.run(quinn::QuinnPreparedServer::generate)?;
    Ok(QuinnPreparedServer::from_backend(Box::new(Prepared {
        runtime,
        inner,
    })))
}
pub fn connect<'a>(
    bind_addr: &'a str,
    bootstrap: &'a QuinnServerBootstrap,
) -> TransportFuture<'a, QuicResult<QuinnDatagramEndpoint>> {
    Box::pin(async move {
        let runtime = runtime().map_err(QuinnTransportError::Message)?;
        let endpoint = runtime
            .wrap(quinn::QuinnDatagramEndpoint::connect_client(
                bind_addr, bootstrap,
            ))
            .await?;
        Ok(wrap_endpoint(runtime, endpoint))
    })
}
struct Prepared {
    runtime: &'static Runtime,
    inner: quinn::QuinnPreparedServer,
}
impl PreparedServer for Prepared {
    fn certificate_der(&self) -> &[u8] {
        self.inner.certificate_der()
    }
    fn bind(
        self: Box<Self>,
        bind_addr: &str,
    ) -> TransportFuture<'_, QuicResult<(QuinnServerListener, QuinnServerBootstrap)>> {
        let Prepared { runtime, inner } = *self;
        runtime.wrap(async move {
            let (listener, bootstrap) = inner.bind(bind_addr).await?;
            let listener = QuinnServerListener::from_backend(Box::new(Listener {
                runtime,
                inner: listener,
            }));
            Ok((listener, bootstrap))
        })
    }
}
struct Listener {
    runtime: &'static Runtime,
    inner: quinn::QuinnServerListener,
}
impl ServerListener for Listener {
    fn local_addr(&self) -> SocketAddr {
        self.inner.local_addr()
    }
    fn accept(
        self: Box<Self>,
        expected_ip: Option<IpAddr>,
    ) -> TransportFuture<'static, QuicResult<QuinnDatagramEndpoint>> {
        let Listener { runtime, inner } = *self;
        runtime.wrap(async move {
            let endpoint = match expected_ip {
                Some(ip) => inner.accept_from(ip).await?,
                None => inner.accept().await?,
            };
            Ok(wrap_endpoint(runtime, endpoint))
        })
    }
}
fn wrap_endpoint(
    runtime: &'static Runtime,
    inner: quinn::QuinnDatagramEndpoint,
) -> QuinnDatagramEndpoint {
    QuinnDatagramEndpoint::from_backend(Arc::new(Endpoint { runtime, inner }))
}
struct Endpoint {
    runtime: &'static Runtime,
    inner: quinn::QuinnDatagramEndpoint,
}
impl DatagramEndpoint for Endpoint {
    fn metadata(&self) -> &QuicTransportMetadata {
        self.runtime.run(|| self.inner.metadata())
    }

    fn max_datagram_size(&self) -> Option<usize> {
        self.runtime.run(|| self.inner.max_datagram_size())
    }

    fn send_datagram(&self, payload: Bytes) -> QuicResult<()> {
        self.runtime.run(|| self.inner.send_datagram(payload))
    }

    fn close_immediately(&self, reason: &[u8]) -> () {
        self.runtime.run(|| self.inner.close_immediately(reason))
    }

    fn send_datagram_wait<'a>(&'a self, payload: Bytes) -> TransportFuture<'a, QuicResult<()>> {
        self.runtime.wrap(self.inner.send_datagram_wait(payload))
    }

    fn read_datagram<'a>(&'a self) -> TransportFuture<'a, QuicResult<Bytes>> {
        self.runtime.wrap(self.inner.read_datagram())
    }

    fn send_reliable_message<'a>(&'a self, payload: Bytes) -> TransportFuture<'a, QuicResult<()>> {
        self.runtime.wrap(self.inner.send_reliable_message(payload))
    }

    fn read_reliable_message<'a>(
        &'a self,
        max_len: usize,
    ) -> TransportFuture<'a, QuicResult<Bytes>> {
        self.runtime.wrap(self.inner.read_reliable_message(max_len))
    }

    fn read_reliable_message_with_stream_id<'a>(
        &'a self,
        max_len: usize,
    ) -> TransportFuture<'a, QuicResult<(u64, Bytes)>> {
        self.runtime
            .wrap(self.inner.read_reliable_message_with_stream_id(max_len))
    }

    fn send_reliable_message_persistent<'a>(
        &'a self,
        payload: Bytes,
    ) -> TransportFuture<'a, QuicResult<()>> {
        self.runtime
            .wrap(self.inner.send_reliable_message_persistent(payload))
    }

    fn read_reliable_message_persistent<'a>(
        &'a self,
        max_len: usize,
    ) -> TransportFuture<'a, QuicResult<Bytes>> {
        self.runtime
            .wrap(self.inner.read_reliable_message_persistent(max_len))
    }

    fn read_reliable_message_persistent_with_timeout<'a>(
        &'a self,
        max_len: usize,
        read_timeout: Duration,
    ) -> TransportFuture<'a, QuicResult<Bytes>> {
        self.runtime.wrap(
            self.inner
                .read_reliable_message_persistent_with_timeout(max_len, read_timeout),
        )
    }

    fn send_reliable_lane_message<'a>(
        &'a self,
        lane: QuinnReliableLane,
        payload: Bytes,
    ) -> TransportFuture<'a, QuicResult<()>> {
        self.runtime
            .wrap(self.inner.send_reliable_lane_message(lane, payload))
    }

    fn read_reliable_lane_message<'a>(
        &'a self,
        lane: QuinnReliableLane,
        max_len: usize,
    ) -> TransportFuture<'a, QuicResult<Bytes>> {
        self.runtime
            .wrap(self.inner.read_reliable_lane_message(lane, max_len))
    }
}
