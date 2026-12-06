#!/usr/bin/env python3
"""Measure VideoToolbox H.264/HEVC file payload and full-frame NV12 error on the desktop corpus."""
import argparse
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

import run_kernel_performance as perf

FRAMES, FPS = 240, 30
WIDTH, HEIGHT = 1920, 1080
FIXTURES = perf.ROOT / "tests/benchmarks/fixtures"


def pipeline(producer, consumer, log, collect_output=False):
    print(json.dumps([list(map(str, producer)), list(map(str, consumer))]), file=log, flush=True)
    with subprocess.Popen(producer, stdout=subprocess.PIPE, stderr=log) as source:
        try:
            result = subprocess.run(consumer, stdin=source.stdout, stderr=log, check=True, timeout=90,
                                    stdout=subprocess.PIPE if collect_output else log, text=collect_output)
        finally:
            source.stdout.close()
        if source.wait(timeout=5) != 0:
            raise RuntimeError("source process failed")
    return result.stdout


def measure(driver, output, scene, codec, bitrate):
    label = f"{scene}-{codec}-{bitrate}"
    video = output / f"{label}.mp4"
    with (output / f"{label}.log").open("w", encoding="utf-8") as log:
        pipeline([driver, "emit", scene], [
            "ffmpeg", "-nostdin", "-n", "-hide_banner", "-loglevel", "verbose", "-threads", "1",
            "-f", "rawvideo", "-pixel_format", "nv12", "-video_size", f"{WIDTH}x{HEIGHT}",
            "-framerate", str(FPS), "-i", "pipe:0", "-an", "-c:v", f"{codec}_videotoolbox",
            "-allow_sw", "0", "-realtime", "1", "-bf", "0", "-g", "120", "-b:v", str(bitrate),
            "-frames:v", str(FRAMES), video,
        ], log)
        packets = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=size,pts_time",
            "-of", "json", video,
        ], timeout=30))["packets"]
        if len(packets) != FRAMES or any(abs(float(p["pts_time"]) - i / FPS) > 1e-5 for i, p in enumerate(packets)):
            raise ValueError(f"{label} encoded frame count or timestamps disagree with the source")
        score = pipeline([
            "ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "verbose", "-hwaccel", "videotoolbox",
            "-hwaccel_output_format", "videotoolbox_vld", "-threads", "1", "-i", video, "-an",
            "-filter_threads", "1", "-vf", "hwdownload,format=nv12", "-c:v", "rawvideo", "-threads", "1",
            "-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1",
        ], [driver, "score", scene], log, collect_output=True)
    frames, luma_error, chroma_error, correct, strokes = map(int, score.split())
    if frames != FRAMES:
        raise ValueError(f"{label} decoded frame count disagrees with the source")
    pixels = frames * WIDTH * HEIGHT
    payload = sum(int(p["size"]) for p in packets)
    return {"scene": scene, "codec": codec, "target_kbps": bitrate / 1000, "frames": frames,
            "codec_bytes": payload, "codec_kbps": payload * 8 / (FRAMES / FPS) / 1000,
            "luma_mse": luma_error / pixels, "chroma_mse": chroma_error / (pixels / 2),
            "correct_glyphs": correct if scene == "typing" else None,
            "glyph_errors": strokes if scene == "typing" else None}


def persist(output, report):
    (output / "results.json").write_text(json.dumps(report, indent=2, allow_nan=False) + "\n", encoding="utf-8")
    lines = ["# VideoToolbox 同画面硬件编码参考", "",
             f"{report['model']} · {report['ffmpeg_version']} · 提交 `{report['commit']}`", "",
             "| 场景 | 格式 | 目标 Kbps | 编码载荷 Kbps | 解码帧 | Y 均方误差 | UV 均方误差 | 正确新字 / 48 |",
             "|---|---|---:|---:|---:|---:|---:|---:|"]
    for r in report["results"]:
        glyphs = r["correct_glyphs"] if r["correct_glyphs"] is not None else "—"
        lines.append(f"| {r['scene']} | {r['codec']} | {r['target_kbps']:.0f} | {r['codec_kbps']:.1f} | "
                     f"{r['frames']} | {r['luma_mse']:.3f} | {r['chroma_mse']:.3f} | {glyphs} |")
    lines.extend(["", "每项一次，240 帧合成 NV12，媒体时长 8 秒。FFmpeg 要求 VideoToolbox 硬件编码，"
                  "在硬件表面解码后显式读回 NV12。逐帧核对视频包时间戳、输出长度、亮度与色度，打字另查笔画。"
                  "码率按视频包总字节计算。实时调度、网络字节与 Rdesk 原生会话由各自基准计量。"])
    if report.get("error"):
        lines.extend(["", f"执行失败，{report['error']}"])
    (output / "report.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    rustc = os.environ.get("RUSTC", "rustc")
    if sys.platform != "darwin" or not all(shutil.which(x) for x in ("ffmpeg", "ffprobe", rustc)):
        parser.error("this hardware reference needs macOS, FFmpeg with VideoToolbox, ffprobe, and rustc")
    output = (args.output or perf.ROOT / "target/videotoolbox-reference" /
              datetime.now().strftime("%Y%m%d-%H%M%S-%f")).resolve()
    output.mkdir(parents=True, exist_ok=False)
    driver = output / "desktop-source"
    report = {"suite": "desktop-videotoolbox-file-v1", "model": perf.raw_capture(["sysctl", "-n", "hw.model"]),
              "os_version": perf.raw_capture(["sw_vers", "-productVersion"]),
              "ffmpeg_version": perf.raw_capture(["ffmpeg", "-version"]).splitlines()[0],
              "commit": perf.raw_capture(["git", "rev-parse", "HEAD"]), "results": [],
              "corpus_sha256": hashlib.sha256((FIXTURES / "desktop_scenes.rs").read_bytes()).hexdigest()}
    try:
        subprocess.run([rustc, "--edition=2021", "-C", "opt-level=3",
                        FIXTURES / "videotoolbox_scene_source.rs", "-o", driver], check=True, timeout=60)
        for scene in ("typing", "motion"):
            for codec in ("h264", "hevc"):
                for bitrate in (500_000, 8_000_000):
                    print(f"{scene} {codec} {bitrate}", flush=True)
                    report["results"].append(measure(driver, output, scene, codec, bitrate))
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        report["error"] = str(error)
    persist(output, report)
    print(output / "report.md")
    return int("error" in report)


if __name__ == "__main__":
    sys.exit(main())
