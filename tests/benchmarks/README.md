# Benchmark Harness

## macOS 单应用共享回环

M3 Max 上的单应用结果、12 组带宽与画质数据及低码率调整前后的对照见 [macOS 原生视频编码回环验收](reports/2026-12-08-macos-native-codecs.md)。

被控 Mac 收到有人值守的原生连接请求后，勾选“仅查看一个应用”，选择应用及显示器，再同意连接。本次授权只包含查看权限。该应用在所选显示器上新开的窗口也会共享，退出应用后需要重新选择并同意。

回环测试需要已具备屏幕录制权限的 macOS 图形登录会话和 Xcode 命令行工具。在仓库根目录用独立的测试构建目录准备同版本的签名后端和服务测试程序。

```sh
export CARGO_TARGET_DIR="$PWD/target/application-share-build"
export CARGO_BUILD_JOBS=1 CARGO_NET_OFFLINE=true MACOSX_DEPLOYMENT_TARGET=13.0
export MRD_MACOS_SIGNING_IDENTITY=- CARGO_PROFILE_RELEASE_STRIP=none
node scripts/packaging/prepare-kernel.mjs --release --remote-control
CARGO_TARGET_DIR="$CARGO_TARGET_DIR/mrd-remote-control" cargo test --release --offline --locked -p mrd-service --lib --no-run
```

将 `RDESK_SERVICE_TEST` 设为 Cargo 输出的测试可执行文件路径。测试会创建两个临时应用，在接收端的解码帧上检查被遮挡的原窗口、新开的窗口和外部应用的颜色，随后退出并重开同一应用，检查旧会话已停止。默认由目标端编码能力与接收端解码能力协商。可用 `--codec h264`、`--codec hevc` 和 `--codec av1` 分别验证固定格式。每次运行都会核对请求编码、协商结果和解码格式，并记录实际编解码器、颜色计数、解码尺寸和停播耗时。

```sh
python3 tests/benchmarks/scripts/run_application_share_loopback.py --service-test "$RDESK_SERVICE_TEST" --output application-share.log
python3 tests/benchmarks/scripts/run_application_share_loopback.py --service-test "$RDESK_SERVICE_TEST" --codec hevc --output application-share-hevc.log
python3 tests/benchmarks/scripts/run_application_share_loopback.py --service-test "$RDESK_SERVICE_TEST" --codec av1 --output application-share-av1.log
python3 tests/benchmarks/scripts/run_application_share_loopback.py --service-test "$RDESK_SERVICE_TEST" --compare-codecs --output codec-comparison.log
```

对比使用相同的 1920×1080 NV12 输入，每秒 30 帧，编码目标 500 kbps。静态文档、打字、滚动和高运动各运行 8 秒。每组核对全部 240 帧的编码、捕获时间戳及解码像素。接收端按亮度均方误差计算 PSNR-Y，单位 dB。每行 `MRD_CODEC_COMPARISON` 记录实际后端、含启动及第 2 秒之后的视频载荷平均码率、关键帧数和编解码调用耗时。载荷不计网络封装。

AV1 互操作用例使用本机 FFmpeg 的 dav1d 解码器和 SVT-AV1 编码器交叉验证产品编解码器。运行 `cargo test --offline --locked --release -j1 -p mrd-codec-av1 --test interoperability -- --ignored`。

## 签名内核性能

诊断单个能力或远控流水线时，可从[内核优化调试器](kernel-debugger.md)启动最小签名包的探针，并查看阶段延迟、帧预算和可比的旧结果。按下文命令运行全量性能矩阵。

在仓库根目录运行。默认构建 Release 签名包，使用独立 Cargo 目录，每项测三轮。无需安装服务。带 `--native` 的命令会采集选定本机显示源，在同进程内拦截测试指针事件，并以低音量参考音验证系统音频。需要 macOS 屏幕录制和辅助功能权限。显示源 ID 以本机枚举结果为准。

```sh
python3 tests/benchmarks/scripts/run_kernel_performance.py \
  --native --capture-source macos:display:0x1 --require-complete
```

| 负载 | 测量内容 |
| --- | --- |
| 签名加载 | 独立进程预检、清单打开、各库验签映射和重复函数表查询 |
| 采集 | 1080p 和 2160p 原生缓冲生成、实屏新帧率、重复时间戳、采集调用延迟 |
| 编解码 | 1080p 和 2160p VideoToolbox H.264/HEVC，以及 1080p OpenH264 对照。记录编解码调用延迟、串行往返速度和有效压缩数据 |
| 输入 | 同进程 Quartz 拦截的指针事件延迟和交付速率 |
| 音频 | 采集与播放启动、回调抖动、缓冲深度、缺包、丢弃和欠载 |
| 传输 | QUIC 和 WebRTC 回环的可靠控制 RTT、双向有效载荷吞吐及收发计数 |
| 授权会话 | 720p30 和 1080p60 的实屏与合成画面。记录请求和同意到首个解码帧、实际分辨率、稳态帧率、阶段耗时、丢帧、CPU 和内存 |

每次运行保存 `report.md`、`results.json`、`metrics.csv` 和原始日志。用 `--only` 运行指定负载，用 `--no-build` 复用指定 Cargo 目录的签名产物。用 `--render results.json` 重印 Markdown。输入、音频等权限缺失时，报告记录跳过原因；`--require-complete` 将跳过视为验收失败。

使用 `--baseline 上一次的/results.json --max-regression-pct 15` 比较同主机、同测量配置和同实际负载下的中位数。超阈值时返回非零。首轮结果适用作后续同机基线。

Windows 和 Linux 可运行签名加载预检和回环传输；原生设备探针目前覆盖 macOS。Windows NVENC/NVDEC、4K 高刷和多机 LAN 使用下文现有矩阵，公网中继使用 `run_multi_region_relay.ps1` 及其现场前置条件。实屏会话阶段终点为接收端解码。物理屏幕呈现和跨机器测量使用相应的现场矩阵。

## 1080p30 桌面内容与带宽

比较自研桌面差分、自动切换和两个 OpenH264 码率时，运行[桌面带宽基准](desktop-bandwidth.md)。它用真实 QUIC 回环计量每个场景的 UDP 字节，校验接收画面并生成可自动对比的 JSON、CSV 和 Markdown。

用相同的合成画面比较 OpenH264 的固定刷新与桌面自适应刷新。每种场景输入 8 秒、240 帧，协商目标为 8 Mbps。用例统计包含首帧的 H.264 总字节、IDR 数和实际解码帧数，并在解码画面逐字核对打字样本。输出的 kbps 是按输入时长计算的视频载荷平均值。

```sh
cargo test --release --locked --offline -j1 -p mrd-encode-openh264 \
  --test desktop_bandwidth -- --ignored --nocapture
```

桌面软件编码器在配置帧率不超过 30 时，根据最近预测帧的大小，在 1、2、4 秒之间选择周期关键帧间隔。持续小更新可以减少重复全画面编码。收到显式关键帧请求时立即请求 IDR。公网交互质量还需在实际链路上测量丢包恢复和首屏。

## 传输矩阵

This directory contains the new mainline benchmark harness for transport comparisons.

Current status:
- `webrtc` baseline is runnable now.
- `quic_quinn` smoke scenarios can use the same artifact schema.
- all benchmark artifacts are written under `artifacts/benchmarks/`.

Quick run:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.json
```

`run_transport_matrix.ps1` runs the benchmark test in Cargo release mode by
default. Add `-Debug` only when investigating harness behavior and not comparing
performance numbers.

Quick NVENC runs:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.nvenc.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.quic.nvenc.json
```

H.264 vs HEVC WebRTC/NVDEC comparison:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.h264_nvdec.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.hevc_nvdec.json
```

Compare the generated `summary.json` files for observed FPS, bitrate, keyframes,
encode/send/decode/render p95 latency, render queue replacement/drop counters,
swapchain present mode, and NVDEC capability fields. These two scenarios use the
same capture, transport, renderer, resolution, FPS, and duration; only the
codec-specific encoder/decoder pair changes.

D3D11 waitable-object render pacing comparison:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.h264_nvdec.2k144.waitable.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.hevc_nvdec.2k144.waitable.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.av1_nvdec.2k144.waitable.json
```

These scenarios set `MRD_D3D11_RENDER_WAITABLE_OBJECT=1` and
`MRD_RENDER_THREAD_PRIORITY=above_normal` through the scenario file rather than
requiring shell-local environment variables. D3D11 scenarios at 120fps or above
also default to this waitable/above-normal render pacing policy in
`run_transport_matrix.ps1` unless the scenario explicitly overrides it.

4K120 waitable-object hardware comparison:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.h264_nvdec.4k120.waitable.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.hevc_nvdec.4k120.waitable.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.hevc_main10_nvdec.4k120.waitable.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.webrtc.nvenc.av1_nvdec.4k120.waitable.json
```

These 4K120 scenarios use 120Mbps, D3D11 shared render, NVDEC, waitable
swapchain pacing, and `transport.4k120.json` thresholds. Compare
`swap_chain_max_frame_latency`, `swap_chain_allow_tearing`,
`swap_chain_waitable_object`, `swap_chain_present_mode`, `display_refresh_hz`,
`render_pixel_format`, stage p95 values, and queue/drop counters before treating
a 4K120 run as valid.

2K H.264 decode comparison:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.quic.openh264.h264_software.2k.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.quic.openh264.ffmpeg_h264.2k.json

powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.quic.openh264.nvdec.2k.json
```

Use these scenarios when comparing decode latency under the same synthetic QUIC
sender and OpenH264 encoder. A local run on 2026-05-28 produced:

| Decoder | decode p95 | observed FPS | Notes |
| --- | ---: | ---: | --- |
| `h264_software` | `17.161ms` | `10.45` | Optimized I420 output; run failed only on encode p95 threshold. |
| `ffmpeg_h264` | `5.467ms` | `11.00` | Optional CLI fallback; prefer `measured_throughput_fps` in FFmpeg compare artifacts. |
| `nvdec` | `2.376ms` | `11.25` | Fastest decode path; still encode-bound by OpenH264. |

The 2K FPS in the OpenH264 comparison is encode-bound. For a hardware 2K smoke
comparison, run:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/quick.transport.quic.nvenc.nvdec.2k.json
```

For a 2K144 end-to-end hardware path, use
`quick.transport.webrtc.nvenc.h264_nvdec.2k144.json`. A local run on 2026-05-28
with DXGI, NVENC H.264, NVDEC, D3D11 shared textures, WebRTC, and 80Mbps observed
`136.67fps`, with encode p95 `0.314ms` and decode p95 `1.396ms`.

Paired LAN canary comparison:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_paired_lan_canary.ps1 `
  -TargetDeviceId lan-PEER-ID
```

This runs the fixed `dxgi / nvenc_h264 / quic_datagram / nvdec / d3d11_shared`
local baseline and the LAN QUIC media v2 cross-device autorun for
`1080p60`, `2K60`, `2K144`, `1600p165`, `1600p165_120mbps`,
`1080p144`, `1080p180`, and `1080p249`.
Reports are written to `target/codex-matrix-compare/`:

- `local-canary-report.json` and `.md`
- `cross-device-canary-report.json` and `.md`
- `matrix-comparison-report.json` and `.md`

Use `-SkipLocal` or `-SkipCross` when collecting only one side, and `-NoBuild`
when the app and service binaries have already been built. Local benchmark
canaries use Cargo release mode by default; add `-DebugLocalBenchmark` only for
local harness debugging.

Steady baseline:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/steady.transport.60s.json
```

Steady QUIC baseline:

```powershell
powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/run_transport_matrix.ps1 `
  -ScenarioPath tests/benchmarks/scenarios/steady.transport.60s.quic.json
```

Generated files:
- `manifest.json`
- `summary.json`
- `summary.csv`
- `sessions/<session_id>.probe.json`
- `logs/*.log`
- `reports/markdown-report.md`
