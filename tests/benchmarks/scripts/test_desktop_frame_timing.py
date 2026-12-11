import copy
import unittest

import desktop_frame_timing as trace


class FrameTraceTests(unittest.TestCase):
    def setUp(self):
        # At 30 Hz, source frame 2 has a 33,334 µs interval instead of 33,333 µs.
        self.rows = []
        for i in range(3):
            packet = dict(mode="Desktop", key=i == 0, codec_bytes=8, message_bytes=12,
                          arrived_ns=20_000_000, decode_start_ns=21_000_000,
                          decoded_ns=33_333_500, forward_link=dict(bytes=32, service_ns=3_000_000))
            self.rows.append(dict(source_pts_us=i * 1_000_000 // 30, capture_ns=1,
                                  encode_start_ns=1_000_000, encoded_ns=3_000_000,
                                  delivery=None if i == 1 else packet))
        self.trace = dict(version=1, frames=self.rows)
        self.context = dict(frame_count=3, target_pace_hz=30, mode_changes=[dict(source_frame=0, mode="Desktop")],
                            forward_link=dict(forwarded_udp_bytes=70, actual_service_ns=7_000_000))
        self.metrics = dict(encoded_frames=2, received_frames=2, decoded_frames=2,
                            on_time_frames=1, keyframes=1, codec_bytes=16)
        for k, delay in [("encode", 2), ("transport", 17), ("decode", 12.3335), ("scheduled_to_decode", 33.3335)]:
            self.metrics.update({f"{k}_p{p}": delay for p in (50, 95, 99)})

    def test_deadline_rounding_skipped_inputs_and_observed_link(self):
        trace.validate(self.trace, self.metrics, self.context)
        self.assertEqual(trace.late_ranges(self.rows, 30), [[0, 0]])
        altered = copy.deepcopy(self.trace)
        altered["frames"][0]["delivery"]["forward_link"]["bytes"] += 30
        with self.assertRaisesRegex(ValueError, "UDP counters"):
            trace.validate(altered, self.metrics, self.context)

    def test_stages_counts_and_percentiles_must_match_the_same_trial(self):
        for key, val in [("encoded_frames", 3), ("on_time_frames", 2), ("decode_p95", 10)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                trace.validate(self.trace, {**self.metrics, key: val}, self.context)
        self.rows[0]["delivery"]["arrived_ns"] = 1
        with self.assertRaisesRegex(ValueError, "receiver timestamp"):
            trace.validate(self.trace, self.metrics, self.context)
