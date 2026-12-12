// Limit periodic IDRs on a quiet desktop. Explicit recovery requests still go
// directly to OpenH264. A busy desktop keeps the usual one-second interval.
const QUIET_REFRESH_SECONDS: u32 = 4;
const QUIET_DELTA_BPS: u32 = 512_000;

pub(super) struct DesktopRefresh {
    last_idr: Option<(u64, u64)>,
    quiet_bytes: usize,
    budget_bytes: usize,
    quiet_frames: u32,
    within_budget_frames: u32,
    fps: u32,
}

impl DesktopRefresh {
    pub(super) fn new(fps: u32, bitrate: u32) -> Self {
        let frame_budget = |bps: u32| (bps / 8 / fps) as usize;
        Self {
            last_idr: None,
            quiet_bytes: frame_budget(QUIET_DELTA_BPS.min(bitrate / 4)),
            budget_bytes: frame_budget(bitrate),
            quiet_frames: 0,
            within_budget_frames: 0,
            fps,
        }
    }

    pub(super) fn max_frames(&self) -> u32 {
        self.fps * QUIET_REFRESH_SECONDS
    }

    pub(super) fn keyframe_due(&self, frame_index: u64, timestamp_us: u64) -> bool {
        let seconds = u64::from(self.seconds());
        self.last_idr.is_none_or(|(last_index, last_time)| {
            frame_index.saturating_sub(last_index) >= u64::from(self.fps) * seconds
                || timestamp_us.saturating_sub(last_time) >= 1_000_000 * seconds
        })
    }

    pub(super) fn record(
        &mut self,
        frame_index: u64,
        timestamp_us: u64,
        unit: Option<&mrd_pipeline_core::EncodedAccessUnit>,
    ) {
        match unit {
            Some(unit) if unit.is_keyframe => self.last_idr = Some((frame_index, timestamp_us)),
            Some(unit) => self.observe_delta(unit.bytes.len()),
            None => self.observe_delta(0),
        }
    }

    fn observe_delta(&mut self, bytes: usize) {
        // A skipped output can mean rate-control pressure. Shorten the refresh
        // immediately and require half a second of small deltas to lengthen it.
        self.quiet_frames = if (1..=self.quiet_bytes).contains(&bytes) {
            self.quiet_frames.saturating_add(1)
        } else {
            0
        };
        self.within_budget_frames = if (1..=self.budget_bytes).contains(&bytes) {
            self.within_budget_frames.saturating_add(1)
        } else {
            0
        };
    }

    fn seconds(&self) -> u32 {
        if self.quiet_frames >= self.fps.div_ceil(2) {
            QUIET_REFRESH_SECONDS
        } else if self.within_budget_frames >= self.fps.div_ceil(2) {
            2
        } else {
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predictive_frame_sizes_change_recovery_cadence() {
        let mut policy = DesktopRefresh::new(30, 8_000_000);
        for _ in 0..14 {
            policy.observe_delta(100);
            assert_eq!(policy.seconds(), 1);
        }
        policy.observe_delta(100);
        assert_eq!(policy.seconds(), 4);
        policy.observe_delta(8_000);
        assert_eq!(policy.seconds(), 2);
        policy.observe_delta(40_000);
        assert_eq!(policy.seconds(), 1);
        for _ in 0..15 {
            policy.observe_delta(8_000);
        }
        assert_eq!(policy.seconds(), 2);
        policy.observe_delta(0);
        assert_eq!(policy.seconds(), 1);
    }
}
