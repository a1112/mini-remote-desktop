//! Per-source-frame timings. Keep allocations and serialization outside the measured loop.
use super::{link::Counters, Mode};
use serde_json::{json, Value};
use std::time::Instant;

pub struct Frame {
    pub pts_us: u64,
    pub due: Instant,
    pub capture: Instant,
    pub encode_start: Instant,
    pub encoded: Instant,
    pub delivery: Option<Delivery>,
}

pub struct Delivery {
    pub mode: Mode,
    pub key: bool,
    pub codec_bytes: usize,
    pub message_bytes: usize,
    pub arrived: Instant,
    pub decode_start: Instant,
    pub decoded: Option<Instant>,
    pub link_counts: Option<(Counters, Counters)>,
}

impl Frame {
    pub fn record(&self) -> Value {
        let offset = |when: Instant| when.saturating_duration_since(self.due).as_nanos() as u64;
        let delivery = self.delivery.as_ref().map(|d| {
            let link = d.link_counts.map(|(before, after)| {
                json!({"bytes":after.bytes-before.bytes, "service_ns":after.service_ns-before.service_ns})
            });
            json!({"mode":format!("{:?}", d.mode), "key":d.key,
                "codec_bytes":d.codec_bytes, "message_bytes":d.message_bytes,
                "arrived_ns":offset(d.arrived), "decode_start_ns":offset(d.decode_start),
                "decoded_ns":d.decoded.map(offset), "forward_link":link})
        });
        json!({"source_pts_us":self.pts_us, "capture_ns":offset(self.capture),
            "encode_start_ns":offset(self.encode_start), "encoded_ns":offset(self.encoded), "delivery":delivery})
    }
}
