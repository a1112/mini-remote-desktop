use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use mrd_application::ports::{
    TransportEnvelope, TransportLane, TransportMuxPort, TransportRouteKind, TransportSendOutcome,
};
use mrd_proto::SessionId;
use mrd_service::transports::{
    quic::QuicTransportMux, webrtc::ServiceWebRtcTransportHost, TransportMuxConfig,
};
use mrd_transport_api::webrtc::{PeerConnectionConfig, PeerConnectionRole};
use serde_json::{json, Value};

const QUIC_SCENARIO: &str = "transport.quic.loopback";
const WEBRTC_SCENARIO: &str = "transport.webrtc.loopback";
const CONTROL_BYTES: usize = 64;
const BULK_BYTES: usize = 64 * 1024;
const BULK_IN_FLIGHT: u64 = 32;
const WARMUP_ROUND_TRIPS: u64 = 20;
const MESSAGE_DEADLINE: Duration = Duration::from_secs(5);

type Mux = dyn TransportMuxPort;

fn skip_both(reason: &str) {
    println!();
    for scenario in [QUIC_SCENARIO, WEBRTC_SCENARIO] {
        println!("MRD_PERF_SKIP {scenario}: {reason}");
    }
}

fn sample_duration() -> Result<Duration> {
    let seconds = std::env::var("MRD_PERF_SAMPLE_SECS").unwrap_or_else(|_| "3".to_owned());
    let seconds: f64 = seconds.parse().context("parse MRD_PERF_SAMPLE_SECS")?;
    ensure!(
        (0.25..=120.0).contains(&seconds),
        "MRD_PERF_SAMPLE_SECS must be between 0.25 and 120"
    );
    Ok(Duration::from_secs_f64(seconds))
}

async fn send(
    mux: &Mux,
    session: &SessionId,
    lane: TransportLane,
    sequence: u64,
    payload_len: usize,
) -> Result<()> {
    let envelope = TransportEnvelope {
        session_id: session.clone(),
        lane,
        sequence,
        payload: vec![sequence as u8; payload_len],
        video: None,
    };
    let outcome = mux.send(envelope).await?;
    ensure!(
        outcome == TransportSendOutcome::Enqueued,
        "{lane:?} sequence {sequence} produced {outcome:?}"
    );
    Ok(())
}

async fn receive(
    mux: &Mux,
    session: &SessionId,
    lane: TransportLane,
    sequence: u64,
    payload_len: usize,
) -> Result<()> {
    let envelope = tokio::time::timeout(MESSAGE_DEADLINE, mux.recv(lane))
        .await
        .with_context(|| format!("{lane:?} sequence {sequence} timed out"))??
        .context("transport closed before the expected message")?;
    ensure!(
        envelope.session_id == *session
            && envelope.sequence == sequence
            && envelope.lane == lane
            && envelope.payload.len() == payload_len
            && envelope.payload.iter().all(|byte| *byte == sequence as u8),
        "unexpected {lane:?} payload at sequence {sequence}"
    );
    Ok(())
}

async fn round_trip(source: &Mux, target: &Mux, session: &SessionId, sequence: u64) -> Result<f64> {
    let lane = TransportLane::ControlReliable;
    let start = Instant::now();
    send(source, session, lane, sequence, CONTROL_BYTES).await?;
    receive(target, session, lane, sequence, CONTROL_BYTES).await?;
    send(target, session, lane, sequence, CONTROL_BYTES).await?;
    receive(source, session, lane, sequence, CONTROL_BYTES).await?;
    Ok(start.elapsed().as_secs_f64() * 1_000.0)
}

async fn bulk_batch(source: &Mux, target: &Mux, session: &SessionId, first: u64) -> Result<()> {
    let sequence_range = first..first + BULK_IN_FLIGHT;
    let send_batch = async {
        for sequence in sequence_range.clone() {
            send(source, session, TransportLane::Bulk, sequence, BULK_BYTES).await?;
        }
        Ok::<(), anyhow::Error>(())
    };
    let receive_batch = async {
        for sequence in sequence_range.clone() {
            receive(target, session, TransportLane::Bulk, sequence, BULK_BYTES).await?;
        }
        Ok::<(), anyhow::Error>(())
    };
    tokio::try_join!(send_batch, receive_batch)?;
    Ok(())
}

async fn connect_webrtc(
    session: &SessionId,
    left: &ServiceWebRtcTransportHost,
    right: &ServiceWebRtcTransportHost,
) -> Result<(Arc<Mux>, Arc<Mux>)> {
    let config = |role| PeerConnectionConfig {
        role,
        include_loopback_candidates: true,
        ..PeerConnectionConfig::default()
    };
    tokio::try_join!(
        left.open_session(session.clone(), config(PeerConnectionRole::Offerer)),
        right.open_session(session.clone(), config(PeerConnectionRole::Answerer)),
    )?;
    let offer = left.create_offer(session).await?;
    let answer = right.accept_offer(session, offer).await?;
    left.accept_answer(session, answer).await?;

    // Exchange candidates until both peers connect. The first candidate of
    // each peer can use a different IP family on a dual-stack machine.
    tokio::time::timeout(Duration::from_secs(15), async {
        let connected = async { tokio::try_join!(left.wait_connected(session), right.wait_connected(session)) };
        tokio::pin!(connected);
        loop {
            tokio::select! {
                result = &mut connected => {
                    result?;
                    break;
                }
                left_candidate = left.next_local_candidate(session) => {
                    right.add_ice_candidate(session, left_candidate?.context("left ICE candidate stream closed")?).await?;
                }
                right_candidate = right.next_local_candidate(session) => {
                    left.add_ice_candidate(session, right_candidate?.context("right ICE candidate stream closed")?).await?;
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    })
    .await
    .context("connect the two native WebRTC peers")??;

    Ok((
        left.transport_mux(session).await?,
        right.transport_mux(session).await?,
    ))
}

fn percentile(sorted: &[f64], fraction: f64) -> f64 {
    // Nearest rank from the observed round trips, with no interpolated samples.
    sorted[((fraction * sorted.len() as f64).ceil() as usize).saturating_sub(1)]
}

fn metric(name: &str, value: impl Into<Value>, unit: &str, direction: &str) -> Value {
    json!({"name": name, "value": value.into(), "unit": unit, "direction": direction})
}

async fn measure(
    scenario: &str,
    expected_route: TransportRouteKind,
    session: SessionId,
    left: &Mux,
    right: &Mux,
    duration: Duration,
    setup_ms: f64,
    setup_includes_initial_plugin_load: bool,
) -> Result<()> {
    for sequence in 0..WARMUP_ROUND_TRIPS {
        round_trip(left, right, &session, sequence).await?;
    }
    let left_before = left.route_snapshot().await;
    let right_before = right.route_snapshot().await;
    ensure!(
        left_before.kind == expected_route && right_before.kind == expected_route,
        "expected {expected_route:?}, got {:?}/{:?}",
        left_before.kind,
        right_before.kind
    );

    let latency_start = Instant::now();
    let mut samples = Vec::new();
    let mut sequence = WARMUP_ROUND_TRIPS;
    while latency_start.elapsed() < duration {
        samples.push(round_trip(left, right, &session, sequence).await?);
        sequence += 1;
    }
    let latency_elapsed = latency_start.elapsed();
    ensure!(!samples.is_empty(), "no control RTT samples for {scenario}");
    samples.sort_by(f64::total_cmp);

    // Warm the bulk lanes before the timed phase. Each batch is full-duplex
    // with a bounded application window and finishes after both peers receive.
    tokio::try_join!(
        bulk_batch(left, right, &session, 0),
        bulk_batch(right, left, &session, 0),
    )?;
    let left_bulk_before = left.route_snapshot().await;
    let right_bulk_before = right.route_snapshot().await;
    let bulk_start = Instant::now();
    let mut bulk_next = BULK_IN_FLIGHT;
    while bulk_start.elapsed() < duration {
        tokio::try_join!(
            bulk_batch(left, right, &session, bulk_next),
            bulk_batch(right, left, &session, bulk_next),
        )?;
        bulk_next += BULK_IN_FLIGHT;
    }
    let bulk_elapsed = bulk_start.elapsed();
    let left_after = left.route_snapshot().await;
    let right_after = right.route_snapshot().await;

    let messages_per_direction = bulk_next - BULK_IN_FLIGHT;
    let bytes = messages_per_direction * BULK_BYTES as u64;
    let bulk_mbps = bytes as f64 * 8.0 / 1_000_000.0 / bulk_elapsed.as_secs_f64();

    let mut attempts = 0u64;
    let mut received = 0u64;
    let mut dropped = 0u64;
    let mut backpressured = 0u64;
    let mut route_errors = 0u64;
    for (latency_before, bulk_before, after) in [
        (left_before, left_bulk_before, left_after),
        (right_before, right_bulk_before, right_after),
    ] {
        route_errors += u64::from(after.closed || after.last_error.is_some());
        for (lane, before) in [
            (TransportLane::ControlReliable, &latency_before),
            (TransportLane::Bulk, &bulk_before),
        ] {
            let before = before.lane(lane);
            let after = after.lane(lane);
            attempts += (after.sent - before.sent) + (after.backpressured - before.backpressured);
            received += after.received - before.received;
            dropped += after.dropped - before.dropped;
            backpressured += after.backpressured - before.backpressured;
        }
    }

    let row = json!({
        "scenario": scenario,
        "metrics": [
            metric("connection_setup", setup_ms, "ms", "lower"),
            metric("control_rtt_p50", percentile(&samples, 0.50), "ms", "lower"),
            metric("control_rtt_p95", percentile(&samples, 0.95), "ms", "lower"),
            metric("control_rtt_p99", percentile(&samples, 0.99), "ms", "lower"),
            metric("bulk_duplex_payload_goodput", bulk_mbps * 2.0, "Mbps", "higher"),
            metric("bulk_payload_goodput_per_direction", bulk_mbps, "Mbps", "higher"),
            metric("transport_attempted", attempts, "messages", "higher"),
            metric("transport_received", received, "messages", "higher"),
            metric("transport_dropped", dropped, "messages", "lower"),
            metric("transport_backpressured", backpressured, "messages", "lower"),
            metric("transport_route_errors", route_errors, "errors", "lower")
        ],
        "context": {
            "route": format!("{expected_route:?}"),
            "signed_backend": "transport",
            "control_payload_bytes": CONTROL_BYTES,
            "control_round_trips": samples.len(),
            "control_sample_secs": latency_elapsed.as_secs_f64(),
            "bulk_payload_bytes": BULK_BYTES,
            "bulk_in_flight_per_direction": BULK_IN_FLIGHT,
            "receiver_payload_validation": "full_bytes",
            "bulk_messages_per_direction": messages_per_direction,
            "bulk_sample_secs": bulk_elapsed.as_secs_f64(),
            "setup_includes_initial_plugin_load": setup_includes_initial_plugin_load,
            "debug_assertions": cfg!(debug_assertions)
        }
    });
    println!("\nMRD_PERF_RESULT {row}");
    ensure!(
        attempts == received
            && received == 2 * (samples.len() as u64 + messages_per_direction)
            && dropped == 0
            && backpressured == 0
            && route_errors == 0,
        "measured reliable traffic did not finish intact for {scenario}"
    );
    tokio::try_join!(left.close(), right.close())?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "benchmark requires a prepared signed profile and MRD_PERF=1"]
async fn signed_transport_loopback_performance() -> Result<()> {
    if std::env::var("MRD_PERF").as_deref() != Ok("1") {
        skip_both("set MRD_PERF=1");
        return Ok(());
    }
    let executable = std::env::current_exe()?;
    let mut profile = executable
        .parent()
        .context("expected Cargo profile directory")?;
    if profile.ends_with("deps") {
        profile = profile
            .parent()
            .context("expected Cargo profile directory")?;
    }
    if !profile.join("mrd-official.pub").is_file()
        || !profile.join("mrd-plugins/active.json").is_file()
    {
        skip_both("signed transport catalogue has not been prepared for this Cargo profile");
        return Ok(());
    }
    let kernel = mrd_kernel::installed_kernel()?;
    if !kernel.descriptors().any(|entry| entry.id == "transport") {
        skip_both("the signed catalogue has no transport image");
        return Ok(());
    }
    let duration = sample_duration()?;
    let config = TransportMuxConfig::default();

    let session = SessionId("perf-quic-loopback".into());
    let start = Instant::now();
    let (left, right) = QuicTransportMux::loopback(session.clone(), config).await?;
    let setup_ms = start.elapsed().as_secs_f64() * 1_000.0;
    measure(
        QUIC_SCENARIO,
        TransportRouteKind::QuicLan,
        session,
        &left,
        &right,
        duration,
        setup_ms,
        true,
    )
    .await?;

    let session = SessionId("perf-webrtc-loopback".into());
    let left_host = ServiceWebRtcTransportHost::new();
    let right_host = ServiceWebRtcTransportHost::new();
    let start = Instant::now();
    let (left, right) = connect_webrtc(&session, &left_host, &right_host).await?;
    let setup_ms = start.elapsed().as_secs_f64() * 1_000.0;
    measure(
        WEBRTC_SCENARIO,
        TransportRouteKind::WebRtcDirect,
        session,
        left.as_ref(),
        right.as_ref(),
        duration,
        setup_ms,
        false,
    )
    .await
}
