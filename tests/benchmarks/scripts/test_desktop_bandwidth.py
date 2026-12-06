import copy
import math
import os
import sys
import json
import tempfile
from pathlib import Path
import unittest

import run_desktop_bandwidth as bench
import run_kernel_performance as perf
import desktop_frame_preview as capture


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
    def test_negotiated_motion_fields_require_actual_deliveries(self):
        vp=dict(spatial_keys=3,largest_update_bytes=997,regional=dict(
            detected_inputs=239,sent_updates=235,decoded_updates=235,largest_field_bytes=84,max_vectors=3,
            budget_fallbacks=2,repair_keys=2,compressed_fields=210,tile_counts=[200,32,3],reference_format="MVK2"))
        bench.check_regions(vp,235,240)
        for key,bad in (("decoded_updates",234),("tile_counts",[235]),("max_vectors",9),
                        ("budget_fallbacks",5),("repair_keys",3),("largest_field_bytes",998),
                        ("compressed_fields",236),("reference_format","MVK1")):
            broken=copy.deepcopy(vp)
            broken["regional"][key]=bad
            with self.subTest(key=key),self.assertRaises(ValueError):
                bench.check_regions(broken,235,240)

    def test_exposed_marker_trail_requires_source_coverage_and_has_its_own_gate(self):
        r=report()
        policy="adaptive-vt"
        s=r["samples"][0]
        s["scenario"]="desktop.layered-panes."+policy
        r["metadata"]["options"].update(scenes=[bench.LAYERED],policies=[policy],motion_corpus_sha256="b"*64,
                                        layered_corpus_sha256="a"*64)
        r["metadata"]["probe_source_sha256"]={bench.MOTION_CORPUS:"b"*64,bench.LAYERED_CORPUS:"a"*64}
        s["context"].update(actual=policy,source="desktop-layered-nv12-v1",native_video=dict(wire="MDH2",
            coded_dimensions=[1920,1080],encoder_evidence="session_hardware_property",decoder_property_confirmed=True,
            rate_control_dropped_inputs=0,verified_video_callback_frames=240,last_decoded_source_pts_us=7966666))
        for m in s["metrics"]:
            if m["name"]=="desktop_frames":m["value"]=0
            if m["name"]=="h264_frames":m["value"]=240
        for name,unit,direction,value in (
                ("timeline_luma_mse","levels_squared","lower",0),("timeline_chroma_mse","levels_squared","lower",0),
                ("held_source_frames","frames","lower",0),("initial_no_picture_frames","frames","lower",0),
                ("correct_overlay_frames","frames","higher",240),("overlay_trail_luma_mse","levels_squared","lower",8),
                ("overlay_trail_samples","samples","neutral",36197)):
            s["metrics"].append(dict(name=name,unit=unit,direction=direction,value=value))
        self.assertEqual(bench.trail_sample_count(0),36197)
        r["summary"]=perf.aggregate([s])
        self.assertTrue(bench.evaluate(r,None,15,None,max_trail_mse=8)["passed"])
        self.assertFalse(bench.evaluate(r,None,15,None,max_trail_mse=7)["passed"])
        s["metrics"][-1]["value"]-=1
        with self.assertRaises(ValueError):
            bench.validate_sample(s,bench.LAYERED,policy)
        self.assertFalse(bench.evaluate(report(),None,15,None,max_trail_mse=1000)["passed"])

    def test_crop_distinguishes_held_display_timestamp_and_checks_pixels(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            data=b"P6\n256 128\n255\n"+bytes(256*128*3)
            for name in ("source","display"):(root/(name+".ppm")).write_bytes(data)
            info=dict(source_pts_us=100000,display_pts_us=33333,frame=3,scene="motion",policy="adaptive-vt",
                      link_kbps=None,roi=[0,0,256,128],status="held",pixel_format="RGB8_BT601_limited")
            def read():
                (root/"preview.json").write_text(json.dumps(info))
                return capture.read_capture(root,"motion","adaptive-vt",3,None)
            _,source,display=read()
            self.assertEqual(display,source)
            info["status"]="fresh"
            with self.assertRaises(ValueError):read()
            info["display_pts_us"]=100000
            (root/"display.ppm").write_bytes(data[:-1])
            with self.assertRaises(ValueError):read()
            s=trial()
            s["context"]["preview_replay"]=True
            with self.assertRaises(ValueError):bench.validate_sample(s,"static","adaptive")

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
