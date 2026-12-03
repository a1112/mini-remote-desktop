# Rdesk 内核、UI 与动态库边界

## 运行方式

| 宿主 | 调用路径 | 状态归属 |
| --- | --- | --- |
| Rdesk | Tauri 窗口 → 本机 IPC → `mrd-service` 启动器 → 已签名的 `mrd-resident` 动态库 | 常驻内核持有设备身份、授权、传输、媒体和会话。窗口持有显示表面及其连接。 |
| 嵌入式应用 | 应用 → `mrd-sdk` C ABI → 同一份 `mrd-resident` 动态库 | 每个宿主提供私有数据目录和存储密钥，各自持有设备身份。发现、配对、同意、撤销沿用服务的用例和权限检查。 |
| 诊断工作台 | Rdesk → 私有标准输入输出 → `mrd-workbench` | 子进程持有诊断管线。父进程退出会关闭管道。 |

UI 的生产依赖面包括 IPC 类型、窗口管理和本地呈现。依赖方向可用 `cargo tree --locked -p app -e normal` 检查。SDK 的生产依赖面可用 `cargo tree --locked -p mrd-sdk -e normal` 检查。Windows 的交互桌面沿用会话代理。macOS 的新显示通道将解码放在服务一侧，再把像素交给窗口。现有客户端可协商已有协议。

`WatchDisplayView` 将一个窗口绑定到专用 IPC 连接。同一会话可以有多个视图。连接断开时，服务撤销该连接的租约，最后一个同名视图离开时才移除显示表面。最后一个控制视图离开时，服务通过已授权的输入通道发出按键释放。会话可重新附着，终止由显式停止、授权撤销或会话超时控制。

## 动态库契约

`crates/mrd-plugin-api/include/mrd_plugin.h` 定义 ABI 主版本、函数表长度、角色、指针所有权和同步回调。常驻启动、嵌入式会话和编解码分别有版本化查询入口。宿主与动态库交换 C 类型、句柄和定长缓冲区。SDK 的公共入口见 `crates/mrd-sdk/include/mrd_sdk.h`。

`active.json` 包含签名覆盖的原始清单文本。加载器验证独立信任的 Ed25519 公钥、清单签名、平台、CPU 架构、角色、ABI 和文件 SHA-256。安装器先写内容寻址的库文件，再原子替换生效清单，同时保留上一代。服务启动和 SDK 打开时固定清单。运行中的嵌入式宿主把同一份已签名清单传入内核，内核重新验签。更换常驻库须重启进程。

官方清单包括六个独立后端。`capture` 提供屏幕源和原生帧，`input` 提供系统键鼠适配器，`audio` 提供采集和播放，`hardware-codec` 提供 VideoToolbox、NVENC、NVDEC 及平台解码工厂，`transport` 提供 QUIC 和 WebRTC，`openh264` 提供软件 H.264。常驻内核仍持有认证、授权、重连、协商和会话生命周期。Windows 登录会话代理沿用同一签名清单加载桌面能力。

五类新增后端通过 C 查询入口协商内部 Rust 函数表。构建标识覆盖 rustc、目标、构建配置、锁文件和共享接口源码，使混装的 Rust 表在使用前失败。该接口能持有原生帧租约和异步传输句柄。分发时一起构建各库。已载入库保持映射直到宿主退出，升级和回滚在重启后生效。第三方扩展仍需要受限进程与公开协议。macOS 的 IOSurface 跨进程传递以及 Linux 每登录会话的 Portal 代理仍待接入。

## 构建与复验

独立构建常驻服务和 C SDK 可执行 `node scripts/packaging/prepare-kernel.mjs --sdk`。构建独立桌面 UI 可在 `apps/Rdesk` 运行 `pnpm tauri build --ui-only`，开发时使用 `pnpm tauri dev --ui-only` 连接已运行的服务。

Mac 双机可使用[最小远控签名包](../../tests/kernel-sdk/REMOTE_CONTROL.md)。包内保留常驻服务、采集、输入、硬件编解码、软件 H.264 回退和传输。不同编码与解码实现共用已有接口，LAN 会话依据发送端能初始化的编码器和接收端能用的解码器协商。显式选择的编码仍按请求检查。单项计时和按阶段定位瓶颈使用[内核优化调试器](../../tests/benchmarks/kernel-debugger.md)。

在仓库根目录构建和运行接入测试，使用 `MRD_PLUGIN_SIGNING_KEY_FILE` 指定发行方的 Ed25519 私钥。开发构建可以使用脚本生成的本地密钥。发布包只分发公钥和签名清单。

```sh
node scripts/packaging/prepare-kernel.mjs --sdk --with-workbench --profile=debug
cargo check --locked --offline -j1 -p mrd-kernel -p mrd-sdk -p mrd-workbench
python3 tests/kernel-sdk/check_dependencies.py
target/debug/mrd-service --probe-kernel-backends
cargo test --locked -p mrd-service --lib attended_lan_session_proves_controller_key_before_both_sides_stream
MRD_TEST_PROFILE=target/debug python3 tests/kernel-sdk/test_installed_runtime.py -v
node --test scripts/packaging/backend-catalog.test.mjs apps/Rdesk/scripts/verify-macos-bundle.test.mjs
```

macOS 可通过签名 LAN 测试验证从采集到解码的完整路径。默认使用合成画面。具备屏幕录制权限时，可用 `--capture-source-id` 指定本机显示源。测试隔离设备与会话状态，只记录帧数和尺寸。

```sh
bash tests/benchmarks/scripts/run_local_dual_process_lan_canary_macos.sh --verify-signed-session
```

`tests/kernel-sdk/codec_roundtrip.c` 是 C 调用示例。它通过签名后端实际编码并解码测试图案。macOS 上还可运行 `codesign --verify --deep --strict target/debug/MrdService.app` 和 `target/debug/MrdService.app/Contents/MacOS/mrd-service --probe-openh264`。服务包将可执行文件放在 `Contents/MacOS`、签名库放在 `Contents/Frameworks`、清单和公钥放在 `Contents/Resources`。开发目录恢复上一代使用 `node scripts/packaging/backend-catalog.mjs --rollback target/debug`，随后重启宿主。正式签名的 macOS 包通过替换整个经签名的包更新。

若多个检出共用 `target/debug`，请为复验分配属于当前检出的目标目录。下面的命令将所有输出放在临时目录中。

```sh
check_dir=$(mktemp -d)
CARGO_TARGET_DIR="$check_dir" cargo check --offline --locked -j1 -p mrd-kernel -p mrd-sdk -p mrd-workbench
```

Linux 的 `apps/mrd-service/linux` 提供 systemd 系统服务与专用账户定义。服务从 `LoadCredentialEncrypted` 读取 32 字节的 `mrd-store-key`，持久化在 mode 0700 的状态目录。管理端点和核心端点均限定为服务账户访问。登录前的机器身份与发现可独立于图形会话启动。图形采集和输入仍需要登录会话授权。
