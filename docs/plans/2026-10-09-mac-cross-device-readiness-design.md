# Windows 到 MacBook Air M2 的跨设备调试前置设计

日期：2026-10-09。状态：供用户审阅的设计草案，未批准实现。

## 目标与验收

Windows LCX_ACE（192.168.1.136）作为控制端，MacBook Air M2（192.168.1.21）作为目标端。先完成正常授权的 30 秒真实画面基线，再根据运行数据做单变量优化。首次基线仅请求 `attended` 与 `screen.view`，使用现有 `cross.e2e.remote_display_smoke`；请求 1920×1080、60 FPS、H.264、20 Mbps，不改变 Mac 显示模式。

LAN 信任、系统录屏权限与每次会话授权分别验收。当前 Mac 输入注入没有实现，首期不承诺鼠标键盘控制。成功必须同时有实际解码、呈现计数、可见远端画面及选中路线证据；请求帧率、能力声明或本地编码基准不算跨设备成绩。

## 已有证据

- 双端 Git 主线为 `4b01ad4`。Mac 服务公告 build 为 `4b01ad44e878`；Windows 已安装常驻服务仍为 `5d4ac8146f1e-auto-enroll-v1-20261007`。
- Mac 重启后已解锁，UDP 21116 响应签名公告，LAN ID 为 `lan-RdeskLANDevice`，Mac 可以发现 LCX_ACE。
- Windows 原先落后约 2.6 秒，超过签名公告允许的 2 秒未来偏差。已正常启动 W32Time，改用实测可达的 `time.google.com,0x8`。服务报告 Leap 0/层次 2；复测公告年龄为 +4、+3、−3、−5 ms。未调整签名时窗。
- 修正时钟后，Windows 原生发现预检仍报 `peer_not_found`。Windows 默认仅广播探测；定向 UDP 临时探测成功不等于常驻服务已接纳 peer。
- 后续已备份原配置，写入服务级 `MRD_LAN_DISCOVERY_PROBE_ENDPOINTS=192.168.1.21:21116`，在活动会话为 0 时通过 `after_sessions` 正常重启，PID 46704 → 136676，健康和 UDP 所属进程验证通过。正常 UAC 管理员 core IPC 三次刷新仍均为 `peerCount=0`。
- 01:44 的正常 UAC 只读进程观测，保留只读进程句柄、核对原生 AMD64 架构、进程路径、SCM PID 和文件 hash，运行内部布局自检并复核观察后服务未变化，确认 PID 136676 的实际环境包含上述定向端点。仅输出指定配置值，没有导出完整环境或修改进程内存；此结果证明配置已进入进程，不能替代 Probe 实际发出和到达的证据。
- 8 秒限于两台设备 UDP 21116 的 128 字节报文头观测，只导出 Windows 到 Mac 的一个分片 `signed_announce`（在两个 NIC 组件重复记录）。接收计数存在，但没有导出的接收报文或服务 socket 交付证据；没有捕获到 Windows 定向 Probe，不据此声称定向发现生效。监视器和临时筛选器已恢复原空闲状态。仍需核对定向收发及协议接受阶段。
- 01:46 独立诊断复用现有编译 Rust 库，从临时 UDP 端口发送 4 次正常 Probe，收到 4 条 Mac 公告；`SignedLanAnnouncement::verify(received_at_ms)` 全部通过，签名端点全部等于实际 UDP 来源 `192.168.1.21:21116`，nonce 均不同。该结果排除这些观测报文的签名、时间、字段和来源绑定失败，不能证明服务 UDP 21116 已收包，也未执行生产 trust/replay/registry 接纳。原文和构建库出处保存在 `mac-announcement-validation-20261009.json`。
- 01:48 重跑同一安装服务的正常管理员 core IPC 观测，三次刷新全部 `peerCount=1`，Mac ID、IP、build 一致；服务健康、活动会话 0。**当前 Windows 发现已恢复**，生产 peer registry 接纳已得到 snapshot 证据。Mac 的 `p2p_available=false`、控制地址为空，仍需建立身份信任。此复测不能单独归因于校时、定向 Probe 或其他变化，也不证明定向 Probe 实际发出。成功报告另存 `windows-lan-observation-recovered-20261009.json`；此前空列表为历史状态。
- Mac 可信设备列表为空。生产 `ApproveTrustedDevice` 固定返回 `E_AUTHENTICATED_PEER_REQUIRED`；旧 `PairDevice`/`ApprovePairing` 也不能写生产持久化信任。内部原子 trust/audit 操作存在，但目前只有测试调用，没有可用的首次配对流程。
- Mac 本地确认验证要求 `anchor apple generic and identifier "com.a1112.rdesk"`。开发 ad-hoc 包不满足此要求。代码还硬编码进程/二进制名 `Rdesk`，实际开发包为 `Contents/MacOS/app`，存在独立打包兼容问题。
- 系统录屏授权列表未出现 Rdesk/MrdService；这不足以证明实际服务进程是否已有其他责任进程的授权。真实采集权限仍需在合法会话及正确签名产物上确认。
- Mac `security find-identity -v -p codesigning` 的只读命令成功返回，有效签名身份数量为 0；Apple Development、Apple Distribution、Developer ID Application 等类别均为 0。

证据文件位于 `target/cross-device-mac/`，失败报告中的 software/cpu_copy 等默认分类不能证明实际媒体后端。

## 可选推进路线

1. **推荐：补齐安全 LAN 首次配对和 Mac 产物就绪。** 可独立于公网登记工作，并与已提出的 QUIC P2P 打洞设计共用身份前置条件；需要实现新配对流程和完成真正的签名/系统授权。
2. **使用已登记的公网设备流程。** 需要 Mac 完成有效登记、信令和公网授权，仍必须解决签名/采集权限；当前不能靠这个选择直接得到画面基线。
3. **止于本轮诊断与发现修复。** 保存可复现证据，待具备正式签名产物和安全配对入口后重测；没有真实跨设备性能结论。

首期不使用裸 IP、设备名称或自签公告自动授信，也不把开发包签名失败改成允许。

## 最小安全 LAN 首次配对

配对是独立、限时、仅用于身份建立的流程。正常媒体/输入入口仍要求已有信任和会话授权。

1. 双端经过现有代码身份校验的本地 UI 主动开启配对。UDP 公告只提供未信任的候选端点和公钥信息。
2. 服务建立 pairing-only 握手，复用 Ed25519 设备身份和已有 Quinn/TLS 基础。验证密钥持有证明，将双方 key ID、key epoch、随机 nonce、用途、TLS channel binding、证书指纹及有效期固定绑定到 transcript。配对完成前不启动媒体、输入或文件传输。
3. 双端分别显示完整 SHA-256 公钥指纹，可辅助二维码。用户通过物理设备或可信带外渠道交叉核对。两端本地 UI 分别批准同一个 transcript。
4. 服务维护不透明的 pending pairing handle 和已验证、冻结的公钥/epoch/transcript。UI 只提交 handle 与批准/拒绝，不能任意上传公钥并写信任库。handle 必须一次使用、限时、可撤销，校验本地调用者身份。
5. 在授权安全门内复核 handle、撤销和 epoch 状态，复用 `approve_authenticated_peer` 与 `insert_trusted_device_with_audit`，原子提交 pinned key 和审计。已有同名设备不允许覆盖密钥；已撤销密钥不自动恢复。
6. 两端交换签名完成回执。单端数据库提交不能宣称双方完成；断线时显示“待对端完成”，允许同一事务标识幂等恢复，并阻止其他 transcript 替换。

首期采用完整指纹核对。仓库现有六位 `sas_code` 只是公开 transcript 的哈希截断，没有完整承诺/认证握手和抵抗自适应碰撞的协议，不直接用来进行首次配对。

配对只建立身份信任，不预先授予无人值守或权限范围。每次远程画面仍由目标端本地 `attended` 确认，并签发 `screen.view` 会话授权。

## Mac 打包与本地确认

- 保留现有 Apple anchor、bundle ID、内核 IPC 来源 PID、严格签名及 nested code 校验。
- 根据经过验证的 bundle 中 `CFBundleExecutable` 对齐实际可执行路径和 PID 发现，不按 bundle 文件名猜测二进制名，不仅凭同 UID 或路径信任客户端。
- 区分明确的开发 ad-hoc 产物与符合现有验证要求的签名产物。正式签名流程不得在结尾重新 `codesign --sign -` 覆盖已有证书签名；最终产物需用运行时同一 requirement 验证。
- 优先使用机器已有、合法的 Apple 签名身份；没有有效身份时如实报告，不能自动申请证书、采购或降低验证要求。
- 由 Mac 用户手动完成系统录屏授权。服务实际采集进程与签名身份必须稳定；UI 页面声明 supported 不替代真实采集验证。

## 架构与测试

复用身份、TLS、事务逻辑放在现有 `crates/`；配对协调和安全门在 `mrd-service`，本地 UI 仅展示冻结证据及提交批准。协议和 IPC 类型在共享 crate，生命周期与失效处理由服务持有。`junk/` 不参与架构决策。

安全测试覆盖：中间人替换公钥/证书、同名设备、错误指纹、单端拒绝、非可信 IPC 调用、重放/过期 handle、撤销竞态、审计或持久化失败、单端提交后的恢复，以及配对前零媒体/零输入。Mac 打包测试验证可执行名 `app` 与 `Rdesk` 的真实 bundle 对齐、伪造 PID/路径被拒、ad-hoc 仍被拒、最终签名不被覆盖。

联调先验证双端可信记录、授权快照和选中 `lan_quic` 路线；然后每秒保留两端同一 session 的媒体快照，测量 30 秒解码/呈现、显式重复帧、队列/丢弃、首帧、编码字节和关键帧占比。Mac 编码后端须从 Mac 本机读取。

当前实现未填充 `capture_non_repeated_frames` 与 `capture_freshness_unknown_frames`；不能由其零值或 total−repeat 推导 fresh FPS。VideoToolbox 后端名不直接证明硬件在用。QUIC mux lane counters 未通过 IPC 投影，不能声称本轮测得 lane 背压或发送成功。跨设备 wall-clock frame age 不作为精确端到端延迟。

## 与公网 QUIC P2P 设计的关系

本设计先补身份建立和正确本地授权，不实现新的 NAT 穿透。`2026-10-08-quic-p2p-hole-punching-design.md` 中的同一 UDP socket、版本化 grant、唯一路线胜出、输入屏障与回退策略继续保留；后续 WAN 打洞复用已建立的身份信任。

用户批准此设计后，先编写可分步验收的实施计划，再写实现和测试。未具备合格签名/系统权限时，代码测试通过也不能宣称真实画面基线完成。
