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
import subprocess
import sys

import run_kernel_performance as perf

ROOT = perf.ROOT
SCENES = ("static", "typing", "scroll", "motion", "mixed")
POLICIES = ("h264-8m", "h264-500k", "adaptive", "desktop", "desktop-spans")
CORPUS = "tests/benchmarks/fixtures/desktop_scenes.rs"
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


def validate_sample(sample, scene, policy, resources=None):
    contracts = {name: signature for signature, names in BASE_METRICS.items() for name in names}
    if resources is None:
        resources = os.name == "posix"
    if resources:
        contracts.update(fixture_cpu=("%_one_core", "lower"), fixture_peak_rss=("MiB", "lower"))
    if scene == "typing":
        contracts.update(correct_glyphs=("glyphs", "higher"), glyph_errors=("samples", "lower"))
    actual = {m["name"]: (m["unit"], m["direction"]) for m in sample["metrics"]}
    if actual != contracts or len(sample["metrics"]) != len(contracts):
        raise ValueError(f"invalid metric contract for {scene}/{policy}")
    v = {m["name"]: m["value"] for m in sample["metrics"]}
    ctx = sample["context"]
    if (ctx.get("width"), ctx.get("height"), ctx.get("target_pace_hz"), ctx.get("frame_count"),
        ctx.get("source"), ctx.get("actual"), ctx.get("transport")) != (
            1920, 1080, 30, FRAMES, "desktop-nv12-v1", policy, "quic.persistent.loopback"):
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
    windows = ctx.get("forward_udp_bytes_by_media_second", [])
    if (v["desktop_frames"] + v["h264_frames"] != v["encoded_frames"] or len(windows) != FRAMES // 30
            or any(not isinstance(n, int) or n < 0 for n in windows) or sum(windows) != v["forward_udp_bytes"]):
        raise ValueError("mode or one-second UDP totals disagree with the measured stream")
    office = scene in ("static", "typing", "scroll")
    if (policy.startswith("desktop") or (policy == "adaptive" and office)) and (
        v["decoded_frames"] != FRAMES or v["luma_mse"] != 0 or v["chroma_mse"] != 0
        or v["desktop_frames"] != FRAMES
        or (scene == "typing" and (v["correct_glyphs"] != 48 or v["glyph_errors"] != 0))
    ):
        raise ValueError("lossless reconstruction or typing coverage failed")
    if policy == "adaptive" and scene == "mixed":
        if [event["mode"] for event in ctx.get("mode_changes", [])] != ["Desktop", "H264", "Desktop"]:
            raise ValueError("mixed trial failed to enter video and recover lossless desktop")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def metadata(args):
    probe = ROOT / "crates/mrd-codec-desktop"
    files = [ROOT / CORPUS, Path(__file__).resolve(), ROOT / "Cargo.lock",
             ROOT / "crates/mrd-transport-quic-quinn/src/lib.rs", probe / "Cargo.toml",
             *sorted(probe.rglob("*.rs")), *sorted((ROOT / "crates/mrd-encode-openh264/src").glob("*.rs"))]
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
                    "pace": "scheduled", "transport": "quic.persistent.loopback",
                    "corpus_sha256": digest(ROOT / CORPUS), "rustc": rustc, "build_flags": build_flags},
    }


def validate_report(r):
    opts = r["metadata"]["options"]
    if (r["schema_version"] != 1 or opts.get("suite") != SUITE
            or not set(opts["scenes"]) <= set(SCENES) or not set(opts["policies"]) <= set(POLICIES)):
        raise ValueError("unsupported desktop measurement contract")
    resources = r["metadata"]["host"]["platform"] != "win32"
    expected = {(f"desktop.{s}.{p}", n) for s in opts["scenes"] for p in opts["policies"]
                for n in range(1, opts["repeat"] + 1)}
    measured = [(s.get("scenario"), s.get("run")) for s in r["samples"] if s["status"] == "measured"]
    if (not expected or len(measured) != len(r["samples"])
            or set(measured) != expected or len(measured) != len(expected)):
        raise ValueError("baseline comparison needs complete, unique trials for each scene and policy")
    for s in r["samples"]:
        _, scene, policy = s["scenario"].split(".")
        validate_sample(s, scene, policy, resources=resources)
    recomputed = perf.aggregate(r["samples"])
    if r["summary"] != recomputed:
        raise ValueError("stored summary disagrees with measured trials")
    return [(row["case"], row["scenario"], row["metric"], row["unit"], row["direction"])
            for row in recomputed]


def strict_compare(report, previous, limit):
    if validate_report(report) != validate_report(previous):
        raise ValueError("baseline changed the set of metrics or their units or directions")
    comparison = perf.compare(report, previous, limit)
    if not comparison or any(c["status"] == "different_actual_workload" for c in comparison):
        raise ValueError("baseline has no complete comparison for this workload")
    return comparison


def office_failures(report, budget):
    scenarios = {f"desktop.{s}.adaptive" for s in ("static", "typing", "scroll")}
    rates = {r["scenario"]: r["median"] for r in report["summary"]
             if r["scenario"] in scenarios and r["metric"] == "forward_udp_rate"}
    if rates.keys() != scenarios:
        return ["office gate requires measured adaptive static, typing and scroll trials"]
    failures = [f"{name} UDP {rate:.1f} > {budget:g} Kbps" for name, rate in rates.items() if rate > budget]
    for s in report["samples"]:
        if s.get("scenario") in scenarios and s["status"] == "measured":
            v = {m["name"]: m["value"] for m in s["metrics"]}
            if v["observed_decode_fps"] < 29.5 or v["on_time_frames"] < 0.95 * FRAMES:
                failures.append(f"{s['scenario']} run {s['run']} · {v['observed_decode_fps']:.2f} fps"
                                f" · {v['on_time_frames']:g}/{FRAMES} frames on time")
    return failures


def evaluate(report, baseline, limit, budget):
    result = {"gate_failures": []}
    try:
        validate_report(report)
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
    cmd = [os.environ.get("CARGO", "cargo"), "build", "--release", "--locked", "-j1",
           "-p", "mrd-codec-desktop", "--features", "hybrid", "--example", "desktop_probe"]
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
                if perf.capture_command([str(binary), scene, policy], log, env, 90):
                    raise RuntimeError("probe exited with an error")
                measured, _ = perf.parse_output(log.read_text(encoding="utf-8"), [case])
                sample.update(measured[case])
                validate_sample(sample, scene, policy)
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
    mixed = [s for s in report["samples"] if s["status"] == "measured" and s["scenario"] == "desktop.mixed.adaptive"]
    if mixed:
        lines.extend(["", "## 连续场景中的实际切换", ""])
        for sample in mixed:
            ctx = sample["context"]
            switches = " → ".join(f"{e['source_frame']} 帧 {e['mode']}" for e in ctx["mode_changes"])
            windows = "、".join(f"{n * 8 / 1000:.0f}" for n in ctx["forward_udp_bytes_by_media_second"])
            lines.append(f"- 第 {sample['run']} 轮，{switches}。逐秒前向 UDP 为 {windows} Kbps。")
    lines += ["", "QUIC 两端绑定 IPv4 回环。UDP 字节取自发送端连接计数器，含协议开销和重传。"
              "前向和反向分计，握手预热完成后开始，采样含首帧和末帧确认。分母为 8 秒媒体时长。", "",
              "源时间轴按 30 Hz 调度。实际 fps 使用解码帧数和墙钟耗时。按时交付指下一输入时刻前完成解码。"
              "质量核验在解码计时终点之后进行，CPU 包含两端、合成和画质检查。", "",
              "自研格式逐帧核对全部 NV12 字节。H.264 对已解码帧用轮换网格采样 Y/U/V，"
              "另外逐笔画检查打字样本。每个数字需在出现后的五帧内正确解码一次。", "",
              "JSON 保留每轮质量、收发计数与编码、传输、解码、计划到解码 P50/P95/P99。"
              "CSV 提供每项的中位数、范围和样本数。"]
    if "office_udp_budget_kbps" in report:
        lines.extend(["", f"自动策略的静止、打字、滚动三项前向 UDP 中位数上限为 {report['office_udp_budget_kbps']:g} Kbps。"])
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
    parser.add_argument("--scenes", nargs="+", choices=SCENES, default=SCENES)
    parser.add_argument("--policies", nargs="+", choices=POLICIES, default=POLICIES[:3])
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--target-dir", type=Path, default=ROOT / "target")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--max-regression-pct", type=float, default=15)
    parser.add_argument("--office-udp-kbps", type=float, help="maximum median for adaptive static, typing and scroll")
    parser.add_argument("--render", type=Path)
    parser.add_argument("--check-report", type=Path, help="validate saved trials and apply gates without rebuilding")
    args = parser.parse_args(argv)
    if args.render:
        print(render(json.loads(args.render.read_text(encoding="utf-8"))), end="")
        return 0
    if (not 1 <= args.repeat <= 30 or len(set(args.scenes)) != len(args.scenes)
            or len(set(args.policies)) != len(args.policies)
            or not math.isfinite(args.max_regression_pct) or args.max_regression_pct < 0):
        parser.error("invalid repeat, duplicate cases or invalid regression threshold")
    if args.office_udp_kbps is not None and (not math.isfinite(args.office_udp_kbps) or args.office_udp_kbps <= 0):
        parser.error("office budget must be finite and positive")
    if args.check_report:
        try:
            saved = json.loads(args.check_report.read_text(encoding="utf-8"))
            budget = args.office_udp_kbps if args.office_udp_kbps is not None else saved.get("office_udp_budget_kbps")
            receipt = evaluate(saved, args.baseline, args.max_regression_pct, budget)
            receipt["report_sha256"] = digest(args.check_report)
        except (OSError, ValueError, TypeError, KeyError) as error:
            receipt = {"passed": False, "gate_failures": [str(error)]}
        print(json.dumps(receipt, ensure_ascii=False, allow_nan=False))
        return int(not receipt["passed"])
    if args.office_udp_kbps is not None and (
        "adaptive" not in args.policies or not {"static", "typing", "scroll"} <= set(args.scenes)):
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
    report.update(evaluate(report, args.baseline, args.max_regression_pct, args.office_udp_kbps))
    perf.persist(output, report, render)
    print(output / "report.md", flush=True)
    return int(not report["passed"])


if __name__ == "__main__":
    sys.exit(main())
