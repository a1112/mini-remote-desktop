# 共享纹理本机回环与双场景质量矩阵设计

## 背景

Windows 回环夹具已经能从 WinRT Graphics Capture 获取窗口纹理，并通过 NVENC、QUIC datagram 和 NVDEC 验证硬件编解码链路。当前 `shared_both` 只覆盖采集侧共享 BGRA。夹具将 NVDEC 输出固定为 CPU NV12，报告边界停在解码完成，D3D11 Present 没有进入同一条延迟链。

共享采集当前把 WGC 纹理拷到一个可共享 BGRA 纹理并刷新上下文。NVENC 再打开这个共享纹理，将内容拷到已注册的异步编码槽，并等待输入拷贝完成。NVDEC 已有外部 D3D11 设备、共享 NV12 槽和 GPU lease，D3D11 renderer 已有共享 NV12 SRV 缓存和 Present 计时。新的夹具需要把这些能力接成同一条可观测流水线。

## 目标

1. 为窗口和主显示器提供相同的本机回环测试入口。
2. 让 `shared_both` 完成共享 BGRA 采集、NVENC 编码、QUIC 回环、NVDEC 共享 NV12 解码和 D3D11 Present。
3. 将请求到 Present API 成功的 p50、p95、p99 和最大值作为主要 E2E 指标，向 1.5 ms 目标收敛。
4. 记录采集、编码、QUIC、解码、共享资源准备、绘制 Present、帧丢弃和 Present 跳过的阶段指标。
5. 在 20、30、40 Mbps 下对窗口和主显示器分别采集实际画面质量，输出实际码率、Y-PSNR、Y-SSIM 和延迟分位数。
6. 保留 CPU 和 `shared_capture` 作为对照路径，确保性能优化不会改变既有回环夹具的输入输出契约。

## 设计

### 测试数据流

窗口场景使用 `WinrtCapture::from_window_handle_shared_texture`。主显示器场景使用 `WinrtCapture::from_monitor_index_shared_texture`。两条入口都输出 `CapturedFrame::D3D11SharedBgra`。

夹具先创建独立的 Present 目标窗口，再创建 `D3d11Renderer` 并取得其 D3D11 设备指针。NVDEC 使用该设备指针创建外部设备互操作会话，并启用共享纹理输出。解码后的 `D3D11SharedNv12` frame 携带 GPU lease，转换为 `RenderFrame` 后直接送入 renderer。独立目标窗口避免把解码画面重新采集进源窗口。

QUIC 仍使用 `QuinnDatagramPair::loopback` 和 media payload v3。每个 access unit 的发送和重组完成后立即推入 NVDEC。renderer 的成功 Present 事件作为最终时间戳。

### 零拷贝优化顺序

第一阶段复用现有共享输入缓存、NVENC 异步编码槽、NVDEC 四槽池、renderer 的共享 SRV 缓存和 GPU lease。每个槽在 GPU 完成后才回收，保持采集纹理、NVENC 输入和 NVDEC 输出的生命周期清晰。

第二阶段为共享采集和 NVENC 增加可复用的三槽交接。采集侧不再让单个共享目标纹理承担所有帧的生命周期。NVENC 侧缓存每个共享句柄的打开资源和注册状态，只有槽首次进入或尺寸变化时创建 native 资源。GPU event 只在槽再次被回收时等待，避免每帧立即刷新并轮询。

第三阶段在同一适配器且资源契约满足时启用直接共享输入。直接输入失败时保留带原因的中间槽回退，并在报告中标记实际路径。回退路径仍然保持正确的帧顺序、时间戳和资源释放。

### 延迟边界

主要 E2E 从一次新的采集请求开始，到 D3D11 `Present` API 成功返回结束。夹具记录请求到采集、采集到编码提交、编码到 QUIC 重组、重组到 NVDEC 解码、解码到 Present 以及完整请求到 Present 的分布。

刷新率和 swap chain 配置单独写入报告。显示刷新引起的扫描出屏等待不计入主要 API 延迟，Present API 的成功事件仍然保留为平台边界证据。

### 画质采样

质量采样默认每 30 帧取一帧，避免质量 readback 改变主要延迟路径。采样时从源共享 BGRA 和解码共享 NV12 的 Y 平面复制到 staging texture，使用同一设备完成 map。比较有效画面区域，按下采样后的 Y 值计算 MSE、PSNR 和 SSIM，同时记录采样 readback 时间。质量采样不参与请求到 Present 计时。

报告同时保存采样数量、实际编码字节、实际平均 Mbps、关键帧数量、解码帧数、Present 成功数、跳过数和重组器异常数。

### 运行矩阵

默认编码器使用 H.264 NVENC P1 UltraLowLatency，以便把 1.5 ms 目标与码率变量分离。编码器和分辨率通过环境变量覆盖，后续可以复用同一 runner 比较 HEVC 和 AV1。

| 来源 | 码率 | 内存路径 | 样本 |
| --- | ---: | --- | ---: |
| 当前可见窗口 | 20 Mbps | shared_both | 300 |
| 当前可见窗口 | 30 Mbps | shared_both | 300 |
| 当前可见窗口 | 40 Mbps | shared_both | 300 |
| 主显示器 | 20 Mbps | shared_both | 300 |
| 主显示器 | 30 Mbps | shared_both | 300 |
| 主显示器 | 40 Mbps | shared_both | 300 |

每个 shared_both 组合保留同配置的 CPU 对照开关。质量和延迟报告按来源、码率、内存路径和编码器分组，避免把不同采集来源混合到同一分位数。

## 文件范围

- 修改 `crates/mrd-capture-winrt/src/windows_impl.rs`，维护共享采集槽并暴露质量采样需要的资源信息。
- 修改 `crates/mrd-encode-nvenc/src/lib.rs`，复用共享输入注册和异步槽生命周期，增加直接共享输入的可诊断回退。
- 必要时修改 `crates/mrd-decode-nvdec/src/lib.rs`，补齐共享输出状态和诊断计数，保持现有 CPU 输出兼容。
- 修改 `crates/mrd-render-d3d11/src/lib.rs`，补充 Present 目标和共享资源计时接口，复用现有缓存和 lease 完成边界记录。
- 修改 `tests/integration/windows_capture_quic_present.rs`，接入窗口和主显示器、独立 Present 目标、共享 NVDEC 输出、Present 事件和画质采样。
- 修改 `tests/integration/Cargo.toml`，在 Windows 测试目标加入所需的 Win32/D3D11 依赖。
- 修改 `tests/benchmarks/scripts/run_windows_capture_quic_present.ps1`，增加来源、显示器和质量采样参数，并提供 20/30/40 Mbps 双场景矩阵入口。
- 为纯逻辑的路径选择、报告契约、质量统计和槽回收增加单元测试。真实 GPU 测试继续使用 `#[ignore]`，由脚本在支持 NVIDIA 的 Windows 主机执行。

## 验收标准

1. CPU、`shared_capture` 和 `shared_both` 的报告都能区分内存路径，现有回环契约测试继续通过。
2. `shared_both` 报告的 `pipeline_boundary` 为 D3D11 Present API，并且 `presented_frame_count`、解码帧数和重组完成数可交叉核对。
3. 窗口和主显示器两类来源都能完成 20、30、40 Mbps 运行，报告包含有效画质样本和实际码率。
4. 源纹理、NVENC 资源、NVDEC lease 和 renderer SRV 在所有正常及错误路径都能释放或安全回退。
5. 单元测试、Windows 编译检查和脚本契约测试通过。真实硬件报告明确记录驱动、GPU、分辨率、刷新率、Present 模式和当前实际路径。
6. 结果同时给出 1.5 ms 目标的 p50 和 p95，若目标未达成则保留完整分阶段数据用于下一轮优化。

## 风险与回退

- WGC、NVENC、NVDEC 和 renderer 可能选择不同的 DXGI adapter。创建 NVDEC 时使用 renderer 的设备指针，并在共享资源打开失败时报告 adapter 诊断。
- 直接共享输入需要源纹理在 NVENC 读取期间保持不变。三槽交接和 GPU lease 是启用直接路径的前置条件，生命周期不满足时自动使用现有中间槽路径。
- 隐藏 Present 目标可以测量 Present API，但不能代表显示器扫描出屏。报告保存 swap chain 和显示刷新信息，必要时用可见目标做补充运行。
- 实际桌面内容会随时间变化。质量样本与对应时间戳、来源和码率写入报告，避免将不同场景的结果直接合并。
