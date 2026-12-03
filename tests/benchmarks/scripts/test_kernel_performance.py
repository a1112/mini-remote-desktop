import copy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import run_kernel_performance as runner


def result(scenario="capture.macos.synthetic.1080p", value=3.0):
    return {"scenario": scenario,
            "context": {"height": 1080, "width": 1920},
            "metrics": [{"name": "latency_p95", "value": value, "unit": "ms", "direction": "lower"}]}


class BenchmarkReportTest(unittest.TestCase):
    def test_accepts_first_line_after_libtest_header_and_explicit_skip(self):
        row = result()
        raw = f"test signed_capture ... {runner.PREFIX}{json.dumps(row)}\n"
        raw += f"{runner.SKIP_PREFIX}audio.macos.native: no output device\n"
        measured, skipped = runner.parse_output(raw, (row["scenario"], "audio.macos.native"))
        self.assertEqual(measured[row["scenario"]]["metrics"][0]["value"], 3.0)
        self.assertEqual(skipped, {"audio.macos.native": "no output device"})

    def test_rejects_missing_duplicate_and_nonfinite_measurements(self):
        row = result()
        line = runner.PREFIX + json.dumps(row) + "\n"
        for raw in ("", line + line, runner.PREFIX + json.dumps(result(value=float("nan")))):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                runner.parse_output(raw, (row["scenario"],))

    def test_median_and_range_keep_all_repetitions(self):
        samples = [{**result(value=value), "status": "measured", "case": "capture"}
                   for value in (7, 2, 3)]
        summary = runner.aggregate(samples)
        self.assertEqual(len(summary), 1)
        self.assertEqual((summary[0]["n"], summary[0]["median"], summary[0]["min"], summary[0]["max"]),
                         (3, 3, 2, 7))
        self.assertEqual(summary[0]["values"], [7, 2, 3])

    def test_budget_respects_units_direction_and_actual_dimensions(self):
        data = {"schema_version": 1,
                "metadata": {"host": {"model": "test"}, "options": {"profile": "release"}},
                "summary": runner.aggregate([{**result(value=10), "status": "measured", "case": "capture"}])}
        later = copy.deepcopy(data)
        later["summary"][0]["median"] = 12.0
        self.assertEqual(runner.compare(later, data, 15)[0]["status"], "regression")
        later["summary"][0]["workload_contexts"][0]["height"] = 720
        self.assertEqual(runner.compare(later, data, 15)[0]["status"], "different_actual_workload")
        later["metadata"]["host"]["model"] = "different"
        with self.assertRaises(ValueError):
            runner.compare(later, data, 15)

    def test_platform_or_permission_skips_have_no_invented_measurements(self):
        cases, skips = runner.plan(runner.GROUPS, False, None, ("720p30",), "darwin")
        expected = {scenario for case in cases for scenario in case.scenarios}
        self.assertIn("session.lan.synthetic", expected)
        self.assertNotIn("session.lan.native", expected)
        self.assertIn("input.macos.native", {scenario["case"] for scenario in skips})
        cases, skips = runner.plan(runner.GROUPS, False, None, ("720p30",), "win32")
        self.assertEqual([case.group for case in cases], ["transport"])
        self.assertEqual({skip["case"] for skip in skips}, {"capture", "codec", "input", "audio", "session"})

    def test_remote_control_plan_probes_only_requested_pipeline_sources(self):
        cases, skips = runner.plan(("loader", "session"), False, None, ("720p30",), "darwin",
                                   session_kinds=("synthetic",), remote_control=True)
        self.assertEqual([case.name for case in cases], ["session.lan.synthetic.720p30"])
        self.assertEqual(skips, [])

    def test_auto_negotiates_one_profile_and_fixed_codec_cases_keep_separate_results(self):
        cases, _ = runner.plan(("session",), False, None, ("720p30", "1080p60"), "darwin",
                               session_kinds=("synthetic",), session_codecs=("auto", "h264", "hevc"))
        self.assertEqual([case.name for case in cases], [
            "session.lan.synthetic.auto", "session.lan.synthetic.720p30", "session.lan.synthetic.1080p60",
            "session.lan.synthetic.720p30.hevc", "session.lan.synthetic.1080p60.hevc",
        ])
        self.assertEqual(cases[0].env, {"MRD_PERF_CODEC": "auto"})
        self.assertEqual(cases[-1].env, {"MRD_PERF_CODEC": "hevc", "MRD_PERF_PROFILE": "1080p60"})

    def test_minimal_catalog_cannot_silently_benchmark_a_full_package(self):
        with TemporaryDirectory() as tmp:
            profile = Path(tmp)
            plugins = profile / "mrd-plugins"
            plugins.mkdir()
            images = [{"id": name, "roles": role, "file": f"{name}.dylib"}
                      for name, role in runner.REQUIRED_ROLES.items()]
            for image in images:
                (plugins / image["file"]).touch()

            def catalog(descriptors):
                envelope = {"manifest": json.dumps({"os": "macos", "arch": "aarch64", "backends": descriptors})}
                (plugins / "active.json").write_text(json.dumps(envelope))

            catalog([image for image in images if image["id"] != "audio"])
            self.assertNotIn("audio", runner.signed_catalog(profile, remote_control=True)["images"])
            with self.assertRaisesRegex(ValueError, "missing signed capability image: audio"):
                runner.signed_catalog(profile)
            catalog(images)
            with self.assertRaisesRegex(ValueError, "unexpected backends"):
                runner.signed_catalog(profile, remote_control=True)


if __name__ == "__main__":
    unittest.main()
