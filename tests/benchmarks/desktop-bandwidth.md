# 桌面内容、画质与带宽

在仓库根目录执行以下命令。每个场景使用新的编解码器和一对证书固定的 127.0.0.1 QUIC 端点，只读取程序生成的 NV12 画面。默认每项三轮，单进程串行测量。构建默认单并发，已有编译目录可传给 `--target-dir`。

```sh
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline --office-udp-kbps 500
```

默认比较自动切换、8 Mbps OpenH264 和 500 Kbps OpenH264。下面的第二条命令可对独立复跑应用相同的基线。每次输出到新的目录。首次运行需要事先缓存 Cargo 锁定的依赖。

```sh
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline \
  --scenes scroll --policies desktop-spans desktop --output target/scroll-reference
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline \
  --scenes scroll --policies desktop-spans desktop --baseline target/scroll-reference/results.json
```

已有多轮报告可直接交给 `--check-report 路径/results.json --office-udp-kbps 500`，也可同时提供 `--baseline`。该入口从原始试次重算汇总，输出带文件摘要的 JSON 回执。办公室门限要求三种场景的每轮实解码至少 29.5 fps，并且 95% 以上的帧在下一个采集时刻前解码完成。

## 输入与测量

| 项目 | 约定 |
|---|---|
| 输入 | 1920×1080，紧密排列的 NV12，30 Hz 定时调度，8 秒共 240 帧。每轮从首帧开始。静止文本、每秒六个新增数字、逐帧滚动五行像素、全屏运动纹理使用与 OpenH264 定向回归相同的样本 |
| 混合场景 | 每两秒切换，依次为静止文本、仅色度变化的移动色块、全屏运动、恢复静止。发送端只接收像素和时间戳。按源帧编号记录实际换码，并记录各秒 UDP 字节 |
| 字节 | 编码字节与 QUIC 正反方向 UDP 载荷独立计数。含首帧、应用封装、QUIC 开销和重传。握手后预热连接，最后留出 ACK 窗口。音频、IP 头与链路层字节在此计量范围之外 |
| 时间 | 码率按媒体时长计算，Kbps 使用 1000 进制。实际解码 fps 按墙钟计算。每帧记录编码、传输、解码和计划采集时刻到完成解码的 P50/P95/P99，另记首帧、最大源帧间隔和赶上下一帧截止时间的帧数 |
| 图像 | 自研无损帧在接收端逐字节校验 Y/UV。H.264 在实际解码帧上按轮换的 8×8 网格计算亮度、色度均方误差，两种模式在混合误差中使用相同空间权重。打字场景还校验笔画，48 个字符各有五帧的可见窗口 |
| 资源 | 每个样本在独立进程运行。Unix 记录进程用户态加内核态 CPU 时间与峰值 RSS。CPU 中一个核为 100%，包括两端、图像生成、质量读回和校验 |
| 自动判定 | 必须有真实字节计数与收发对应关系。办公室三场景的自动策略需交付全部 240 帧，保持 Y/UV 无损和全部新增字符。可配置前向 UDP 上限。混合场景验证桌面 → 视频 → 桌面的恢复 |
| 跨版本对照 | 复用内核性能报告的样本、汇总与 CSV 契约。检查主机、语料哈希、负载、编译参数、实际路径、单位与方向。缺样本、缺指标或质量失败均返回非零。基线变动超过 `--max-regression-pct` 也返回非零。JSON 保留原始试次，CSV 提供各轮中位数与范围 |

当前探针终点是内存中的已解码画面。真实屏幕呈现、输入反馈、音频、无线网络和 TURN 由对应会话基准与双机验收独立计量。现有签名 VideoToolbox H.264/HEVC 性能入口见[内核性能说明](README.md)。

## 同画面的硬件编码参考

macOS 上可运行 `python3 tests/benchmarks/scripts/run_videotoolbox_scene_reference.py`。需要本机已有带 VideoToolbox 的 FFmpeg、ffprobe 和 rustc。它以同一批打字和高运动 NV12 输入比较硬件 H.264/HEVC 的 500 Kbps 和 8 Mbps 目标，各测一轮。每个编码文件须包含全部 240 个有序时间戳，硬件解码后逐像素计算误差并核对新字。此项单列视频载荷和离线解码帧数，可与同素材的实时 QUIC 报告配套阅读。

## 实验格式与切换

`mrd-codec-desktop` 实现桌面预测、封装和解码。独立关键帧和扫描行更新使用 Zstandard 1 级压缩。重复帧只携带帧头。编码器分别查找亮度和色度平面的垂直偏移，逐行比较预测像素，传输每个发生变化的扫描行的最小连续字节区间。密集改动可生成新的独立关键帧。时间戳来自采集时钟，正常每四秒刷新，显式刷新可立即发出关键帧。

`MDT1` 帧头为魔数、类型 u8、宽和高各 u16、序号 u64、采集微秒 u64，整数为小端。更新依赖前一序号。解码端限定帧长、几何、解压尺寸与窗口，在应用预测前验证全部扫描行。序号间断后可用独立关键帧恢复。两种参考帧都使用紧密排列的 NV12。

`hybrid` 功能使用 `MDH1` 封装，包含类型 u8 和采集微秒 u64。桌面流有 500 Kbps 应用字节预算与 64 KiB 初始突发额度，单个增量预算为 4 KiB。超出额度可切入已有 OpenH264 桌面编码器。视频目标在此试验为 8 Mbps。安静片段会触发桌面探测，持续运动时也会定期重试。两种模式均从可独立解码的图像开始，解码端拒绝未知版本、时间倒退和缺少参考的切换。

此格式通过显式实验入口运行。Rdesk 产品会话继续协商现有编解码器。接入正式客户端需要双方声明版本与格式、设置消息尺寸上限，处理显式请求关键帧和重连，并在渲染、实际拥塞与已授权异网会话中验证。

## 同一 QUIC 流中的硬件视频

macOS 上可以比较三种策略。三者均从 1920×1080 的源画布取样，在桌面片段完整保留原始像素，进入视频时使用 VideoToolbox 低延迟 H.264 High。解码端只接受双方选择的封装和尺寸。

| 策略 | 视频编码目标 | 视频编码尺寸 | 封装 |
|---|---:|---|---|
| `adaptive-vt` | 8 Mbps | 1920×1080 | MDH2 |
| `adaptive-vt-500k` | 500 Kbps | 1920×1080 | MDH2 |
| `adaptive-vt-500k-half` | 500 Kbps | 960×540 | MDH3 |

```sh
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline \
  --policies adaptive-vt --office-udp-kbps 500 --output target/desktop-quality
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline \
  --scenes motion mixed --policies adaptive-vt-500k adaptive-vt-500k-half \
  --video-udp-kbps 500 --output target/desktop-low-rate
```

接收端核对每个原生编解码回调的采集微秒和解码尺寸。编码会话创建时强制硬件，支持查询的系统另外记录硬件属性。解码会话必须返回实际硬件标记。首次建立编码器的耗时保存在 `codec_open_ms`。首帧指标包含延迟建立解码器的时间。每次提交最多等待回调一秒，整个探针由独立子进程限时 90 秒。系统原生提交和销毁函数的耗时也受进程超时覆盖。[Apple 低延迟模式](https://developer.apple.com/videos/play/wwdc2021/10158/)

硬件主动丢帧会保留在结果中。报告同时给出成功解码帧的画质，以及丢帧时继续显示上一张实际画面的时间线误差。首次出图前无图的数量单列。半尺寸模式对视频模式下的整幅图像降采样，发送端对亮度和两个色度通道各做 2×2 平均，接收端按最近邻还原至 1080p 后核对。切回文档后恢复全分辨率无损。持续视频每四秒请求独立关键帧，进入视频和显式恢复立即请求。

硬件定时验收要求每轮解码全部 240 帧、至少 29.5 fps、至少 228 帧赶上下个采集时刻，并交付末帧。可给现有报告追加 `--check-report 路径/results.json --video-udp-kbps 500 --max-timeline-luma-mse 20` 复核。这里的 20 是可选画质门限示例。视频带宽门限按包含视频的整个试次平均计算，混合场景另列每秒的突发。门限失败保留原始测量，并以非零状态退出。

### 在限速连接上复跑

```sh
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline --link-kbps 500 \
  --scenes static typing scroll --policies adaptive-vt --repeat 3 --office-udp-kbps 500
```

`--link-kbps` 调整这次测试连接的实际传送容量。回环上的 UDP 转发器只连接这对临时端点，逐包等待与包长对应的串行发送时间，QUIC 证书固定和反向 ACK 流继续生效。报告独立检查转发包数、字节数和实际等待时间。比较基线时要求容量相同。首帧与后续周期关键帧都在链路上实际发送，因带宽排队而错过下一个采集时刻的帧会计入超期。此项使用本机调度，时钟粒度也会增加延迟。

已知链路容量时，桌面编码器先按原方式生成独立关键帧。若帧长超过一帧的传输额度，且第一次压缩已达到 16 倍，编码器再试 Zstandard 12 级并保留较小结果。这样可缩短文字页首帧和周期刷新在窄带链路上的发送时间。增量帧、高熵视频探测和解码格式沿用原有实现。同一命令增加 `--reference-keys` 可在相同限速条件下测量原关键帧。原始数据记录每帧预算和成功缩小的候选关键帧数。

## 平移、遮挡与独立运动对照

`adaptive-vt-pan` 与 `adaptive-vt-pan-500k` 是本机探针可选择的实验流格式。两端显式选择同一格式。Rdesk 产品的会话协商仍使用已有视频格式。桌面和视频的基础策略分别沿用无损 NV12 和实时 H.264。

- 编码器在相邻输入的亮度平面取 24 个空间分散的对比区域，在 ±24 像素内寻找位移。至少四个可辨识区域中须有四分之三同意。发送端将 Y 和成对的 UV 变换到稳定画布，接收端用随帧传来的绝对坐标还原。首次进入纹理运动时保留独立参考，之后扫描两个平面，分别更新新露出和被遮挡的像素。
- 每个 `MVP1` 消息由四字节标识、两个小端 u16 坐标和一个内层消息组成。基础帧沿用 `MDH1` 或 `MDH2`。自研 `MVD1` 更新携带上一幅已发送画面和当前画面的微秒时间戳、采样间隔，以及一份 Zstandard 压缩的绝对像素矩形。每个 32×32 块最多一个矩形，同一幅中更新区域最多占原始字节的八分之一。能装入预算时保留原像素，超出时按像素块求均值。含连续同色像素的亮度矩形可以较细间隔采样。解码器先验证整份记录，再更新参考图像。
- 低带宽模式允许独立的 `MVK1` 空间参考帧，携带尺寸、当前时间戳、采样间隔和压缩后的 Y、U、V 采样值。接收端还原成原尺寸，原图细节受采样间隔限制。运动期间每四秒或显式请求时可刷新。发生无法预测的跳切时也可发送独立参考。预测中断的普通视频从独立 H.264 帧恢复。缺失上一幅画面的更新会被拒绝，新的独立帧可以恢复。
- 更新包上限为额定每帧字节数的 70%。指定实际链路容量时，增量最多使用半个帧间隔的传输额度，空间参考最多两个间隔，仍须满足编码目标的预算。报告记录选定上限和两个包型实测最大长度。相同图片内容的重复区域可能来自有损参考，某一帧的更新字节精确也不能说明整幅画面无损。

原 `motion` 样本是一幅纹理整体平移。额外的 `color-pan` 从更大的彩色图中取景，每 40 帧换向，含一次幅度超出搜索范围的跳切，以及单独运动的四位标记。`independent-windows` 的四个区域沿不同方向运动。编码器只收到 NV12 与采集时间。报告保存新样本源码的 SHA-256，逐帧核对移动标记四位是否全部正确。实时验收另外要求 240 个输入中至少 228 个标记完整可读。时间线误差计入显示旧画面的时刻，满足帧数和带宽只说明相应两项达标。

```sh
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline \
  --scenes motion color-pan independent-windows mixed --policies adaptive-vt adaptive-vt-pan \
  --repeat 3 --output target/pan-high
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --check-report target/pan-high/results.json \
  --compare-policies adaptive-vt adaptive-vt-pan
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline --link-kbps 500 \
  --scenes motion color-pan --policies adaptive-vt-pan-500k --repeat 3 --video-udp-kbps 500
```

同一报告的策略对照返回同一场景同轮候选减基线的差、单位、性能方向和差值中位数，同时附报告与可执行文件摘要。可用 `--max-timeline-luma-mse` 对画质设独立门限。整轮源帧、真实网络发送量、峰值、截止时间、标记和质量门限分别保留。

## 多窗口运动与窄带画质

探针两端可选 `adaptive-vt-regions`（8 Mbps 编码目标）或 `adaptive-vt-regions-500k`（500 Kbps 编码目标）。编码器根据相邻图像寻找多个位移，用 32×16 像素网格描述各区域如何从前一幅图预测。它分别处理亮度和色度，在遮挡边缘及新露出的区域发送修正像素。场景名和窗口坐标只供生成测试输入使用。静止、打字、整页滚动和整屏平移继续走原有策略。

接收端通过 `MVR1` 的基准和当前时间戳校验参考图，先验证位移表、修正区域和像素，再替换显示帧。更新可选用 32、64 或 128 像素的修正块，每次按整包核对预算。无法装入增量时可用独立的 `MVK2` 空间参考，接收端按采样块的中心插值恢复到原尺寸。连续一秒内的普通修复遵守单帧更新预算。周期刷新和明确要求的关键帧仍有独立的突发预算。窄带参考会损失纹理和颜色细节。

除四个等分区域各自运动的 `independent-windows` 外，`layered-panes` 包含背景、两个非网格对齐且互相遮挡的窗口，以及独立移动的四位标记。两种窗口样本每轮还须实际解码至少 216 个带位移表的更新。原有 240 帧完整解码、29.5 fps、228 帧按时、末帧以及 228 个标记正确的门限继续生效。报告另列位移数、修正块尺寸、包长和预算回退次数。

`overlay_trail_luma_mse` 比较移动标记经过 1、3、6 帧后露出的背景与同一时刻源图的亮度。240 帧从首帧即有图时共取 36,197 个样本。遇到保持旧画面的时刻仍计入误差。整屏亮度、色度和此处的局部误差分别记录，数值越低越好。

```sh
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline --link-kbps 500 \
  --scenes independent-windows layered-panes --policies adaptive-vt-regions-500k \
  --repeat 3 --video-udp-kbps 500 --output target/regions-500
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --check-report target/regions-500/results.json \
  --max-trail-luma-mse 1000
python3 tests/benchmarks/scripts/desktop_frame_preview.py --report target/regions-500/results.json \
  --binary target/release/examples/desktop_probe --scene layered-panes \
  --policies adaptive-vt-regions-500k --frame 90 --output target/regions-frame90
```

1000 是可替换的局部门限示例。预览命令要求与报告相同的可执行文件摘要，并在相同链路条件下重放。它输出同一源坐标的 256×128 原图及解码图、源与显示时间戳、RGB 摘要和 `crops.svg`。`fresh` 表示解出了该源时刻的新帧，`held` 会标明仍在显示的旧帧时间，`waiting` 表示尚无画面。预览单独运行，计时验收使用普通试次。

### 逐帧定位过期画面

采集时添加 `--frame-trace` 会在 `results.json` 的每个试次中记录所有源帧相对其计划采集时刻的纳秒数，包括开始生成画面、开始和结束编码、完整消息送达、开始和结束解码。限速连接另存消息传送区间内转发器实际处理的 UDP 字节和耗时。区间外的协议流量记录在整轮计数器中。编码器丢弃输入时交付字段为空，接收端尚无新图时解码结束时间为空。

```sh
python3 tests/benchmarks/scripts/run_desktop_bandwidth.py --offline --frame-trace --link-kbps 500 \
  --scenes color-pan mixed --policies adaptive-vt-regions-500k --repeat 3 --video-udp-kbps 500
```

逐帧记录在内存中留存，试次结束后写入。转发器按 UDP 包发送完成时计数，跨过采样边界的包会把整包服务时间记入完成时所在的区间。报告列出已解码但超时的源帧范围，并独立从时间戳重算按时帧数、各阶段 P50/P95/P99，再核对编码字节数、帧数和模式切换。跨报告比较要求两次采集使用相同的逐帧计时设置。
