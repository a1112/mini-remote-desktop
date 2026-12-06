#!/usr/bin/env python3
"""Compare desktop codecs using paced NV12 input and two real QUIC loopback endpoints."""

import argparse
from datetime import datetime
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys

import run_kernel_performance as perf
import desktop_frame_timing as timing

ROOT = perf.ROOT
DEFAULT_SCENES = ("static", "typing", "scroll", "motion", "mixed")
LAYERED = "layered-panes"
HELD_OUT = ("color-pan", "independent-windows", LAYERED)
SCENES = (*DEFAULT_SCENES, *HELD_OUT)
REGIONAL = ("adaptive-vt-regions", "adaptive-vt-regions-500k")
VIEWPORT = ("adaptive-vt-pan", "adaptive-vt-pan-500k", *REGIONAL)
NATIVE = ("adaptive-vt", "adaptive-vt-500k", "adaptive-vt-500k-half", *VIEWPORT)
ADAPTIVE = ("adaptive", *NATIVE)
POLICIES = ("h264-8m", "h264-500k", "adaptive", "desktop", "desktop-spans", *NATIVE)
CORPUS = "tests/benchmarks/fixtures/desktop_scenes.rs"
MOTION_CORPUS = "tests/benchmarks/fixtures/desktop_motion_scenes.rs"
LAYERED_CORPUS = "tests/benchmarks/fixtures/desktop_layered_scene.rs"
SUITE = "desktop-bandwidth-v1"
FRAMES = 240
BASE_METRICS = {
    ("frames", "neutral"): ["source_frames", "keyframes", "desktop_frames", "h264_frames"],
    ("frames", "higher"): ["encoded_frames", "received_frames", "decoded_frames", "on_time_frames"],
    ("kbps", "lower"): ["codec_rate", "forward_udp_rate"],
    ("kbps", "neutral"): ["reverse_udp_rate"],
    ("bytes", "neutral"): ["forward_udp_bytes", "codec_bytes"],
    ("bytes", "lower"): ["first_packet", "largest_packet"],
    ("s", "neutral"): ["wall_seconds"],
    ("fps", "higher"): ["observed_decode_fps"],
    ("ms", "lower"): ["first_decoded", "longest_source_gap"] +
        [f"{stage}_p{p}" for stage in ("encode", "transport", "decode", "scheduled_to_decode") for p in (50, 95, 99)],
    ("levels_squared", "lower"): ["luma_mse", "chroma_mse"],
}


def validate_sample(sample, scene, policy, resources=None, link_kbps=None, reference_keys=False, frame_trace=False):
    contracts = {name: signature for signature, names in BASE_METRICS.items() for name in names}
    if resources is None:
        resources = os.name == "posix"
    if resources:
        contracts.update(fixture_cpu=("%_one_core", "lower"), fixture_peak_rss=("MiB", "lower"))
    if scene == "typing":
        contracts.update(correct_glyphs=("glyphs", "higher"), glyph_errors=("samples", "lower"))
    if scene in HELD_OUT:
        contracts.update(correct_overlay_frames=("frames", "higher"))
    if scene == LAYERED:
        contracts.update(overlay_trail_luma_mse=("levels_squared","lower"),overlay_trail_samples=("samples","neutral"))
    if policy in NATIVE:
        contracts.update(timeline_luma_mse=("levels_squared", "lower"), timeline_chroma_mse=("levels_squared", "lower"),
                         held_source_frames=("frames", "lower"), initial_no_picture_frames=("frames", "lower"))
    actual = {m["name"]: (m["unit"], m["direction"]) for m in sample["metrics"]}
    if actual != contracts or len(sample["metrics"]) != len(contracts):
        raise ValueError(f"invalid metric contract for {scene}/{policy}")
    v = {m["name"]: m["value"] for m in sample["metrics"]}
    ctx = sample["context"]
    if ctx.get("preview_replay"):
        raise ValueError("visual replay cannot be used as a timing trial")
    if type(frame_trace) is not bool or ("frame_trace" in ctx) != frame_trace:
        raise ValueError("requested and recorded frame trace disagree")
    source = {LAYERED:"desktop-layered-nv12-v1"}.get(scene, "desktop-motion-nv12-v1" if scene in HELD_OUT else "desktop-nv12-v1")
    if (ctx.get("width"), ctx.get("height"), ctx.get("target_pace_hz"), ctx.get("frame_count"),
        ctx.get("source"), ctx.get("actual"), ctx.get("transport")) != (
            1920, 1080, 30, FRAMES, source,
            policy, transport_name(link_kbps)):
        raise ValueError("unexpected actual workload")
    if (any(isinstance(n, bool) or not isinstance(n, (int, float)) or not math.isfinite(n) or n < 0 for n in v.values())
            or v["source_frames"] != FRAMES or v["received_frames"] != v["encoded_frames"]
            or not 0 < v["decoded_frames"] <= v["received_frames"] <= FRAMES
            or not 0 < v["codec_bytes"] <= v["forward_udp_bytes"]
            or not math.isclose(v["codec_bytes"] * 8 / (FRAMES / 30) / 1000, v["codec_rate"])
            or not math.isclose(v["forward_udp_bytes"] * 8 / (FRAMES / 30) / 1000, v["forward_udp_rate"])
            or not 0 < v["keyframes"] <= v["encoded_frames"]
            or not math.isclose(v["observed_decode_fps"] * v["wall_seconds"], v["decoded_frames"])
            or v["on_time_frames"] > v["decoded_frames"]):
        raise ValueError("invalid frame, quality or transport accounting")
    if link_kbps is not None:
        link = ctx.get("forward_link", {})
        if type(link_kbps) is not int or link_kbps <= 0 or link.get("capacity_kbps") != link_kbps:
            raise ValueError("invalid recorded UDP bottleneck capacity")
        keys = ("forwarded_datagrams", "forwarded_udp_bytes", "serialization_ns", "actual_service_ns")
        if any(type(link.get(k)) is not int or link[k] <= 0 for k in keys) or link.get("reverse") != "unshaped":
            raise ValueError("missing UDP forwarding evidence")
        packets, forwarded, reservation, elapsed = (link[k] for k in keys)
        minimum = (forwarded * 8_000_000 + link_kbps - 1) // link_kbps
        if (forwarded < v["codec_bytes"] or not minimum <= reservation < minimum + packets
                or elapsed < reservation):
            raise ValueError("forwarded bytes and measured UDP serialization disagree")
        budgeted = not reference_keys and (policy in ADAPTIVE or policy.startswith("desktop"))
        if (link.get("key_budget_bytes") != (link_kbps * 1000 // (8 * 30) if budgeted else None)
                or type(link.get("smaller_keys")) is not int
                or not 0 <= link["smaller_keys"] <= (FRAMES if budgeted else 0)):
            raise ValueError("measured keyframe budget disagrees with the requested link policy")
    elif "forward_link" in ctx:
        raise ValueError("unexpected UDP bottleneck in unconstrained trial")
    windows = ctx.get("forward_udp_bytes_by_media_second", [])
    viewport = ctx.get("viewport")
    custom = 0
    if policy in VIEWPORT:
        counts = ("moving_inputs", "uncertain_inputs", "shifted_decoded_frames", "exact_updates",
                  "sampled_updates", "transmitted_updates", "spatial_keys", "replaced_video_keys")
        expected_format = "MVP1+MVR1" if policy in REGIONAL else "MVP1"
        if (not isinstance(viewport, dict) or viewport.get("format") != expected_format
                or any(type(viewport.get(k)) is not int or not 0 <= viewport[k] <= FRAMES for k in counts)):
            raise ValueError("invalid viewport evidence")
        patches, keys = viewport["transmitted_updates"], viewport["spatial_keys"]
        if policy in REGIONAL:
            check_regions(viewport, patches, FRAMES)
        elif "regional" in viewport:
            raise ValueError("regional field reported without the negotiated format")
        nominal = 500_000 if policy.endswith("-500k") else 8_000_000
        update_budget = nominal * 7 // (80 * 30)
        key_budget = nominal // 32 if policy.endswith("-500k") else None
        if link_kbps is not None:
            update_budget = min(update_budget, link_kbps * 1000 // (16 * 30))
            if key_budget is not None:
                key_budget = min(key_budget, link_kbps * 1000 // (4 * 30))
        for field, count, budget in (("update", patches, update_budget), ("spatial_key", keys, key_budget)):
            peak = viewport.get(f"largest_{field}_bytes")
            if (type(peak) is not int or not 0 <= peak <= min(budget or 0, v["largest_packet"] + 8)
                    or bool(peak) != bool(count)):
                raise ValueError("viewport packet size exceeds its recorded policy")
        if viewport.get("update_budget_bytes") != update_budget or viewport.get("key_budget_bytes") != key_budget:
            raise ValueError("viewport byte budgets disagree with selected policy and link")
        steps = viewport.get("spatial_key_steps")
        key_steps = {"4","6","8","10","12","16","24"}
        if policy in REGIONAL:
            key_steps.update(("32","48","64"))
        if (not isinstance(steps, dict) or any(k not in key_steps
                or type(n) is not int or n <= 0 for k,n in steps.items()) or sum(steps.values()) != keys
                or viewport["replaced_video_keys"] > keys or keys > v["keyframes"]
                or viewport["exact_updates"] + viewport["sampled_updates"] != patches
                or viewport["shifted_decoded_frames"] > v["decoded_frames"] or
                viewport["moving_inputs"] + viewport["uncertain_inputs"] >= FRAMES
                or (not policy.endswith("-500k") and keys)
                or (scene in ("motion", "color-pan") and viewport["moving_inputs"] < 0.95 * FRAMES)
                or (scene == "motion" and patches < 0.90 * FRAMES)
                or (scene == "color-pan" and not patches)
                or (scene == "independent-windows" and policy not in REGIONAL and (patches or viewport["moving_inputs"]))):
            raise ValueError("viewport modes, references or motion evidence disagree")
        custom = patches + keys
        mode_frames = dict(Desktop=v["desktop_frames"], H264=v["h264_frames"], MotionPatch=patches, SpatialKey=keys)
        changes = ctx.get("mode_changes", [])
        spans = dict.fromkeys(mode_frames, 0)
        previous = -1
        for i, event in enumerate(changes):
            mode, frame = event.get("mode"), event.get("source_frame")
            if (mode not in spans or type(frame) is not int or not previous < frame < FRAMES
                    or (i and mode == changes[i-1]["mode"])
                    or (mode == "MotionPatch" and (i == 0 or changes[i-1]["mode"] not in ("H264","SpatialKey")))):
                raise ValueError("invalid viewport transition")
            if i:
                spans[changes[i-1]["mode"]] += frame - previous
            previous = frame
        if changes:
            spans[changes[-1]["mode"]] += FRAMES - previous
        if (not changes or any(bool(n) != bool(spans[m]) or n > spans[m] for m,n in mode_frames.items())):
            raise ValueError("viewport transition trace disagrees with actual mode counts")
    elif "viewport" in ctx:
        raise ValueError("unexpected viewport format for the requested policy")
    if scene in HELD_OUT and not (v["correct_overlay_frames"] == int(v["correct_overlay_frames"])
                                  and v["correct_overlay_frames"] <= v["decoded_frames"]):
        raise ValueError("overlay coverage exceeds actual pictures")
    if (v["desktop_frames"] + v["h264_frames"] + custom != v["encoded_frames"] or len(windows) != FRAMES // 30
            or any(not isinstance(n, int) or n < 0 for n in windows) or sum(windows) != v["forward_udp_bytes"]):
        raise ValueError("mode or one-second UDP totals disagree with the measured stream")
    office = scene in ("static", "typing", "scroll")
    if (policy.startswith("desktop") or (policy in ADAPTIVE and office)) and (
        v["decoded_frames"] != FRAMES or v["luma_mse"] != 0 or v["chroma_mse"] != 0
        or v["desktop_frames"] != FRAMES
        or (scene == "typing" and (v["correct_glyphs"] != 48 or v["glyph_errors"] != 0))
    ):
        raise ValueError("lossless reconstruction or typing coverage failed")
    if policy in ADAPTIVE and scene == "mixed":
        switches = ctx.get("mode_changes", [])
        modes = [event["mode"] for event in switches]
        if policy in VIEWPORT:
            valid = (len(modes) >= 3 and modes[0] == modes[-1] == "Desktop"
                     and set(modes[1:-1]) <= {"H264", "MotionPatch", "SpatialKey"}
                     and all(120 <= event["source_frame"] < 180 for event in switches[1:-1]))
        else:
            valid = modes == ["Desktop", "H264", "Desktop"]
        if not valid:
            raise ValueError("mixed trial failed to enter video and recover lossless desktop")
    if policy in NATIVE:
        native = ctx.get("native_video", {})
        half = policy.endswith("-half")
        if (native.get("wire") != ("MDH3" if half else "MDH2")
                or native.get("coded_dimensions") != ([960, 540] if half else [1920, 1080])
                or native.get("encoder_evidence") not in ("session_hardware_property", "hardware_required_session_created")
                or native.get("decoder_property_confirmed") is not (v["h264_frames"] > 0)
                or native.get("verified_video_callback_frames") != v["h264_frames"]
                or native.get("last_decoded_source_pts_us") not in {i * 1_000_000 // 30 for i in range(FRAMES)}
                or native.get("rate_control_dropped_inputs") != FRAMES - v["encoded_frames"]
                or v["held_source_frames"] + v["initial_no_picture_frames"] + v["decoded_frames"] != FRAMES
                or (not v["held_source_frames"] and (v["timeline_luma_mse"] != v["luma_mse"]
                                                    or v["timeline_chroma_mse"] != v["chroma_mse"]))
                or v["decoded_frames"] != v["received_frames"]
                or (scene == "motion" and policy not in VIEWPORT and v["h264_frames"] != v["encoded_frames"])
                or (scene == "mixed" and (
                    ctx["mode_changes"][0]["source_frame"] != 0
                    or not 120 <= ctx["mode_changes"][1]["source_frame"] < 180
                    or ctx["mode_changes"][-1]["source_frame"] != 180))):
            raise ValueError("native codec identity, callback timestamp, frame count or scene switch invalid")
    if scene == LAYERED:
        samples = v["overlay_trail_samples"]
        maximum = trail_sample_count(int(v.get("initial_no_picture_frames",0)))
        if (samples <= 0 or samples != int(samples) or samples > maximum
                or (policy in NATIVE and samples != maximum)):
            raise ValueError("missing samples from the exposed overlay trail")

    if frame_trace:
        timing.validate(ctx["frame_trace"], v, ctx)


def trail_sample_count(first_picture):
    def position(i):
        return 40 + (i * 11) % (1920 - 160), 28 + (i * 5) % (1080 - 96)
    count = 0
    for i in range(first_picture,FRAMES):
        x,y = position(i)
        for lag in (1,3,6):
            if i >= lag:
                ox,oy = position(i-lag)
                count += sum(not (x <= px < x+64 and y <= py < y+16)
                             for py in range(oy+2,oy+16,4) for px in range(ox+2,ox+64,4))
    return count


def check_regions(viewport, patches, frames):
    r = viewport.get("regional")
    names = ("detected_inputs","sent_updates","decoded_updates","largest_field_bytes","max_vectors","budget_fallbacks",
             "repair_keys","compressed_fields")
    if not isinstance(r,dict) or any(type(r.get(k)) is not int or r[k]<0 for k in names):
        raise ValueError("incomplete regional motion evidence")
    sent = r["sent_updates"]
    tiles = r.get("tile_counts")
    if (r.get("reference_format") != "MVK2" or sent != r["decoded_updates"] or sent > patches or r["detected_inputs"] >= frames
            or sent+r["budget_fallbacks"] > r["detected_inputs"]
            or r["compressed_fields"]>sent or r["repair_keys"]>min(r["budget_fallbacks"],viewport["spatial_keys"])
            or not isinstance(tiles,list) or len(tiles)!=3 or any(type(n) is not int or n<0 for n in tiles)
            or sum(tiles)!=sent or (not sent and (r["max_vectors"] or r["largest_field_bytes"]))
            or (sent and (not 2<=r["max_vectors"]<=8 or not 0<r["largest_field_bytes"]<viewport.get("largest_update_bytes",0)))):
        raise ValueError("motion field counts, limits or delivered updates disagree")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def transport_name(link_kbps):
    return "quic.persistent.loopback" if link_kbps is None else "quic.persistent.loopback.serialized_udp"


def metadata(args):
    probe = ROOT / "crates/mrd-codec-desktop"
    files = [ROOT / CORPUS, ROOT / MOTION_CORPUS, ROOT / LAYERED_CORPUS, Path(__file__).resolve(), ROOT / "Cargo.lock",
             Path(timing.__file__).resolve(),
             ROOT / "crates/mrd-transport-quic-quinn/src/lib.rs", probe / "Cargo.toml",
             *sorted(probe.rglob("*.rs")), *sorted((ROOT / "crates/mrd-encode-openh264/src").glob("*.rs"))]
    if set(args.policies).intersection(NATIVE):
        vt = ROOT / "crates/mrd-codec-videotoolbox"
        files += [vt / "Cargo.toml", vt / "build.rs", *sorted((vt / "src").rglob("*.rs")),
                  *sorted((vt / "native").glob("*.m"))]
    host = {"platform": sys.platform, "architecture": platform.machine(),
            "model": platform.machine(), "cpu": platform.processor(), "os_version": platform.release(),
            "logical_cores": os.cpu_count()}
    if sys.platform == "darwin":
        host.update(model=perf.raw_capture(["sysctl", "-n", "hw.model"]),
                    cpu=perf.raw_capture(["sysctl", "-n", "machdep.cpu.brand_string"]),
                    os_version=perf.raw_capture(["sw_vers", "-productVersion"]))
    rustc = perf.raw_capture([os.environ.get("RUSTC", "rustc"), "--version"])
    build_flags = {k: v for k, v in os.environ.items() if k in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS",
                   "MACOSX_DEPLOYMENT_TARGET") or k.startswith("CARGO_PROFILE_RELEASE_")}
    return {
        "date": datetime.now().astimezone().isoformat(timespec="seconds"), "host": host,
        "commit": perf.raw_capture(["git", "rev-parse", "HEAD"]),
        "dirty": bool(perf.raw_capture(["git", "status", "--porcelain"])),
        "rustc": rustc,
        "probe_source_sha256": {str(p.relative_to(ROOT)): digest(p) for p in files},
        "options": {"suite": SUITE, "profile": "release", "repeat": args.repeat,
                    "scenes": sorted(args.scenes), "policies": sorted(args.policies),
                    "width": 1920, "height": 1080, "fps": 30, "frames": FRAMES,
                    "pace": "scheduled", "transport": transport_name(args.link_kbps),
                    **({"frame_trace": True} if args.frame_trace else {}),
                    **({"link_kbps": args.link_kbps, "reference_keys": args.reference_keys} if args.link_kbps is not None else {}),
                    "corpus_sha256": digest(ROOT / CORPUS), "rustc": rustc, "build_flags": build_flags,
                    **({"motion_corpus_sha256": digest(ROOT / MOTION_CORPUS)}
                       if set(args.scenes).intersection(HELD_OUT) else {}),
                    **({"layered_corpus_sha256":digest(ROOT/LAYERED_CORPUS)} if LAYERED in args.scenes else {})},
    }


def validate_report(r):
    opts = r["metadata"]["options"]
    if (r["schema_version"] != 1 or opts.get("suite") != SUITE
            or not set(opts["scenes"]) <= set(SCENES) or not set(opts["policies"]) <= set(POLICIES)):
        raise ValueError("unsupported desktop measurement contract")
    resources = r["metadata"]["host"]["platform"] != "win32"
    corpus_contracts = [(set(HELD_OUT), "motion_corpus_sha256", MOTION_CORPUS), ({LAYERED},"layered_corpus_sha256",LAYERED_CORPUS)]
    for scenes,key,path in corpus_contracts:
        if not scenes.intersection(opts["scenes"]):
            continue
        fingerprint = opts.get(key)
        if (not isinstance(fingerprint,str) or len(fingerprint)!=64 or any(c not in "0123456789abcdef" for c in fingerprint)
                or fingerprint != r["metadata"].get("probe_source_sha256",{}).get(path)):
            raise ValueError("missing or inconsistent motion corpus digest")
    if opts.get("link_kbps") is not None and (opts.get("transport") != transport_name(opts["link_kbps"])
                                              or type(opts.get("reference_keys")) is not bool):
        raise ValueError("incomplete UDP link settings")
    expected = {(f"desktop.{s}.{p}", n) for s in opts["scenes"] for p in opts["policies"]
                for n in range(1, opts["repeat"] + 1)}
    measured = [(s.get("scenario"), s.get("run")) for s in r["samples"] if s["status"] == "measured"]
    if (not expected or len(measured) != len(r["samples"])
            or set(measured) != expected or len(measured) != len(expected)):
        raise ValueError("baseline comparison needs complete, unique trials for each scene and policy")
    for s in r["samples"]:
        _, scene, policy = s["scenario"].split(".")
        validate_sample(s, scene, policy, resources=resources, link_kbps=opts.get("link_kbps"),
                        reference_keys=opts.get("reference_keys", False), frame_trace=opts.get("frame_trace", False))
    recomputed = perf.aggregate(r["samples"])
    if r["summary"] != recomputed:
        raise ValueError("stored summary disagrees with measured trials")
    return [(row["case"], row["scenario"], row["metric"], row["unit"], row["direction"])
            for row in recomputed]


def strict_compare(report, previous, limit):
    if report["metadata"]["options"].get("frame_trace", False) != previous["metadata"]["options"].get("frame_trace", False):
        raise ValueError("baseline used different per-frame instrumentation")
    if validate_report(report) != validate_report(previous):
        raise ValueError("baseline changed the set of metrics or their units or directions")
    comparison = perf.compare(report, previous, limit)
    if not comparison or any(c["status"] == "different_actual_workload" for c in comparison):
        raise ValueError("baseline has no complete comparison for this workload")
    return comparison


def paired_policies(report, reference, candidate):
    """Compare like-numbered trials from one binary, host, fixture and link."""
    validate_report(report)
    meta = report["metadata"]
    opts = meta["options"]
    if reference == candidate or not {reference, candidate} <= set(opts["policies"]):
        raise ValueError("both distinct policies must be present in the same report")
    binary = meta.get("binary_sha256")
    if not isinstance(binary, str) or len(binary) != 64 or any(c not in "0123456789abcdef" for c in binary):
        raise ValueError("paired comparison requires a recorded binary digest")
    trials = {(s["scenario"], s["run"]): s["metrics"] for s in report["samples"]}
    rows = []
    for scene in opts["scenes"]:
        differences = {}
        for run in range(1, opts["repeat"] + 1):
            a, b = ({m["name"]: m for m in trials[f"desktop.{scene}.{p}", run]} for p in (reference, candidate))
            for name in sorted(a.keys() & b.keys()):
                if (a[name]["unit"], a[name]["direction"]) != (b[name]["unit"],b[name]["direction"]):
                    raise ValueError("paired policies disagree on metric units or direction")
                differences.setdefault(name, []).append(b[name]["value"] - a[name]["value"])
        for name, values in differences.items():
            rows.append({"scene":scene, "metric":name, "unit":a[name]["unit"], "direction":a[name]["direction"],
                         "candidate_minus_reference":values, "median_delta":statistics.median(values)})
    return {"reference":reference,"candidate":candidate,"binary_sha256":binary,"host":meta["host"],
            "options":opts,"rows":rows}


def office_failures(report, budget):
    policies = set(report["metadata"]["options"]["policies"]).intersection(ADAPTIVE)
    scenarios = {f"desktop.{s}.{p}" for s in ("static", "typing", "scroll") for p in policies}
    rates = {r["scenario"]: r["median"] for r in report["summary"]
             if r["scenario"] in scenarios and r["metric"] == "forward_udp_rate"}
    if not scenarios or rates.keys() != scenarios:
        return ["office gate requires measured adaptive static, typing and scroll trials"]
    failures = [f"{name} UDP {rate:.1f} > {budget:g} Kbps" for name, rate in rates.items() if rate > budget]
    for s in report["samples"]:
        if s.get("scenario") in scenarios and s["status"] == "measured":
            v = {m["name"]: m["value"] for m in s["metrics"]}
            if v["observed_decode_fps"] < 29.5 or v["on_time_frames"] < 0.95 * FRAMES:
                failures.append(f"{s['scenario']} run {s['run']} · {v['observed_decode_fps']:.2f} fps"
                                f" · {v['on_time_frames']:g}/{FRAMES} frames on time")
    return failures


def evaluate(report, baseline, limit, budget, video_budget=None, max_timeline_mse=None, max_trail_mse=None):
    result = {"gate_failures": []}
    try:
        validate_report(report)
        for label, ceiling in (("video_udp_budget_kbps", video_budget), ("max_timeline_luma_mse", max_timeline_mse),
                               ("max_trail_luma_mse",max_trail_mse)):
            if ceiling is not None:
                if isinstance(ceiling, bool) or not isinstance(ceiling,(float,int)) or not math.isfinite(ceiling) or ceiling < 0:
                    raise ValueError(f"invalid {label}")
                result[label] = ceiling
        measured_video = False
        for sample in report["samples"]:
            _,scene,policy = sample["scenario"].split(".")
            if scene==LAYERED and max_trail_mse is not None:
                trail=next(m["value"] for m in sample["metrics"] if m["name"]=="overlay_trail_luma_mse")
                if trail>max_trail_mse:
                    result["gate_failures"].append(f"{sample['scenario']} run {sample['run']} · overlay_trail_luma_mse {trail:.2f} > {max_trail_mse:g}")
            if policy in REGIONAL and scene in ("independent-windows",LAYERED):
                measured=sample["context"]["viewport"]["regional"]["decoded_updates"]
                if measured<0.90*FRAMES:
                    result["gate_failures"].append(f"{sample['scenario']} run {sample['run']} · {measured}/{FRAMES} regional updates")
            if policy in NATIVE:
                v = {m["name"]: m["value"] for m in sample["metrics"]}
                if (v["decoded_frames"] != FRAMES or v["observed_decode_fps"] < 29.5
                        or v["on_time_frames"] < 0.95 * FRAMES
                        or sample["context"]["native_video"]["last_decoded_source_pts_us"] != (FRAMES - 1) * 1_000_000 // 30):
                    result["gate_failures"].append(
                        f"{sample['scenario']} run {sample['run']} · {v['observed_decode_fps']:.2f} fps"
                        f" · {v['on_time_frames']:g}/{FRAMES} frames on time")
                if "correct_overlay_frames" in v and v["correct_overlay_frames"] < 0.95 * FRAMES:
                    result["gate_failures"].append(f"{sample['scenario']} run {sample['run']} · "
                                                   f"{v['correct_overlay_frames']:g}/{FRAMES} correct overlays")
                if v["encoded_frames"] > v["desktop_frames"]:
                    measured_video = True
                    for metric, ceiling in (("forward_udp_rate", video_budget), ("timeline_luma_mse", max_timeline_mse)):
                        if ceiling is not None and v[metric] > ceiling:
                            result["gate_failures"].append(f"{sample['scenario']} run {sample['run']} · {metric} "
                                                           f"{v[metric]:.2f} > {ceiling:g}")
        if not measured_video and (video_budget is not None or max_timeline_mse is not None):
            raise ValueError("video bandwidth and quality gates require measured video or viewport updates")
        if max_trail_mse is not None and LAYERED not in report["metadata"]["options"]["scenes"]:
            raise ValueError("trail quality gate requires layered-panes")
        if budget is not None:
            if isinstance(budget, bool) or not isinstance(budget, (int, float)) or not math.isfinite(budget) or budget <= 0:
                raise ValueError("invalid stored office bandwidth budget")
            result["office_udp_budget_kbps"] = budget
            result["gate_failures"].extend(office_failures(report, budget))
        if baseline:
            previous = json.loads(baseline.read_text(encoding="utf-8"))
            result["baseline_sha256"] = digest(baseline)
            before = previous["metadata"].get("binary_sha256")
            after = report["metadata"].get("binary_sha256")
            result["same_binary"] = bool(before and before == after)
            result["max_regression_pct"] = limit
            result["comparison"] = strict_compare(report, previous, limit)
    except (OSError, ValueError, KeyError, TypeError) as error:
        result["gate_failures"].append(str(error))
    result["passed"] = not result["gate_failures"] and not any(
        r["status"] == "regression" for r in result.get("comparison", []))
    return result


def collect(args, output, report):
    env = {**os.environ, "CARGO_BUILD_JOBS": "1", "CARGO_TARGET_DIR": str(args.target_dir)}
    feature = "videotoolbox" if set(args.policies).intersection(NATIVE) else "hybrid"
    cmd = [os.environ.get("CARGO", "cargo"), "build", "--release", "--locked", "-j1",
           "-p", "mrd-codec-desktop", "--features", feature, "--example", "desktop_probe"]
    if args.offline:
        cmd.append("--offline")
    log = output / "build.log"
    if perf.capture_command(cmd, log, env, 900):
        raise RuntimeError(f"Cargo build failed, see {log.name}")
    suffix = ".exe" if os.name == "nt" else ""
    binary = args.target_dir / "release" / "examples" / ("desktop_probe" + suffix)
    report["metadata"]["binary_sha256"] = digest(binary)
    cases = [(s, p) for s in args.scenes for p in args.policies]
    for run in range(1, args.repeat + 1):
        shift = (run - 1) % len(cases)
        for scene, policy in cases[shift:] + cases[:shift]:
            case = f"desktop.{scene}.{policy}"
            log = output / f"{run:02d}-{case}.log"
            print(f"[{run}/{args.repeat}] {scene} {policy}", flush=True)
            sample = {"case": "desktop", "scenario": case, "run": run, "log": log.name}
            try:
                command = [str(binary), scene, policy]
                if args.link_kbps is not None:
                    command.append(str(args.link_kbps))
                    if args.reference_keys:
                        command.append("reference-keys")
                if args.frame_trace:
                    command.append("--frame-trace")
                if perf.capture_command(command, log, env, 90):
                    raise RuntimeError("probe exited with an error")
                measured, _ = perf.parse_output(log.read_text(encoding="utf-8"), [case])
                sample.update(measured[case])
                validate_sample(sample, scene, policy, link_kbps=args.link_kbps, reference_keys=args.reference_keys,
                                frame_trace=args.frame_trace)
                sample["status"] = "measured"
            except (OSError, ValueError, KeyError, RuntimeError, subprocess.TimeoutExpired) as error:
                sample.update(status="failed", reason=str(error))
            report["samples"].append(sample)


def render(report):
    meta = report["metadata"]
    opts = meta["options"]
    host = meta["host"]
    lines = ["# 1080p30 桌面编解码与传输", "",
             f"{meta['date']} · {host['model']} · {host['cpu']} · {host['platform']} {host['os_version']}",
             "", f"提交 `{meta['commit']}`，工作树{'含改动' if meta['dirty'] else '干净'}。"
             f" 每项 {opts['repeat']} 轮，每轮 8 秒，输入 240 帧。每轮独立进程，首帧计入。", "",
             "| 场景 | 方案 | 前向 UDP Kbps | 编码 Kbps | 实际解码 fps | 按时帧 / 240 | 新字正确 / 48 | Y / UV 均方误差 | 计划到解码 P95 ms |",
             "|---|---|---:|---:|---:|---:|---:|---:|---:|"]
    by_case = {}
    for r in report["summary"]:
        by_case.setdefault(r["scenario"], {})[r["metric"]] = r["median"]
    for scene in opts["scenes"]:
        for policy in opts["policies"]:
            values = by_case.get(f"desktop.{scene}.{policy}")
            if values is None:
                continue
            glyphs = f"{values['correct_glyphs']:.0f}" if scene == "typing" else "—"
            lines.append(f"| {scene} | {policy} | {values['forward_udp_rate']:.1f} | {values['codec_rate']:.1f} | "
                         f"{values['observed_decode_fps']:.2f} | {values['on_time_frames']:g} | {glyphs} | "
                         f"{values['luma_mse']:.3f} / {values['chroma_mse']:.3f} | {values['scheduled_to_decode_p95']:.2f} |")
    native_rows = [s for s in report["samples"] if s["status"] == "measured" and s.get("context", {}).get("native_video")]
    if native_rows:
        lines.extend(["", "## 视频分辨率、丢帧与画质", "",
                      "| 场景及策略 | 轮次 | 视频编码尺寸 | 视频回调帧 | 重复显示 / 首帧前无图 | 时间线上 Y / UV 均方误差 | 最高一秒前向 Kbps |",
                      "|---|---:|---|---:|---:|---:|---:|"])
        for sample in native_rows:
            ctx = sample["context"]
            video = ctx["native_video"]
            v = {m["name"]: m["value"] for m in sample["metrics"]}
            resolution = ("×".join(str(n) for n in video["coded_dimensions"]) if v["h264_frames"]
                          else "自研空间编码" if v["encoded_frames"] > v["desktop_frames"] else "全程无损桌面")
            burst = max(ctx["forward_udp_bytes_by_media_second"]) * 8 / 1000
            lines.append(f"| {sample['scenario']} | {sample['run']} | {resolution} | {video['verified_video_callback_frames']} | "
                         f"{v['held_source_frames']:g} / {v['initial_no_picture_frames']:g} | "
                         f"{v['timeline_luma_mse']:.2f} / {v['timeline_chroma_mse']:.2f} | {burst:.1f} |")
        lines.extend(["", "时间线质量在编码器跳过输入时，将接收端上一张实际解码画面与当前源帧比较。首次解码前无图的样本单列。"
                      "桌面以全分辨率核验，半尺寸视频先还原至源画布再比较。逐帧截止时间另行统计。"])
    viewport_rows = [s for s in native_rows if "viewport" in s["context"]]
    if viewport_rows:
        lines.extend(["", "## 平移补偿与局部画面更新", "",
                      "| 场景及策略 | 轮次 | 确认平移输入 | 精确 / 采样更新帧 | 空间参考帧采样步长及次数 | 正确移动标记 / 240 |",
                      "|---|---:|---:|---:|---|---:|"])
        for sample in viewport_rows:
            vp = sample["context"]["viewport"]
            marks = next((f"{m['value']:g}" for m in sample["metrics"] if m["name"] == "correct_overlay_frames"), "—")
            steps = "，".join(f"{k}×{n}" for k,n in vp["spatial_key_steps"].items()) or "—"
            lines.append(f"| {sample['scenario']} | {sample['run']} | {vp['moving_inputs']} | "
                         f"{vp['exact_updates']} / {vp['sampled_updates']} | {steps} | {marks} |")
    regional_rows=[s for s in viewport_rows if "regional" in s["context"]["viewport"]]
    if regional_rows:
        lines.extend(["","## 分区运动与遮挡","",
                      "| 场景及策略 | 轮次 | 分区更新帧 | 最多位移方向 | 最大位移表 B | 32 / 64 / 128 像素块帧数 | 预算恢复帧 | 旧标记区域 Y 误差 |",
                      "|---|---:|---:|---:|---:|---|---:|---:|"])
        for sample in regional_rows:
            r=sample["context"]["viewport"]["regional"]
            trail=next((f"{m['value']:.2f}" for m in sample["metrics"] if m["name"]=="overlay_trail_luma_mse"),"—")
            tiles=" / ".join(map(str,r["tile_counts"]))
            lines.append(f"| {sample['scenario']} | {sample['run']} | {r['decoded_updates']} | {r['max_vectors']} | "
                         f"{r['largest_field_bytes']} | {tiles} | {r['repair_keys']} | {trail} |")
    if opts.get("frame_trace"):
        lines.extend(["", "## 逐帧诊断", "",
                      "| 场景及策略 | 轮次 | 超时的源帧（从 0 开始） |",
                      "|---|---:|---|"])
        for sample in report["samples"]:
            if sample["status"] == "measured":
                ctx = sample["context"]
                groups = timing.late_ranges(ctx["frame_trace"]["frames"], opts["fps"])
                ranges = "、".join(str(a) if a == b else f"{a}–{b}" for a, b in groups)
                lines.append(f"| {sample['scenario']} | {sample['run']} | {ranges or '无'} |")
    mixed = [s for s in report["samples"] if s["status"] == "measured"
             and s["scenario"] in {f"desktop.mixed.{p}" for p in ADAPTIVE}]
    if mixed:
        lines.extend(["", "## 连续场景中的实际切换", ""])
        for sample in mixed:
            ctx = sample["context"]
            switches = " → ".join(f"{e['source_frame']} 帧 {e['mode']}" for e in ctx["mode_changes"])
            windows = "、".join(f"{n * 8 / 1000:.0f}" for n in ctx["forward_udp_bytes_by_media_second"])
            lines.append(f"- {ctx['actual']} 第 {sample['run']} 轮，{switches}。逐秒前向 UDP 为 {windows} Kbps。")
    lines += ["", "QUIC 两端绑定 IPv4 回环。UDP 字节取自发送端连接计数器，含协议开销和重传。"
              "前向和反向分计，握手预热完成后开始，采样含首帧和末帧确认。分母为 8 秒媒体时长。", "",
              "源时间轴按 30 Hz 调度。实际 fps 使用解码帧数和墙钟耗时。按时交付指下一输入时刻前完成解码。"
              "质量核验在解码计时终点之后进行，CPU 包含两端、合成和画质检查。", "",
              "无损桌面帧核对全部 NV12 字节。H.264 与平移更新在还原的画面上用轮换网格采样 Y/U/V，"
              "另外逐笔画检查打字样本。每个数字需在出现后的五帧内正确解码一次。", "",
              "JSON 保留每轮质量、收发计数与编码、传输、解码、计划到解码 P50/P95/P99。"
              "CSV 提供每项的中位数、范围和样本数。"]
    if "office_udp_budget_kbps" in report:
        lines.extend(["", f"自动策略的静止、打字、滚动三项前向 UDP 中位数上限为 {report['office_udp_budget_kbps']:g} Kbps。"])
    if opts.get("link_kbps"):
        lines.extend(["",f"测试连接前向容量实际限制为 {opts['link_kbps']} Kbps。每个 UDP 包逐个等待自身发送时长后才转交接收端，"
                      "反向 ACK 直接转发。原始数据保存转发包数、字节数、最低串行发送耗时和实际耗时。"])
    failures = [f"{s.get('scenario',s['case'])} {s['reason']}" for s in report["samples"] if s["status"] != "measured"]
    failures += report.get("gate_failures", [])
    if "comparison" in report:
        regressions = [c for c in report["comparison"] if c["status"] == "regression"]
        lines.extend(["", f"基线已比较 {len(report['comparison'])} 项，有 {len(regressions)} 项超过阈值。"])
        if report.get("same_binary"):
            lines.append("两次测试的可执行文件 SHA-256 相同，超阈值项反映同一构建的复跑差异。")
        failures += [f"{c['scenario']} {c['metric']} · {c['baseline']:.4g} → {c['current']:.4g}" for c in regressions]
    if failures:
        lines.extend(["", "## 未通过", "", *[f"- {message}" for message in failures]])
    return "\n".join(lines) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scenes", nargs="+", choices=SCENES, default=DEFAULT_SCENES)
    parser.add_argument("--policies", nargs="+", choices=POLICIES, default=POLICIES[:3])
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--link-kbps", type=int, help="serialize this ephemeral connection's forward UDP datagrams at this capacity")
    parser.add_argument("--reference-keys", action="store_true", help="retain the level-1 desktop keyframe on the shaped link for comparison")
    parser.add_argument("--frame-trace", action="store_true", help="record all per-input timestamps and observed forward-link service intervals")
    parser.add_argument("--target-dir", type=Path, default=ROOT / "target")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--max-regression-pct", type=float, default=15)
    parser.add_argument("--office-udp-kbps", type=float, help="maximum median for adaptive static, typing and scroll")
    parser.add_argument("--video-udp-kbps", type=float, help="maximum trial-average forward UDP Kbps for video or viewport updates")
    parser.add_argument("--max-timeline-luma-mse", type=float, help="maximum timeline luma MSE for video or viewport updates")
    parser.add_argument("--max-trail-luma-mse", type=float, help="maximum exposed overlay trail luma MSE on layered-panes")
    parser.add_argument("--render", type=Path)
    parser.add_argument("--check-report", type=Path, help="validate saved trials and apply gates without rebuilding")
    parser.add_argument("--compare-policies", nargs=2, metavar=("REFERENCE","CANDIDATE"), choices=POLICIES,
                        help="include paired per-trial differences from the same saved report")
    args = parser.parse_args(argv)
    if args.compare_policies and not args.check_report:
        parser.error("--compare-policies requires --check-report")
    if args.frame_trace and (args.check_report or args.render):
        parser.error("--frame-trace is a collection option; saved reports retain their trace setting")
    if args.link_kbps is not None and (not 0 < args.link_kbps <= 2**32 - 1 or args.check_report or args.render):
        parser.error("--link-kbps takes a positive 32-bit collection rate; offline reports retain their measured link")
    if args.reference_keys and args.link_kbps is None:
        parser.error("--reference-keys requires a measured link capacity")
    if args.render:
        print(render(json.loads(args.render.read_text(encoding="utf-8"))), end="")
        return 0
    if (not 1 <= args.repeat <= 30 or len(set(args.scenes)) != len(args.scenes)
            or len(set(args.policies)) != len(args.policies)
            or not math.isfinite(args.max_regression_pct) or args.max_regression_pct < 0):
        parser.error("invalid repeat, duplicate cases or invalid regression threshold")
    if args.office_udp_kbps is not None and (not math.isfinite(args.office_udp_kbps) or args.office_udp_kbps <= 0):
        parser.error("office budget must be finite and positive")
    for value in (args.video_udp_kbps, args.max_timeline_luma_mse,args.max_trail_luma_mse):
        if value is not None and (not math.isfinite(value) or value < 0):
            parser.error("video bandwidth and quality limits must be finite and nonnegative")
    if args.check_report:
        try:
            saved = json.loads(args.check_report.read_text(encoding="utf-8"))
            budget = args.office_udp_kbps if args.office_udp_kbps is not None else saved.get("office_udp_budget_kbps")
            video_budget = args.video_udp_kbps if args.video_udp_kbps is not None else saved.get("video_udp_budget_kbps")
            quality_limit = args.max_timeline_luma_mse if args.max_timeline_luma_mse is not None else saved.get("max_timeline_luma_mse")
            trail_limit = args.max_trail_luma_mse if args.max_trail_luma_mse is not None else saved.get("max_trail_luma_mse")
            receipt = evaluate(saved, args.baseline, args.max_regression_pct, budget, video_budget, quality_limit,trail_limit)
            receipt["report_sha256"] = digest(args.check_report)
            if args.compare_policies:
                receipt["paired_comparison"] = paired_policies(saved, *args.compare_policies)
        except (OSError, ValueError, TypeError, KeyError) as error:
            receipt = {"passed": False, "gate_failures": [str(error)]}
        print(json.dumps(receipt, ensure_ascii=False, allow_nan=False))
        return int(not receipt["passed"])
    if set(args.policies).intersection(NATIVE) and sys.platform != "darwin":
        parser.error("VideoToolbox collection requires macOS hardware")
    if args.office_udp_kbps is not None and (
        not set(args.policies).intersection(ADAPTIVE) or not {"static", "typing", "scroll"} <= set(args.scenes)):
        parser.error("office budget needs a positive rate and all three office scenes with adaptive")
    args.target_dir = args.target_dir.resolve()
    output = (args.output or ROOT / "target" / "desktop-bandwidth" /
              datetime.now().strftime("%Y%m%d-%H%M%S-%f")).resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {"schema_version": 1, "metadata": metadata(args), "samples": [], "gate_failures": []}
    try:
        collect(args, output, report)
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        report["samples"].append({"case": "setup", "status": "failed", "reason": str(error)})
    report["summary"] = perf.aggregate(report["samples"])
    report.update(evaluate(report, args.baseline, args.max_regression_pct, args.office_udp_kbps,
                           args.video_udp_kbps, args.max_timeline_luma_mse,args.max_trail_luma_mse))
    perf.persist(output, report, render)
    print(output / "report.md", flush=True)
    return int(not report["passed"])


if __name__ == "__main__":
    sys.exit(main())
