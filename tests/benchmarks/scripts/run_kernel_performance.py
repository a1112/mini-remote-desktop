#!/usr/bin/env python3
"""Build and measure the signed Rdesk kernel without installing it."""

import argparse
import csv
from dataclasses import dataclass, field
from datetime import datetime
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import sys
import time
import uuid

ROOT = Path(__file__).resolve().parents[3]
PREFIX = "MRD_PERF_RESULT "
SKIP_PREFIX = "MRD_PERF_SKIP "
TOKEN = re.compile(r"^[a-zA-Z0-9_.-]+$")
DISPLAY = re.compile(r"^macos:display:0x[0-9a-fA-F]+$")
LIBTEST_PREFIX = re.compile(r"^test [A-Za-z0-9_:]+ \.\.\. ")
REQUIRED_ROLES = {
    "resident": 4, "openh264": 3, "capture": 8, "input": 16,
    "audio": 32, "hardware-codec": 64, "transport": 128,
}
REMOTE_CONTROL_NAMESPACE = "mrd-remote-control"
GROUPS = ("loader", "capture", "codec", "input", "audio", "transport", "session")
SESSION_PROFILES = ("360p30", "720p30", "1080p60")
SESSION_KINDS = ("synthetic", "native")
SESSION_CODECS = ("auto", "h264", "hevc")
WORKLOAD_FIELDS = (
    "actual", "requested", "width", "height", "source", "pace", "target_pace_hz",
    "sample_rate_hz", "frames_per_packet", "bulk_payload_bytes", "control_payload_bytes",
    "bulk_in_flight_per_direction", "fixture_process_cpu_definition",
)


@dataclass(frozen=True)
class Case:
    name: str
    group: str
    target: str
    test: str
    scenarios: tuple
    env: dict = field(default_factory=dict)


def plan(groups, native, display, profiles, os_name=None, session_kinds=SESSION_KINDS,
         remote_control=False, session_codecs=("h264",)):
    os_name = os_name or sys.platform
    cases = []
    skips = []

    def add(case):
        if case.group in groups:
            cases.append(case)

    def skip(group, name, reason):
        if group in groups:
            skips.append({"case": name, "status": "skipped", "reason": reason})

    add(Case("transport", "transport", "transport_performance", "signed_transport_loopback_performance",
             ("transport.quic.loopback", "transport.webrtc.loopback")))
    if os_name == "darwin":
        if not remote_control:
            add(Case("loader.images", "loader", "capability_performance", "signed_backend_load_performance",
                     tuple(f"loader.{name}" for name in ("catalog", *REQUIRED_ROLES) if name != "resident")))
        capture = ["capture.macos.synthetic.1080p", "capture.macos.synthetic.2160p"]
        capture_env = {}
        if native and display:
            capture.append("capture.macos.display.1080p60")
            capture_env["MRD_PERF_DISPLAY_SOURCE"] = display
        else:
            skip("capture", "capture.macos.display.1080p60", "需要 --native 和已选定的显示源")
        add(Case("capture", "capture", "capability_performance", "signed_capture_performance",
                 tuple(capture), capture_env))
        add(Case("codec", "codec", "capability_performance", "signed_codec_performance",
                 tuple(f"codec.macos.videotoolbox.{codec}.{size}" for size in ("1080p", "2160p")
                       for codec in ("h264", "hevc")) + ("codec.macos.openh264.h264.1080p",)))
        if native:
            add(Case("input", "input", "macos_native", "signed_input_delivery_performance",
                     ("input.macos.native",)))
            add(Case("audio", "audio", "macos_runtime", "signed_audio_capture_playout_performance",
                     ("audio.macos.native",)))
        else:
            for group in ("input", "audio"):
                skip(group, f"{group}.macos.native", "需要 --native 以运行本机键鼠或音频")
        workloads = [(codec, profile) for codec in session_codecs
                     for profile in ((None,) if codec == "auto" else profiles)]
        for codec, profile in workloads:
            case_profile = "auto" if profile is None else f"{profile}.hevc" if codec == "hevc" else profile
            for kind in session_kinds:
                name = f"session.lan.{kind}.{case_profile}"
                if kind == "native" and not (native and display):
                    skip("session", name, "需要 --native 和已选定的显示源")
                    continue
                env = {"MRD_PERF_CODEC": codec}
                if profile is not None:
                    env["MRD_PERF_PROFILE"] = profile
                if kind == "native":
                    env["MRD_TEST_SIGNED_CAPTURE_SOURCE"] = display
                add(Case(name, "session", "mrd_service",
                         "attended_lan_session_decodes_frames_from_signed_capture_image",
                         (f"session.lan.{kind}",), env))
    else:
        for group in ("capture", "codec", "input", "audio", "session"):
            skip(group, group, f"此签名性能探针尚未覆盖 {os_name} 的原生工作负载")
    return cases, skips


def parse_output(output, expected):
    results = {}
    skipped = {}
    for line in output.splitlines():
        line = LIBTEST_PREFIX.sub("", line, count=1)
        if line.startswith(PREFIX):
            row = json.loads(line.removeprefix(PREFIX))
            if not isinstance(row, dict):
                raise ValueError("benchmark result must be an object")
            scenario = row.get("scenario")
            if scenario not in expected or scenario in results or scenario in skipped:
                raise ValueError(f"unexpected or duplicate scenario: {scenario!r}")
            if not isinstance(row.get("context", {}), dict):
                raise ValueError(f"invalid context: {scenario}")
            names = set()
            metrics = row.get("metrics", [])
            if not isinstance(metrics, list):
                raise ValueError(f"metrics must be an array: {scenario}")
            for metric in metrics:
                if not isinstance(metric, dict):
                    raise ValueError(f"metric must be an object: {scenario}")
                name = metric.get("name", "")
                value = metric.get("value")
                direction = metric.get("direction", "neutral")
                if (not isinstance(name, str) or not TOKEN.fullmatch(name) or name in names or isinstance(value, bool)
                        or not isinstance(value, (int, float)) or not math.isfinite(value)
                        or not isinstance(metric.get("unit"), str) or not metric["unit"]
                        or direction not in ("lower", "higher", "neutral")):
                    raise ValueError(f"invalid or duplicate metric: {scenario}/{name}")
                metric["direction"] = direction
                names.add(name)
            if not names:
                raise ValueError(f"no metrics for {scenario}")
            results[scenario] = row
        elif line.startswith(SKIP_PREFIX):
            scenario, separator, reason = line.removeprefix(SKIP_PREFIX).partition(":")
            if (not separator or not reason.strip() or scenario not in expected
                    or scenario in results or scenario in skipped):
                raise ValueError(f"invalid or duplicate skip: {line}")
            skipped[scenario] = reason.strip()
    missing = set(expected) - results.keys() - skipped.keys()
    if missing:
        raise ValueError(f"benchmark produced no result for {', '.join(sorted(missing))}")
    return results, skipped


def raw_capture(command, env=None):
    result = subprocess.run(command, cwd=ROOT, env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True, errors="replace",
                            timeout=10, check=False)
    return result.stdout.strip() if result.returncode == 0 else ""


def capture_command(command, log, env, timeout):
    with log.open("w", encoding="utf-8") as destination:
        destination.write(json.dumps({"argv": list(map(str, command)),
                                     "settings": {k: v for k, v in env.items()
                                                  if k.startswith("MRD_PERF") or k == "MRD_TEST_SIGNED_CAPTURE_SOURCE"}},
                                     ensure_ascii=False) + "\n")
        destination.flush()
        result = subprocess.run(command, cwd=ROOT, env=env, stdout=destination,
                                stderr=subprocess.STDOUT, timeout=timeout, check=False)
    return result.returncode


def package_roles(remote_control):
    return {name: role for name, role in REQUIRED_ROLES.items() if name != "audio" or not remote_control}


def signed_catalog(profile, remote_control=False):
    envelope = json.loads((profile / "mrd-plugins" / "active.json").read_text(encoding="utf-8"))
    manifest = json.loads(envelope["manifest"])
    descriptors = {item["id"]: item for item in manifest["backends"]}
    expected = package_roles(remote_control)
    if remote_control and descriptors.keys() - expected.keys():
        raise ValueError("remote-control-only package contains unexpected backends")
    for id_, role in expected.items():
        item = descriptors.get(id_)
        if not item or item["roles"] != role or not (profile / "mrd-plugins" / item["file"]).is_file():
            raise ValueError(f"missing signed capability image: {id_}")
    return {"digest": hashlib.sha256(envelope["manifest"].encode()).hexdigest(),
            "platform": manifest["os"], "arch": manifest["arch"], "images": descriptors}


def metadata(args, cargo):
    if sys.platform == "darwin":
        model = raw_capture(["sysctl", "-n", "hw.model"])
        cpu = raw_capture(["sysctl", "-n", "machdep.cpu.brand_string"])
        os_version = raw_capture(["sw_vers", "-productVersion"])
    else:
        cpu = platform.processor() or os.environ.get("PROCESSOR_IDENTIFIER", "")
        model = cpu
        os_version = platform.release()
    patch = subprocess.check_output(["git", "diff", "--binary", "HEAD"], cwd=ROOT)
    benchmark_paths = (
        "tests/benchmarks/scripts/run_kernel_performance.py",
        "apps/mrd-service/tests/capability_performance.rs",
        "apps/mrd-service/tests/transport_performance.rs",
        "apps/mrd-service/src/lan_discovery/signed_lan_performance.rs",
        "apps/mrd-service/src/lan_discovery/tests.rs",
        "crates/mrd-input/tests/macos_native.rs",
        "crates/mrd-audio/tests/macos_runtime.rs",
    )
    return {
        "date": datetime.now().astimezone().isoformat(timespec="seconds"),
        "commit": raw_capture(["git", "rev-parse", "HEAD"]),
        "dirty": bool(raw_capture(["git", "status", "--porcelain", "-uno"])),
        "tracked_diff_sha256": hashlib.sha256(patch).hexdigest(),
        "probe_source_sha256": {name: hashlib.sha256((ROOT / name).read_bytes()).hexdigest()
                                for name in benchmark_paths},
        "host": {"platform": sys.platform, "os_version": os_version, "architecture": platform.machine(),
                 "model": model, "cpu": cpu, "logical_cores": os.cpu_count()},
        "cargo": raw_capture([cargo, "--version"]),
        "rustc": raw_capture([os.environ.get("RUSTC", "rustc"), "--version"]),
        "options": {"profile": args.profile, "repeat": args.repeat, "sample_secs": args.sample_secs,
                    "warmup_secs": args.warmup_secs, "native": args.native, "display_source": args.capture_source,
                    "session_profiles": args.session_profiles, "session_kinds": args.session_kinds,
                    "session_codecs": args.session_codecs,
                    "bundle": "remote-control" if args.remote_control else "full"},
    }


def test_binaries(cases, cargo, args, env, output):
    targets = {case.target for case in cases}
    commands = []
    service = sorted(targets & {"capability_performance", "transport_performance"})
    if service or "mrd_service" in targets:
        flags = [option for target in service for option in ("--test", target)]
        if "mrd_service" in targets:
            flags.append("--lib")
        commands.append(("mrd-service", flags))
    for package, test in (("mrd-input", "macos_native"), ("mrd-audio", "macos_runtime")):
        if test in targets:
            commands.append((package, ["--test", test]))
    binaries = {}
    for package, flags in commands:
        command = [cargo, "test", "--locked", "--no-run", "--message-format=json",
                   "-p", package, *flags]
        if args.profile == "release":
            command.append("--release")
        if args.offline:
            command.append("--offline")
        log = output / f"compile-{package}.log"
        if capture_command(command, log, env, args.build_timeout):
            raise RuntimeError(f"benchmark compilation failed: {log.name}")
        with log.open(encoding="utf-8") as source:
            for line in source:
                if not line.startswith("{"):
                    continue
                entry = json.loads(line)
                if entry.get("reason") != "compiler-artifact" or not entry.get("executable"):
                    continue
                name = entry["target"]["name"]
                if name in targets and entry["profile"].get("test"):
                    binaries[name] = Path(entry["executable"])
    missing = targets - binaries.keys()
    if missing:
        raise RuntimeError(f"no Cargo test executable for {', '.join(sorted(missing))}")
    return binaries


def timed_startup(command, output, run, args, env):
    # Time the process through successful signed preflight, not the build.
    start = time.perf_counter()
    log = output / f"{run:02d}-loader-startup.log"
    code = capture_command(command, log, env, args.timeout)
    elapsed = (time.perf_counter() - start) * 1000.0
    expected = set(package_roles(args.remote_control)) - {"resident"}
    if code or not expected.issubset(log.read_text().split()):
        raise RuntimeError(f"kernel preflight failed: {log.name}")
    return {"run": run, "case": "loader.startup", "scenario": "loader.startup", "status": "measured",
            "log": log.name, "context": {"scope": "new process", "backends": sorted(expected)},
            "metrics": [{"name": "process_preflight", "value": elapsed, "unit": "ms", "direction": "lower"}]}


def execute_case(case, staged, run, args, env, output):
    label = f"{run:02d}-{case.name}"
    log = output / (label + ".log")
    settings = {**env, **case.env}
    command = [str(staged)]
    if case.test:
        command.append(case.test)
    command += ["--ignored", "--nocapture", "--test-threads=1"]
    if capture_command(command, log, settings, args.timeout):
        raise RuntimeError(f"test exited with an error: {log.name}")
    measured, skipped = parse_output(log.read_text(encoding="utf-8"), case.scenarios)
    return [
        {**row, "run": run, "case": case.name, "status": "measured", "log": log.name}
        for row in measured.values()
    ] + [
        {"run": run, "case": case.name, "scenario": id_, "status": "skipped",
         "reason": reason, "log": log.name}
        for id_, reason in skipped.items()
    ]


def collect(args, output, report):
    cases, skips = plan(args.only, args.native, args.capture_source, args.session_profiles,
                        session_kinds=args.session_kinds, remote_control=args.remote_control,
                        session_codecs=args.session_codecs)
    report["samples"].extend(skips)
    cargo = os.environ.get("CARGO", "cargo")
    env = {k: v for k, v in os.environ.items()
           if not k.startswith("MRD_PERF") and k not in ("MRD_TEST_SIGNED_CAPTURE_SOURCE", "MRD_SERVICE_PREBUILT_EXE")}
    env.update({"CARGO_TARGET_DIR": str(args.target_dir), "CARGO_BUILD_JOBS": str(args.jobs),
                "MRD_PERF": "1", "MRD_PERF_SAMPLE_SECS": str(args.sample_secs),
                "MRD_PERF_WARMUP_SECS": str(args.warmup_secs)})
    if args.offline:
        env["CARGO_NET_OFFLINE"] = "true"
    env.setdefault("MRD_MACOS_SIGNING_IDENTITY", "-")
    if args.profile == "release" and sys.platform == "darwin":
        env.setdefault("CARGO_PROFILE_RELEASE_STRIP", "none")
    profile = args.target_dir / args.profile
    if not args.no_build:
        command = ["node", "scripts/packaging/prepare-kernel.mjs", f"--profile={args.profile}"]
        build_env = env
        if args.remote_control:
            command.append("--remote-control")
            build_env = {**env, "CARGO_TARGET_DIR": str(args.target_dir.parent)}
        else:
            command.append("--sdk")
        if capture_command(command, output / "prepare.log", build_env, args.build_timeout):
            raise RuntimeError("signed kernel build failed: prepare.log")
    report["catalog"] = signed_catalog(profile, args.remote_control)
    suffix = ".exe" if sys.platform == "win32" else ""
    launcher = profile / ("MrdService.app/Contents/MacOS/mrd-service" if sys.platform == "darwin"
                          else f"mrd-service{suffix}")
    if not launcher.is_file():
        raise RuntimeError(f"signed launcher missing: {launcher}")
    preflight = output / "kernel-preflight.log"
    probe = "--probe-remote-control-backends" if args.remote_control else "--probe-kernel-backends"
    preflight_command = [str(launcher), probe]
    if capture_command(preflight_command, preflight, env, args.timeout):
        raise RuntimeError(f"signed kernel load failed: {preflight.name}")
    binaries = test_binaries(cases, cargo, args, env, output)
    staged = {}
    try:
        for name, path in binaries.items():
            # A release test normally lives in deps/. Put the owned copy beside
            # the signed catalogue so it uses the production trust path.
            dest = profile / f"mrd-perf-{uuid.uuid4().hex}-{name}{suffix}"
            try:
                os.link(path, dest)
            except OSError:
                shutil.copy2(path, dest)
            staged[name] = dest
        for run in range(1, args.repeat + 1):
            if "loader" in args.only:
                try:
                    report["samples"].append(timed_startup(preflight_command, output, run, args, env))
                except (RuntimeError, subprocess.TimeoutExpired) as error:
                    report["samples"].append({"case": "loader.startup", "status": "failed",
                                              "run": run, "reason": str(error)})
            # Fixed rotation reduces the effect of each test's place in the run.
            shift = (run - 1) % max(1, len(cases))
            for case in cases[shift:] + cases[:shift]:
                print(f"[{run}/{args.repeat}] {case.name}", flush=True)
                try:
                    report["samples"].extend(execute_case(case, staged[case.target], run, args, env, output))
                except (RuntimeError, ValueError, subprocess.TimeoutExpired) as error:
                    report["samples"].append({"case": case.name, "status": "failed", "run": run,
                                              "reason": str(error), "log": f"{run:02d}-{case.name}.log"})
    finally:
        for path in staged.values():
            path.unlink(missing_ok=True)


def aggregate(samples):
    groups = {}
    for sample in samples:
        if sample["status"] != "measured":
            continue
        source = sample.get("context", {})
        workload = {name: source[name] for name in WORKLOAD_FIELDS if name in source}
        for metric in sample["metrics"]:
            key = (sample["case"], sample["scenario"], metric["name"])
            row = groups.setdefault(key, {"case": key[0], "scenario": key[1], "metric": key[2],
                                          "unit": metric["unit"], "direction": metric["direction"],
                                          "values": [], "workload_contexts": []})
            if (row["unit"], row["direction"]) != (metric["unit"], metric["direction"]):
                raise ValueError(f"metric contract changed between runs: {key}")
            row["values"].append(metric["value"])
            if workload not in row["workload_contexts"]:
                row["workload_contexts"].append(workload)
    for row in groups.values():
        values = row["values"]
        row.update(n=len(values), median=statistics.median(values), min=min(values), max=max(values))
    return [groups[key] for key in sorted(groups)]


def compare(report, baseline, maximum):
    def workload(metadata):
        settings = {k: v for k, v in metadata["options"].items() if k != "repeat"}
        settings.setdefault("session_kinds", list(SESSION_KINDS))
        settings.setdefault("session_codecs", ["h264"])
        settings.setdefault("bundle", "full")
        return settings

    if (report["schema_version"] != baseline.get("schema_version")
            or report["metadata"]["host"] != baseline["metadata"]["host"]
            or workload(report["metadata"]) != workload(baseline["metadata"])):
        raise ValueError("baseline requires the same schema, host and workload settings")
    old = {tuple(row[k] for k in ("case", "scenario", "metric")): row for row in baseline["summary"]}
    result = []
    for row in report["summary"]:
        key = tuple(row[k] for k in ("case", "scenario", "metric"))
        before = old.get(key)
        if not before or before["unit"] != row["unit"] or before["direction"] != row["direction"]:
            continue
        if row["direction"] == "neutral":
            continue
        if before.get("workload_contexts") != row.get("workload_contexts") or len(row.get("workload_contexts", [])) != 1:
            result.append({"case": key[0], "scenario": key[1], "metric": key[2],
                           "baseline": before["median"], "current": row["median"], "worse_pct": None,
                           "status": "different_actual_workload"})
            continue
        if before["median"] == 0:
            status = "regression" if row["direction"] == "lower" and row["median"] > 0 else "zero_baseline"
            percent = None
        else:
            sign = 1 if row["direction"] == "lower" else -1
            percent = sign * (row["median"] - before["median"]) / before["median"] * 100.0
            status = "regression" if percent > maximum else "within_limit"
        result.append({"case": key[0], "scenario": key[1], "metric": key[2],
                       "baseline": before["median"], "current": row["median"],
                       "worse_pct": percent, "status": status})
    return result


def headline_rows(summary):
    keys = {
        "loader.startup": ("process_preflight",),
        "input.macos.native": ("delivery_latency_p95", "observed_rate"),
        "audio.macos.native": ("capture_startup", "callback_jitter_p95", "playout_underruns"),
        "transport.quic.loopback": ("control_rtt_p95", "bulk_duplex_payload_goodput"),
        "transport.webrtc.loopback": ("control_rtt_p95", "bulk_duplex_payload_goodput"),
        "session.lan.native": ("request_to_first_decoded_observed", "decoded_fps", "dropped_frames"),
        "capture.macos.display.1080p60": ("fresh_fps", "duplicate_timestamps"),
    }
    rows = {}
    for metric in summary:
        scenario = metric["scenario"]
        wanted = keys.get(scenario, ("roundtrip_fps",) if scenario.startswith("codec.") else ())
        if metric["metric"] in wanted:
            case = metric["case"]
            key = scenario if case == scenario or case in GROUPS else f"{case}"
            rows.setdefault(key, []).append(
                f"`{metric['metric']}` {metric['median']:.4g} {metric['unit']}"
            )
    return rows


def render_report(report):
    m = report["metadata"]
    host = m["host"]
    options = m["options"]
    measured = [row for row in report["samples"] if row["status"] == "measured"]
    other = [row for row in report["samples"] if row["status"] != "measured"]
    id_ = report.get("catalog", {}).get("digest", "未生成")
    bundle = " · `remote-control` 签名包" if options.get("bundle") == "remote-control" else ""
    lines = [
        "# Rdesk 签名内核性能报告", "",
        f"- 时间 {m['date']}",
        f"- 主机 {host['model']} · {host['cpu']} · {host['architecture']} · {host['platform']} {host['os_version']}",
        f"- 源码 `{m['commit']}` · {'含本地改动' if m['dirty'] else '已提交状态'}",
        f"- 清单 SHA-256 `{id_}`",
        f"- `{options['profile']}` 构建{bundle} · 每项运行 {options['repeat']} 次 · 采样配置 {options['sample_secs']} 秒",
        f"- 成功样本 {len(measured)} · 跳过 {sum(r['status'] == 'skipped' for r in other)} · 失败 {sum(r['status'] == 'failed' for r in other)}",
        "", "## 读数说明", "",
        "延迟百分位以单次运行内的成功样本计算。下表为各次读数的中位数和范围。传输 RTT 对应回环，编解码 FPS 对应不节流的串行处理，实屏帧率对应选定显示器和当前刷新状态。进程启动测量包含签名验证、库映射和探测，系统文件缓存可能已预热。", "",
        f"采集、编解码和会话窗口预热 {options['warmup_secs']} 秒。输入使用预热事件，音频使用 500 毫秒预热，传输使用预热往返并分开测量控制与吞吐。", "",
        "原始数值、实际分辨率、输入数据和协议上下文见同目录 `results.json`。各命令的原始输出单独保存。", "",
    ]
    headline = headline_rows(report["summary"])
    if headline:
        lines += ["## 关键读数", "", "| 工作负载 | 中位读数 |", "| --- | --- |"]
        for case, metrics in headline.items():
            lines.append(f"| {case} | {' · '.join(metrics)} |")
        lines.append("")
    lines += ["## 全部测量结果", "", "| 工作负载 | 指标 | 次数 | 中位数 | 最低 | 最高 | 单位 |",
              "| --- | --- | ---: | ---: | ---: | ---: | --- |"]
    for row in report["summary"]:
        lines.append(
            f"| {row['case']} / {row['scenario']} | {row['metric']} | {row['n']} | "
            f"{row['median']:.4g} | {row['min']:.4g} | {row['max']:.4g} | {row['unit']} |"
        )
    if other:
        lines += ["", "## 跳过与失败", ""]
        for row in other:
            run = f" · 第 {row['run']} 次" if "run" in row else ""
            lines.append(f"- {row['case']}{run} · {'跳过' if row['status'] == 'skipped' else '失败'} · {row['reason']}")
    if "comparison" in report:
        compared = sum(row["status"] != "different_actual_workload" for row in report["comparison"])
        lines += ["", "## 基线", "",
                  f"比较了 {compared} 项带性能方向的指标。实际工作负载不同而跳过 {len(report['comparison']) - compared} 项。"]
        for row in report["comparison"]:
            if row["status"] == "regression":
                delta = f"{row['worse_pct']:.1f}%" if row["worse_pct"] is not None else "基线为 0"
                lines.append(f"- {row['case']} / {row['scenario']} / {row['metric']} 退化 {delta}")
    return "\n".join(lines) + "\n"


def persist(output, report, render=render_report):
    (output / "results.json").write_text(json.dumps(report, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
                                         encoding="utf-8")
    (output / "report.md").write_text(render(report), encoding="utf-8")
    with (output / "metrics.csv").open("w", newline="", encoding="utf-8") as file:
        columns = ["case", "scenario", "metric", "unit", "direction", "n", "median", "min", "max"]
        writer = csv.DictWriter(file, fieldnames=columns, extrasaction="ignore")
        writer.writeheader()
        writer.writerows(report["summary"])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--output", type=Path, help="new directory for the reports and raw logs")
    parser.add_argument("--profile", choices=["release", "debug"], default="release")
    parser.add_argument("--only", choices=GROUPS, nargs="+")
    parser.add_argument("--remote-control", action="store_true", help="use the minimal signed remote control package")
    parser.add_argument("--session-profiles", choices=SESSION_PROFILES, nargs="+", default=["720p30", "1080p60"])
    parser.add_argument("--session-kinds", choices=SESSION_KINDS, nargs="+", default=list(SESSION_KINDS))
    parser.add_argument("--session-codecs", choices=SESSION_CODECS, nargs="+", default=["h264"])
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--sample-secs", type=int, default=6)
    parser.add_argument("--warmup-secs", type=int, default=2)
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--timeout", type=int, default=900)
    parser.add_argument("--build-timeout", type=int, default=1800)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--no-build", action="store_true", help="reuse the signed kernel, still build test fixtures")
    parser.add_argument("--native", action="store_true", help="allow native desktop input, audio and selected display")
    parser.add_argument("--capture-source", help="macOS display ID from local source enumeration")
    parser.add_argument("--require-complete", action="store_true", help="return a failure if any workload is skipped")
    parser.add_argument("--baseline", type=Path, help="previous results.json from the same host and workload")
    parser.add_argument("--max-regression-pct", type=float, default=15.0)
    parser.add_argument("--render", type=Path, help="render Markdown from an existing results.json to stdout")
    args = parser.parse_args(argv)
    if args.render:
        print(render_report(json.loads(args.render.read_text(encoding="utf-8"))), end="")
        return 0
    if args.only is None:
        args.only = tuple(group for group in GROUPS if group != "audio" or not args.remote_control)
    if args.remote_control and "audio" in args.only:
        parser.error("the remote-control package does not include audio; use the full signed package")
    if not (1 <= args.repeat <= 30 and 1 <= args.sample_secs <= 120 and 1 <= args.warmup_secs <= 120
            and args.jobs > 0 and args.timeout > 0 and args.build_timeout > 0
            and math.isfinite(args.max_regression_pct) and args.max_regression_pct >= 0):
        parser.error("repeat, duration, build jobs, timeout or regression limit out of range")
    if "session" in args.only and (args.sample_secs < 2 or args.warmup_secs > 30):
        parser.error("signed session needs 2–120 sample seconds and 1–30 warmup seconds")
    for option in (args.session_profiles, args.session_kinds, args.session_codecs):
        if len(option) != len(set(option)):
            parser.error("session profiles, sources and codecs must each be unique")
    if args.capture_source and (not args.native or not DISPLAY.fullmatch(args.capture_source)):
        parser.error("--capture-source requires --native and a macos:display:0x... ID")
    target_name = REMOTE_CONTROL_NAMESPACE if args.remote_control else "kernel-perf"
    args.target_dir = (args.target_dir or ROOT / "target" / target_name).resolve()
    if args.remote_control and not args.no_build and args.target_dir.name != REMOTE_CONTROL_NAMESPACE:
        parser.error(f"the remote-control build target must end in /{REMOTE_CONTROL_NAMESPACE}")
    if (args.target_dir / ("release" if args.profile == "release" else "debug")).is_symlink():
        parser.error("choose a target directory without a shared profile symlink")
    stamp = datetime.now().astimezone().strftime("%Y%m%d-%H%M%S-%f")
    output = (args.output or ROOT / "target" / "kernel-perf-reports" / stamp).resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {"schema_version": 1, "metadata": metadata(args, os.environ.get("CARGO", "cargo")), "samples": []}
    try:
        collect(args, output, report)
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        report["samples"].append({"case": "setup", "status": "failed", "reason": str(error)})
    try:
        report["summary"] = aggregate(report["samples"])
        if args.baseline:
            baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
            report["comparison"] = compare(report, baseline, args.max_regression_pct)
            if not any(row["status"] != "different_actual_workload" for row in report["comparison"]):
                raise ValueError("no comparable metrics in baseline")
    except (OSError, ValueError, KeyError) as error:
        report.setdefault("summary", [])
        report["samples"].append({"case": "report", "status": "failed", "reason": str(error)})
    persist(output, report)
    print(output / "report.md", flush=True)
    failures = any(row["status"] == "failed" or (args.require_complete and row["status"] == "skipped")
                   for row in report["samples"])
    regressions = any(row["status"] == "regression" for row in report.get("comparison", []))
    return 1 if failures or regressions else 0


if __name__ == "__main__":
    sys.exit(main())
