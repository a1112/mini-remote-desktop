import copy
import math
import os
import sys
import unittest

import run_desktop_bandwidth as bench
import run_kernel_performance as perf


def trial():
    contracts = {n: (u, d) for (u, d), names in bench.BASE_METRICS.items() for n in names}
    if os.name == "posix":
        contracts.update(fixture_cpu=("%_one_core", "lower"), fixture_peak_rss=("MiB", "lower"))
    values = dict(source_frames=240, encoded_frames=240, received_frames=240, decoded_frames=240,
                  desktop_frames=240, h264_frames=0, keyframes=2, on_time_frames=240, codec_bytes=8000, codec_rate=8,
                  forward_udp_bytes=10000, forward_udp_rate=10, luma_mse=0, chroma_mse=0,
                  observed_decode_fps=30, wall_seconds=8)
    return {"scenario": "desktop.static.adaptive", "case": "desktop", "run": 1, "status": "measured",
            "context": {"width": 1920, "height": 1080, "frame_count": 240, "target_pace_hz": 30,
                        "actual": "adaptive", "source": "desktop-nv12-v1", "transport": "quic.persistent.loopback",
                        "forward_udp_bytes_by_media_second": [1250] * 8},
            "metrics": [{"name": k, "unit": u, "direction": d, "value": values.get(k, 1)}
                        for k, (u, d) in contracts.items()]}


def report():
    sample = trial()
    return {"schema_version": 1, "metadata": {"host": {"model": "test", "platform": sys.platform}, "options": {"suite": bench.SUITE,
        "repeat": 1, "scenes": ["static"], "policies": ["adaptive"], "corpus_sha256": "fixture"}},
        "samples": [sample], "summary": perf.aggregate([sample])}


class DesktopReports(unittest.TestCase):
    def test_motion_updates_are_independently_counted_and_overlay_coverage_is_gated(self):
        policy = "adaptive-vt-pan-500k"
        r = report()
        s = r["samples"][0]
        s["scenario"] = "desktop.color-pan." + policy
        fingerprint = "b" * 64
        r["metadata"].update(binary_sha256="a"*64, probe_source_sha256={bench.MOTION_CORPUS:fingerprint})
        r["metadata"]["options"].update(scenes=["color-pan"], policies=[policy], motion_corpus_sha256=fingerprint)
        ctx = s["context"]
        ctx.update(actual=policy, source="desktop-motion-nv12-v1",
                   mode_changes=[dict(source_frame=i,mode=m) for i,m in
                                 ((0,"SpatialKey"),(1,"MotionPatch"),(120,"SpatialKey"),(121,"MotionPatch"))],
                   native_video=dict(wire="MDH2",coded_dimensions=[1920,1080],encoder_evidence="session_hardware_property",
                         decoder_property_confirmed=False,verified_video_callback_frames=0,rate_control_dropped_inputs=0,
                         last_decoded_source_pts_us=7966666),
                   viewport=dict(format="MVP1",moving_inputs=238,uncertain_inputs=1,shifted_decoded_frames=238,
                         transmitted_updates=238,exact_updates=1,sampled_updates=237,spatial_keys=2,
                         spatial_key_steps={"12":2},replaced_video_keys=1,update_budget_bytes=1458,
                         key_budget_bytes=15625,largest_update_bytes=1400,largest_spatial_key_bytes=750))
        next(m for m in s["metrics"] if m["name"] == "desktop_frames")["value"] = 0
        next(m for m in s["metrics"] if m["name"] == "largest_packet")["value"] = 1400
        for name in ("timeline_luma_mse","timeline_chroma_mse","held_source_frames","initial_no_picture_frames"):
            s["metrics"].append(dict(name=name, unit="levels_squared" if name.endswith("mse") else "frames",
                                     direction="lower",value=0))
        s["metrics"].append(dict(name="correct_overlay_frames",unit="frames",direction="higher",value=239))
        r["summary"] = perf.aggregate([s])
        self.assertTrue(bench.evaluate(r,None,15,None,video_budget=11)["passed"])
        for obj, k, invalid in (("viewport","transmitted_updates",239),("viewport","spatial_key_steps",{"2":2}),
                                ("native_video","verified_video_callback_frames",2),("viewport","largest_update_bytes",1459),
                                ("viewport","key_budget_bytes",40000)):
            changed=copy.deepcopy(s)
            changed["context"][obj][k]=invalid
            with self.assertRaises(ValueError):
                bench.validate_sample(changed,"color-pan",policy)
        s["metrics"][-1]["value"] = 220
        r["summary"] = perf.aggregate([s])
        receipt = bench.evaluate(r,None,15,None,video_budget=9)
        self.assertTrue(any("overlays" in e for e in receipt["gate_failures"]))
        self.assertTrue(any("forward_udp_rate" in e for e in receipt["gate_failures"]))
        r["metadata"]["options"]["motion_corpus_sha256"] = "c"*64
        with self.assertRaises(ValueError):
            bench.validate_report(r)

    def test_policy_pairs_retain_sign_and_require_the_same_binary_and_all_repeats(self):
        r = report()
        other = copy.deepcopy(r["samples"][0])
        other["scenario"] = "desktop.static.desktop"
        other["context"]["actual"] = "desktop"
        next(m for m in other["metrics"] if m["name"]=="decode_p95")["value"] = 3
        r["samples"].append(other)
        r["summary"] = perf.aggregate(r["samples"])
        r["metadata"]["options"]["policies"].append("desktop")
        with self.assertRaises(ValueError):
            bench.paired_policies(r,"adaptive","desktop")
        r["metadata"]["binary_sha256"] = "f"*64
        comparison = bench.paired_policies(r,"adaptive","desktop")
        row = next(m for m in comparison["rows"] if m["metric"]=="decode_p95")
        self.assertEqual((row["candidate_minus_reference"],row["median_delta"]),([2],2))
        for pair in (("adaptive","adaptive"),("desktop","adaptive-vt")):
            with self.assertRaises(ValueError):
                bench.paired_policies(r,*pair)
        r["samples"].pop()
        with self.assertRaises(ValueError):
            bench.paired_policies(r,"adaptive","desktop")

    def test_recorded_bottleneck_requires_actual_datagram_time_and_same_capacity(self):
        sample = trial()
        ctx = sample["context"]
        ctx["transport"] = bench.transport_name(500)
        ctx["forward_link"] = dict(capacity_kbps=500, forwarded_udp_bytes=10000, forwarded_datagrams=10,
                                   key_budget_bytes=2083, smaller_keys=1,
                                   serialization_ns=160_000_000, actual_service_ns=161_000_000, reverse="unshaped")
        bench.validate_sample(sample, "static", "adaptive", link_kbps=500)
        for capacity in (None, 499):
            with self.assertRaises(ValueError):
                bench.validate_sample(sample, "static", "adaptive", link_kbps=capacity)
        for key,bad in (("forwarded_udp_bytes",1), ("forwarded_datagrams",0), ("serialization_ns",1), ("key_budget_bytes",None),
                        ("actual_service_ns",150_000_000)):
            changed=copy.deepcopy(sample)
            changed["context"]["forward_link"][key]=bad
            with self.assertRaises(ValueError):
                bench.validate_sample(changed,"static","adaptive",link_kbps=500)

    def test_native_geometry_callbacks_hold_quality_and_limits(self):
        policy = "adaptive-vt-500k-half"
        r = report()
        s = r["samples"][0]
        s["scenario"] = f"desktop.motion.{policy}"
        r["metadata"]["options"].update(scenes=["motion"], policies=[policy])
        ctx = s["context"]
        ctx.update(actual=policy, native_video=dict(wire="MDH3",coded_dimensions=[960,540],
                   encoder_evidence="hardware_required_session_created",decoder_property_confirmed=True,
                   rate_control_dropped_inputs=0,verified_video_callback_frames=240,last_decoded_source_pts_us=7966666))
        for m in s["metrics"]:
            if m["name"] == "desktop_frames":
                m["value"] = 0
            elif m["name"] == "h264_frames":
                m["value"] = 240
        for name, unit in (("timeline_luma_mse","levels_squared"),("timeline_chroma_mse","levels_squared"),
                           ("held_source_frames","frames"),("initial_no_picture_frames","frames")):
            s["metrics"].append(dict(name=name, unit=unit, direction="lower", value=0))
        r["summary"]=perf.aggregate([s])
        self.assertTrue(bench.evaluate(r,None,15,None,video_budget=11,max_timeline_mse=0)["passed"])
        self.assertFalse(bench.evaluate(r,None,15,None,video_budget=9)["passed"])
        for key, bad in (("encoder_evidence","software"),("decoder_property_confirmed",False),
                         ("coded_dimensions",[1920,1080]),("wire","MDH2"),("verified_video_callback_frames",239)):
            with self.subTest(field=key):
                changed=copy.deepcopy(s)
                changed["context"]["native_video"][key]=bad
                with self.assertRaises(ValueError):
                    bench.validate_sample(changed,"motion",policy)
        for m in s["metrics"]:
            if m["name"] in ("decoded_frames","encoded_frames","h264_frames","received_frames","on_time_frames"):
                m["value"]=239
            elif m["name"]=="observed_decode_fps":
                m["value"]=239/8
            elif m["name"]=="held_source_frames":
                m["value"]=1
            elif m["name"]=="timeline_luma_mse":
                m["value"]=100
        ctx["native_video"].update(rate_control_dropped_inputs=1,verified_video_callback_frames=239)
        r["summary"]=perf.aggregate([s])
        receipt=bench.evaluate(r,None,15,None,max_timeline_mse=10)
        self.assertFalse(receipt["passed"])
        self.assertTrue(any("frames on time" in f for f in receipt["gate_failures"]))
        self.assertTrue(any("timeline_luma_mse" in f for f in receipt["gate_failures"]))

    def test_office_budget_also_requires_realtime_delivery(self):
        r = report()
        for scene in ("typing", "scroll"):
            sample = trial()
            sample["scenario"] = f"desktop.{scene}.adaptive"
            r["samples"].append(sample)
        r["summary"] = perf.aggregate(r["samples"])
        self.assertEqual(bench.office_failures(r, 500), [])
        self.assertEqual(len(bench.office_failures(r, 5)), 3)
        next(m for m in r["samples"][0]["metrics"] if m["name"] == "on_time_frames")["value"] = 227
        self.assertEqual(len(bench.office_failures(r, 500)), 1)
        r["summary"] = []
        self.assertTrue(bench.office_failures(r, 500))

    def test_exact_baseline_and_regression(self):
        baseline = report()
        results = bench.strict_compare(baseline, baseline, 15)
        self.assertFalse(any(c["status"] == "regression" for c in results))
        current = copy.deepcopy(baseline)
        next(m for m in current["samples"][0]["metrics"] if m["name"] == "decode_p95")["value"] *= 2
        current["summary"] = perf.aggregate(current["samples"])
        self.assertEqual([r["metric"] for r in bench.strict_compare(current, baseline, 15)
                          if r["status"] == "regression"], ["decode_p95"])

    def test_rejects_missing_duplicate_or_partial_trials_and_edited_summary(self):
        for mutation in ("missing", "duplicate", "partial", "edited"):
            with self.subTest(mutation=mutation):
                r = report()
                if mutation == "missing":
                    r["samples"].clear()
                elif mutation == "duplicate":
                    r["samples"] *= 2
                elif mutation == "partial":
                    r["metadata"]["options"]["repeat"] = 2
                else:
                    r["summary"][0]["median"] = 999
                with self.assertRaises(ValueError):
                    bench.strict_compare(report(), r, 15)

    def test_host_corpus_and_directions_must_match(self):
        for change in ("host", "corpus", "unit", "direction"):
            with self.subTest(change=change):
                r = report()
                if change == "host":
                    r["metadata"]["host"]["model"] = "another"
                elif change == "corpus":
                    r["metadata"]["options"]["corpus_sha256"] = "changed"
                else:
                    r["samples"][0]["metrics"][0][change] = "changed"
                with self.assertRaises(ValueError):
                    bench.strict_compare(report(), r, 15)

    def test_lossless_quality_frame_accounting_and_real_wire_required(self):
        for name, value in [("luma_mse", 1), ("chroma_mse", math.inf), ("decoded_frames", 239),
                            ("received_frames", 241), ("forward_udp_bytes", 0), ("codec_bytes", -1)]:
            with self.subTest(metric=name):
                s = trial()
                next(m for m in s["metrics"] if m["name"] == name)["value"] = value
                with self.assertRaises(ValueError):
                    bench.validate_sample(s, "static", "adaptive")


if __name__ == "__main__":
    unittest.main()
