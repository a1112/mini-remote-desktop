# Rdesk 内核优化调试器

从仓库根目录运行。调试器复用签名内核性能探针，默认使用 Release 最小远控包，音频单测默认使用完整包。构建和探针在独立 Cargo 目标目录运行，无需安装服务。

## 单项调试

```sh
python3 tests/benchmarks/scripts/debug_kernel.py component codec
python3 tests/benchmarks/scripts/debug_kernel.py component capture --capture-source macos:display:0x1
python3 tests/benchmarks/scripts/debug_kernel.py component transport --no-build
```

可选能力为 `loader`、`capture`、`codec`、`input`、`audio` 和 `transport`。`codec` 同时报告编解码调用 P95、串行往返 FPS 和平均压缩大小，便于对照同分辨率下的 VideoToolbox 与 OpenH264。`input` 使用本机进程内拦截事件，`audio` 使用系统参考音和静音播放探针。实屏、输入和音频需要相应的本机权限。签名完整包可用 `--bundle full` 显式选定，完整包的 `loader` 还会采集每个动态库的加载读数。

## 流水线调试

```sh
python3 tests/benchmarks/scripts/debug_kernel.py pipeline \
  --source native --capture-source macos:display:0x1

python3 tests/benchmarks/scripts/debug_kernel.py pipeline --no-build \
  --session-profile 1080p60 --codec h264 --codec hevc
```

默认用合成帧跑一个授权会话，由产品路径根据两端能力自动协商编码和档位。`--source native` 使用当前本机选定的实屏。指定 `--session-profile` 可以固定 `360p30`、`720p30` 或 `1080p60`，这时默认 H.264。重复 `--codec h264 --codec hevc` 可在同一档位对照两种编码，实际使用的后端见报告。调试报告包含请求到首帧、实际协商的后端和分辨率、稳定帧率、资源消耗、丢帧及阶段 P50/P95/P99。阶段时间来自独立的滚动窗口，存在等待和异步交叠。QUIC 异步复用的逐帧发送耗时和屏幕实际呈现时间目前没有探针。

## 对照与产物

调试器在输出目录保存 `debug.md`、完整 `report.md`、`results.json`、`metrics.csv` 和原始日志。`--no-build` 复用指定 Cargo 目录的签名产物，仍编译需要的测试探针。`--target-dir` 在最小包自动构建时应以 `mrd-remote-control` 结尾。已构建的最小包可直接使用默认 `target/mrd-remote-control`。

```sh
python3 tests/benchmarks/scripts/debug_kernel.py inspect /path/to/results.json --only session
python3 tests/benchmarks/scripts/debug_kernel.py pipeline --no-build \
  --baseline /path/to/previous/results.json --max-regression-pct 15
```

基线使用同一主机、构建类型、签名包、采样配置和实际工作负载。建议先用短轮次定位问题，再用相同配置多轮重测变更前后的数据。探针只读取测试中的阶段诊断和产物，不修改设备选型或会话策略。
