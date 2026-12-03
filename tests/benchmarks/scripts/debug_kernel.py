#!/usr/bin/env python3
"""Measure and inspect isolated Rdesk capabilities and signed LAN pipelines."""

import argparse
import json
from pathlib import Path
import sys
from uuid import uuid4

import run_kernel_performance as runner


COMPONENT_METRICS = {
    "loader": ("process_preflight", "verify_open", "verify_map_query", "cached_query_mean"),
    "capture": ("fresh_fps", "capture_call_p95", "duplicate_timestamps", "capture_errors"),
    "codec": ("roundtrip_fps", "encode_call_p95", "decode_call_p95", "mean_compressed_bytes"),
    "input": ("delivery_latency_p95", "delivery_latency_p99", "observed_rate"),
    "audio": ("capture_startup", "playback_startup", "callback_jitter_p95", "playout_underruns"),
    "transport": ("control_rtt_p95", "bulk_duplex_payload_goodput", "transport_dropped", "transport_backpressured"),
}
PIPELINE_METRICS = (
    "request_to_first_decoded_observed", "approval_to_first_decoded_observed", "received_fps", "decoded_fps",
    "dropped_frames", "sequence_gap_drops", "decode_error_drops", "sender_repeated_latest_frames",
    "sender_encoded_bitrate", "fixture_process_cpu", "fixture_process_peak_rss",
)
STAGE_PROBES = {
    "sender.capture": "capture", "sender.prepare": "codec", "sender.encode": "codec",
    "receiver.reassemble": "transport", "receiver.decode": "codec", "receiver.record": None,
}
PIPELINE_OVERVIEW = (
    "request_to_first_decoded_observed", "decoded_fps", "dropped_frames", "sender_encoded_bitrate",
    "fixture_process_cpu",
)


def read_report(path):
    report = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(report, dict) or report.get("schema_version") != 1:
        raise ValueError(f"unsupported benchmark report schema: {path}")
    return report


def display_value(row):
    return f"{row['median']:.4g} {row['unit']} [{row['min']:.4g}–{row['max']:.4g}], n={row['n']}"


def metrics_table(rows, names):
    selected = [row for row in rows if row["metric"] in names]
    if not selected:
        return []
    return ["| 指标 | 中位数 [范围] |", "| --- | --- |", *(
        f"| `{row['metric']}` | {display_value(row)} |"
        for row in sorted(selected, key=lambda row: names.index(row["metric"]))
    ), ""]


def actual_format(actual):
    width, height, fps = (actual.get(field) for field in ("width", "height", "fps"))
    dimensions = f"{width}×{height} @{fps} FPS" if all((width, height, fps)) else "尺寸或帧率未记录"
    details = (actual.get(field) for field in ("route", "codec", "encoder", "decoder", "capture_memory_path"))
    return " · ".join((dimensions, *(f"`{value}`" for value in details if value)))


def pipeline_details(rows, samples):
    lines = []
    actuals = [s.get("context", {}).get("actual", {}) for s in samples]
    for actual in dict.fromkeys(map(actual_format, actuals)):
        lines.append(f"实际协商 {actual}")
    lines.append("")
    lines.extend(metrics_table(rows, PIPELINE_METRICS))
    p95 = {row["metric"].removesuffix(".p95"): row for row in rows
           if row["metric"].endswith(".p95") and row["unit"] == "ms"}
    indexed = {row["metric"]: row for row in rows}
    budget = set(a.get("fps") for a in actuals)
    target = next(iter(budget)) if len(budget) == 1 else None
    if target:
        lines.extend([f"按协商 {target} FPS，单帧间隔 {1000 / target:.2f} ms。各阶段可异步重叠。", ""])
    if p95:
        lines.extend(["| 阶段 | P50 中位数 | P95 中位数 [范围] | P99 中位数 | 每轮阶段样本数 |",
                      "| --- | ---: | ---: | ---: | ---: |"])
        for stage, row in sorted(p95.items(), key=lambda pair: (-pair[1]["median"], pair[0])):
            values = (indexed.get(f"{stage}.{pct}", {}).get("median") for pct in ("p50", "p99"))
            p50, p99 = (f"{value:.4g} ms" if value is not None else "—" for value in values)
            counts = [sample.get("context", {}).get("stage_sample_counts", {}).get(stage) for sample in samples]
            coverage = "/".join("—" if count is None else str(count) for count in counts)
            lines.append(f"| `{stage}` | {p50} | {display_value(row)} | {p99} | {coverage} |")
        lines.append("")
    work = sorted((stage for stage in p95 if stage in STAGE_PROBES), key=lambda stage: -p95[stage]["median"])
    if work:
        stage = work[0]
        process_p95 = p95[stage]["median"]
        followup = STAGE_PROBES[stage]
        next_probe = f"。可运行 `component {followup}` 复测独立能力" if followup else ""
        lines.extend([f"已观测的处理阶段中，`{stage}` 的 P95 最高，为 {process_p95:.4g} ms{next_probe}。", ""])
    if target and (decoded := indexed.get("decoded_fps")) and decoded["min"] < 0.95 * target:
        lines.extend([f"至少一轮解码帧率低于协商帧率的 95%，最低 {decoded['min']:.4g} FPS。"
                      "结合接收帧率、发送重复帧和丢帧计数定位供帧不足或接收端积压。", ""])
    if "receiver.read" in p95:
        lines.extend(["`receiver.read` 含等待下一帧的时间，阶段值也会受发送节奏影响。", ""])
    if any(actual.get("transport_mux") for actual in actuals) and not any(
            name in p95 for name in ("sender.send_reliable", "sender.send_datagram")):
        lines.extend(["异步 QUIC 复用缺少逐帧发送耗时。可运行 `component transport` 复测回环 RTT 和吞吐。", ""])
    lines.extend(["测量截至接收端解码，所列阶段不覆盖物理屏幕呈现。", ""])
    return lines


def summarize(report, selection=None, comparison=()):
    samples = [sample for sample in report["samples"] if selected(sample["case"], selection)]
    other = [sample for sample in samples if sample["status"] != "measured"]
    measured = [sample for sample in samples if sample["status"] == "measured"]
    groups = {}
    for row in report["summary"]:
        if selected(row["case"], selection):
            groups.setdefault((row["case"], row["scenario"]), []).append(row)
    host = report["metadata"]["host"]
    flags = report["metadata"]["options"]
    lines = ["# Rdesk 内核优化调试", "",
             f"- 主机 {host.get('model', '')} · {host.get('cpu', '')} · `{flags.get('profile', '')}` · `{flags.get('bundle', 'full')}`",
             f"- 已测 {len(measured)} · 跳过 {sum(r['status'] == 'skipped' for r in other)} · 失败 {sum(r['status'] == 'failed' for r in other)}",
             ""]
    pipelines = [(case, rows) for (case, _), rows in groups.items() if case.startswith("session.")]
    if len(pipelines) > 1:
        lines.extend(["## 流水线对照", "",
                      "| 工作负载 | 请求到首帧 | 解码帧率 | 丢帧 | 编码码率 | CPU |",
                      "| --- | ---: | ---: | ---: | ---: | ---: |"])
        for case, rows in pipelines:
            values = {row["metric"]: f"{row['median']:.4g} {row['unit']}" for row in rows}
            readings = " | ".join(values.get(name, "—") for name in PIPELINE_OVERVIEW)
            lines.append(f"| `{case}` | {readings} |")
        lines.extend(["", "表中为各轮中位数。每项的协商分辨率、编码和实际后端见下文。", ""])
    for (case, scenario), rows in groups.items():
        is_pipeline = case.startswith("session.")
        lines.extend([f"## `{case if is_pipeline else scenario}`", ""])
        if is_pipeline:
            lines.extend(pipeline_details(rows, [sample for sample in measured if sample["case"] == case]))
        else:
            lines.extend(metrics_table(rows, COMPONENT_METRICS.get(case.partition(".")[0], ())))
    if other:
        lines.extend(["## 跳过与失败", ""])
        lines.extend(f"- `{sample['case']}` {sample.get('reason', '')}" for sample in other)
        lines.append("")
    if comparison:
        lines.extend(["## 同负载基线", ""])
        regressions = [row for row in comparison if row["status"] == "regression"]
        comparable = sum(row["status"] != "different_actual_workload" for row in comparison)
        lines.extend([f"比较 {comparable} 项 · 实际负载不符 {len(comparison) - comparable} 项 · 退化 {len(regressions)} 项", ""])
        for row in regressions:
            change = (f"{row['worse_pct']:.1f}%" if row["worse_pct"] is not None else "基线为 0")
            lines.append(f"- `{row['case']} / {row['scenario']} / {row['metric']}` "
                         f"{row['baseline']:.4g} → {row['current']:.4g}（{change}）")
        lines.append("")
    if not measured:
        lines.extend(["没有可用于调试的实测数据。", ""])
    return "\n".join(lines), bool(measured)


def selected(case, selection):
    return selection is None or case.split(".", 1)[0] in (selection, "setup", "report")


def live(args, parser):
    group = args.capability if args.mode == "component" else "session"
    bundle = args.bundle or ("full" if group == "audio" else "remote-control")
    if bundle == "remote-control" and group == "audio":
        parser.error("the remote-control package does not include audio; choose --bundle full")
    output = args.output or runner.ROOT / "target" / "kernel-debug-reports" / uuid4().hex[:12]
    batch = ["--only", group, f"--output={output}", f"--profile={args.build_profile}",
             f"--repeat={args.repeat}", f"--sample-secs={args.sample_secs}",
             f"--warmup-secs={args.warmup_secs}", f"--jobs={args.jobs}"]
    if args.target_dir:
        batch.append(f"--target-dir={args.target_dir}")
    if bundle == "remote-control":
        batch.append("--remote-control")
    if args.offline:
        batch.append("--offline")
    if args.no_build:
        batch.append("--no-build")
    if args.capture_source:
        batch.append(f"--capture-source={args.capture_source}")
    if group == "session":
        if args.source == "native" and not args.capture_source:
            parser.error("a native pipeline requires --capture-source")
        if args.source == "synthetic" and args.capture_source:
            parser.error("--capture-source is only used for a native pipeline")
        codecs = args.codec or (["h264"] if args.session_profile else ["auto"])
        if args.session_profile and codecs == ["auto"]:
            parser.error("the automatic codec path negotiates its own profile; specify h264 or hevc to fix the profile")
        batch.extend(("--session-profiles", *(args.session_profile or ["720p30"]),
                      "--session-kinds", args.source, "--session-codecs", *codecs))
    elif args.capture_source and group != "capture":
        parser.error("--capture-source is only used for capture or a native pipeline")
    if group in ("audio", "input") or args.capture_source:
        batch.append("--native")
    if group != "capture" or args.capture_source:
        batch.append("--require-complete")
    if args.baseline:
        batch.extend((f"--baseline={args.baseline}", f"--max-regression-pct={args.max_regression_pct}"))
    exit_code = runner.main(batch)
    report = read_report(output / "results.json")
    condensed, measured = summarize(report, group, report.get("comparison", ()))
    output_file = output / "debug.md"
    output_file.write_text(condensed + "\n", encoding="utf-8")
    print(condensed, end="")
    print(f"\n{output_file.resolve()}")
    return exit_code or int(not measured)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    options = argparse.ArgumentParser(add_help=False)
    options.add_argument("--baseline", type=Path, help="results.json from the same command and machine")
    options.add_argument("--max-regression-pct", type=float, default=15.0)
    build = argparse.ArgumentParser(parents=[options], add_help=False)
    build.add_argument("--bundle", choices=("remote-control", "full"))
    build.add_argument("--build-profile", choices=("release", "debug"), default="release")
    build.add_argument("--target-dir", type=Path)
    build.add_argument("--output", type=Path)
    build.add_argument("--sample-secs", type=int, default=6)
    build.add_argument("--warmup-secs", type=int, default=2)
    build.add_argument("--repeat", type=int, default=3)
    build.add_argument("--jobs", type=int, default=2)
    build.add_argument("--capture-source", help="local macos:display:0x… ID")
    build.add_argument("--offline", action="store_true")
    build.add_argument("--no-build", action="store_true", help="reuse the existing signed package")
    component = modes.add_parser("component", parents=[build], help="run one isolated capability family")
    component.add_argument("capability", choices=COMPONENT_METRICS)
    pipeline = modes.add_parser("pipeline", parents=[build], help="run an attended LAN fixture")
    pipeline.add_argument("--source", choices=runner.SESSION_KINDS, default="synthetic")
    pipeline.add_argument("--session-profile", choices=runner.SESSION_PROFILES, action="append")
    pipeline.add_argument("--codec", choices=runner.SESSION_CODECS, action="append",
                          help="auto negotiates the whole profile; repeat h264 and hevc for a fixed-profile A/B run")
    inspect = modes.add_parser("inspect", parents=[options], help="inspect an existing kernel performance report")
    inspect.add_argument("results", type=Path)
    inspect.add_argument("--only", choices=runner.GROUPS)
    args = parser.parse_args(argv)
    if not 0 <= args.max_regression_pct < float("inf"):
        parser.error("regression limit must be finite and non-negative")
    try:
        if args.mode != "inspect":
            return live(args, parser)
        report = read_report(args.results)
        comparison = (runner.compare(report, read_report(args.baseline), args.max_regression_pct)
                      if args.baseline else report.get("comparison", ()))
        comparison = [row for row in comparison if selected(row["case"], args.only)]
        if args.baseline and not any(row["status"] != "different_actual_workload" for row in comparison):
            raise ValueError("no comparable metrics in baseline for the selected workload")
        condensed, measured = summarize(report, args.only, comparison)
        print(condensed, end="")
        return int(not measured or any(sample["status"] == "failed" and selected(sample["case"], args.only)
                                       for sample in report["samples"])
                   or any(row["status"] == "regression" for row in comparison))
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"{parser.prog}: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
