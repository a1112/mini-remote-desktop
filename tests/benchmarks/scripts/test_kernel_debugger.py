import unittest

import debug_kernel as debugger
import run_kernel_performance as runner


class KernelDebuggerTest(unittest.TestCase):
    def test_pipeline_flags_low_fps_and_separates_receiver_wait_from_processing(self):
        sample = {
            "case": "session.lan.native.1080p60", "scenario": "session.lan.native", "status": "measured",
            "context": {"actual": {"width": 1670, "height": 1080, "fps": 60, "codec": "h264",
                                   "decoder": "videotoolbox", "transport_mux": True},
                        "stage_sample_counts": {"sender.encode": 23, "receiver.read": 22}},
            "metrics": [{"name": name, "unit": unit, "value": value, "direction": "neutral"}
                        for name, unit, value in [("decoded_fps", "fps", 55), ("sender.encode.p95", "ms", 4),
                                                 ("receiver.read.p95", "ms", 20)]],
        }
        report = {"metadata": {"host": {"model": "Air", "cpu": "Apple"}, "options": {"profile": "release"}},
                  "samples": [sample], "summary": runner.aggregate([sample])}
        output, measured = debugger.summarize(report, "session")
        self.assertTrue(measured)
        self.assertIn("1670×1080 @60 FPS", output)
        self.assertIn("`sender.encode` 的 P95 最高", output)
        self.assertIn("`receiver.read` 含等待下一帧", output)
        self.assertIn("`component transport`", output)
        self.assertIn("最低 55 FPS", output)
        self.assertIn("| 23 |", output)

    def test_component_fails_to_find_a_sample_for_unmeasured_capability(self):
        report = {"metadata": {"host": {}, "options": {}}, "samples": [
            {"case": "codec", "status": "failed", "reason": "fixtures missing"},
            {"case": "capture", "status": "measured"},
        ], "summary": []}
        output, measured = debugger.summarize(report, "codec")
        self.assertFalse(measured)
        self.assertIn("fixtures missing", output)
        self.assertIn("已测 0 · 跳过 0 · 失败 1", output)


if __name__ == "__main__":
    unittest.main()
