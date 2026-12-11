//! An opt-in bottleneck on this probe's ephemeral, certificate-pinned UDP flow.
use super::Result;
use mrd_transport_quic_quinn::{QuinnDatagramEndpoint, QuinnDatagramPair, QuinnServerListener};
use std::{
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, task::JoinHandle};

#[derive(Default, Clone, Copy)]
pub struct Counters {
    pub bytes: u64,
    pub packets: u64,
    pub serialization_ns: u64,
    pub service_ns: u64,
}

pub struct ForwardLink {
    counters: Arc<Mutex<Counters>>,
    worker: JoinHandle<io::Result<()>>,
}

impl Drop for ForwardLink {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

impl ForwardLink {
    pub async fn connect(kbps: u32) -> Result<(QuinnDatagramPair, Self)> {
        if kbps == 0 {
            return Err("link capacity must be positive".into());
        }
        let (server_listener, mut bootstrap) = QuinnServerListener::bind("127.0.0.1:0").await?;
        let front = UdpSocket::bind("127.0.0.1:0").await?;
        let back = UdpSocket::bind("127.0.0.1:0").await?;
        back.connect(bootstrap.listen_addr).await?;
        bootstrap.listen_addr = front.local_addr()?;
        let counters = Arc::new(Mutex::new(Counters::default()));
        let worker = tokio::spawn(forward(front, back, kbps, Arc::clone(&counters)));
        let link = Self { counters, worker };
        let (client, server) = tokio::time::timeout(Duration::from_secs(8), async {
            tokio::try_join!(
                QuinnDatagramEndpoint::connect_client("127.0.0.1:0", &bootstrap),
                server_listener.accept()
            )
        })
        .await??;
        Ok((QuinnDatagramPair { client, server }, link))
    }
    pub fn counters(&self) -> Result<Counters> {
        if self.worker.is_finished() {
            return Err("local UDP link stopped".into());
        }
        Ok(*self.counters.lock().expect("single counter writer"))
    }
}

async fn forward(
    front: UdpSocket,
    back: UdpSocket,
    kbps: u32,
    counters: Arc<Mutex<Counters>>,
) -> io::Result<()> {
    // Pin the return socket to the first local QUIC client, without consuming its handshake.
    let (_, peer) = front.peek_from(&mut [0; 1]).await?;
    if !peer.ip().is_loopback() {
        return Err(io::Error::other("expected loopback client"));
    }
    front.connect(peer).await?;
    let media = async {
        let mut packet = vec![0; 65_535];
        loop {
            let size = front.recv(&mut packet).await?;
            let serialization_ns = (size as u64 * 8_000_000).div_ceil(u64::from(kbps));
            let start = Instant::now();
            tokio::time::sleep(Duration::from_nanos(serialization_ns)).await;
            if back.send(&packet[..size]).await? != size {
                return Err(io::Error::other("partial UDP send"));
            }
            let mut counts = counters.lock().expect("single counter writer");
            counts.bytes += size as u64;
            counts.packets += 1;
            counts.serialization_ns += serialization_ns;
            counts.service_ns += start.elapsed().as_nanos() as u64;
        }
    };
    let acknowledgements = async {
        let mut packet = vec![0; 65_535];
        loop {
            let size = back.recv(&mut packet).await?;
            if front.send(&packet[..size]).await? != size {
                return Err(io::Error::other("partial UDP return"));
            }
        }
    };
    tokio::select! {result=media=>result, result=acknowledgements=>result}
}
