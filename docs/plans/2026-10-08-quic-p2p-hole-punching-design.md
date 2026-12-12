# 原生 QUIC 公网 P2P 打洞设计草案

状态：待评审。基线：2026 年 10 月 8 日主线提交 `4b01ad44e878`。首期覆盖 Windows、macOS、Linux 桌面端；移动端通过能力协商继续使用现有传输。

推荐在现有 WebRTC DirectFirst 与 TURN 回退之上增加原生 QUIC 公网直连。双方在同一个 UDP socket 上完成 STUN 地址发现、ICE 连通性检查和 QUIC 通信，由 `mrd-service` 统一持有会话、权限和选路状态。直连失败时沿用现有 WebRTC 回退，不要求用户手工配置端口映射。

## 当前主线能力

当前代码已经支持 WebRTC P2P，不能把早期 relay-only 文档当作当前行为。

| 能力 | 当前实现 | 本次设计的接入点 |
| --- | --- | --- |
| 自动选路 | `handlers/session.rs` 的 Auto 先检查新鲜、已认证的 LAN 缓存，未命中时使用 WAN DirectFirst | 在双方支持新协议时增加原生 QUIC 尝试 |
| 强制中继 | IPC `WanRelay` 对应签名 `RelayOnly` | 继续直接进入现有中继路径 |
| WebRTC 打洞 | WAN v3 已有 `DirectFirst`；从验证过的 TURN UDP authority 派生 STUN，使用 `IceTransportPolicy::All` | 作为兼容路径，并复用授权及目录验证原则 |
| 路由证明 | 核验实际 nominated ICE pair；RelayOnly 要求 relay/relay | 为 QUIC 增加独立的选路与身份验证证据 |
| QUIC | 现有 listener/client 分别使用 `Endpoint::server/client` 创建 socket，mux 将它们归类为 LAN | 增加预绑定 socket 接口、UDP 分流与 WAN route 类型 |
| 中继迁移 | 已有签名目录、generation、稳定 mux 与权限屏障 | 跨传输切换需要扩展，不能把已有 WebRTC 迁移直接视为 QUIC 热切换 |

源码入口：

- `apps/mrd-service/src/handlers/session.rs:300` 与 `:495`。
- `apps/mrd-service/src/transports/webrtc.rs:92`、`:369` 与 `:798`。
- `crates/mrd-signal-proto/src/initial_v3.rs:24`。
- `crates/mrd-transport-quic-quinn/src/lib.rs:148`、`:190` 与 `:651`。
- `apps/mrd-service/src/transports/quic.rs:52`。
- `crates/mrd-application/src/ports/transport_mux.rs:173`。
- `crates/mrd-session/src/route.rs:6`。

`heartbeat-rs` 保留在线与 LAN discovery 职责。公网映射发现和认证候选交换放入专门的穿透适配器与现有签名信令链路。

## 方案比较

| 方案 | 收益 | 成本及限制 |
| --- | --- | --- |
| 原生 QUIC 打洞，加现有 WebRTC 回退，推荐 | 复用桌面 QUIC 数据通道，将公网直连接入现有会话编排 | 需要同 socket ICE、签名协议和跨传输切换验证 |
| 优先验证现有 WebRTC DirectFirst | 代码改动最少，已有 ICE 与 TURN | 不增加原生 QUIC 公网能力；仍需要真实跨 NAT 验收 |
| 自建 UDP 打洞和专有中继 | 可以完全定制 | 需要维护认证、流控、拥塞控制和中继，首期不采用 |

STUN 发现的映射地址不是连接成功证据。ICE 还需要双方交换候选、执行连通性检查并选定候选对。[STUN 规范](https://www.rfc-editor.org/rfc/rfc8489.html)，[ICE 规范](https://www.rfc-editor.org/rfc/rfc8445.html)。

## 模块分工

新增 `crates/mrd-nat-traversal` 作为基础设施适配器，封装 UDP socket、成熟 ICE 实现的适配、STUN 事务、候选检查及 UDP 分流。实现前先验证锁定的 ICE 库能否使用外部 socket；不能接入时应调整适配器选择，不能通过另开 socket 模拟复用。

`mrd-application` 增加抽象 `NatTraversalPort`，负责准备、应用认证过的远端描述、等待候选对、取消和关闭。领域层只保存候选摘要、generation、选定路由及状态，不依赖 Quinn、SDP 或操作系统 socket 类型。

`mrd-session` 增加 `QuicWanDirect` 路由类型及穿透子状态。现有生命周期仍以 Connected、Streaming、Failed、Closed 表达会话状态；候选收集和探测进度通过子状态投影，不为探测成功提前进入 Streaming。

`mrd-service` 负责授权、协议协商、探测 deadline、验证 QUIC 会话身份、选路提交、回退、媒体启动和清理。`Rdesk` 通过 IPC 请求连接并展示“直连 QUIC / 直连 WebRTC / 中继”；探测凭据、候选和签名 grant 保留在服务内。

## 同 socket 探测和传输

每个候选 base 对应一个持久 UDP socket。IPv4、IPv6 和不同网络接口可使用不同 socket，但某候选的 STUN、ICE 检查和最终 QUIC 必须复用同一个 socket、相同源端口和接口。不能把一个 socket 发现的公网映射用于另一个新建的 QUIC endpoint。

一个接收循环独占底层 socket，将有效 STUN 包送入事务与 ICE 状态机，将 QUIC 包送入有界队列；两种组件不能竞争调用 `recv_from`。未知包、无效长度和过期事务先丢弃。队列、接收批次和任务取消都设置上限。

Quinn 使用 `Endpoint::new_with_abstract_socket` 接入 `Arc<dyn AsyncUdpSocket>`。适配器保留发送目的地址、接收源地址、本地目的 IP、接收接口、发送源 IP、ECN 和分段元数据，并维持正确的唤醒语义；多接口下实际源地址必须与 nominated base 一致。探测结束后仍保留 STUN sidechannel，支持地址检查和恢复。锁定的 Quinn 0.11.11 支持预构建抽象 socket；持续分流是本设计的应用方式。[Quinn Endpoint API](https://docs.rs/quinn/0.11.11/quinn/struct.Endpoint.html#method.new_with_abstract_socket)。

双方都主动发送经过认证的 ICE connectivity checks，以打开各自 NAT 的出站映射。ICE controlling/controlled 角色使用标准冲突处理；选出 nominated pair 后，controller 作为 QUIC client，target 作为 QUIC server。双方同时探测不等于双方同时创建两条 QUIC 会话。

首期 QUIC 只使用 direct 候选，包括 host、server-reflexive 和通过认证检查发现的 peer-reflexive 候选。TURN 中继继续由现有 WebRTC 栈执行，不把 TURN allocation 的地址直接传给未经适配的 Quinn。

## 授权和协议演进

新增独立版本的 QUIC WAN 消息，例如 `QuicOfferV4`、`QuicAnswerV4`、`QuicCandidateV4` 与 `RouteCommitV4`。v3 的 WebRTC RelayOnly 和 DirectFirst 保持现有语义；不会因支持 QUIC 就隐式放宽旧 grant。后端、realtime server 和两端服务都确认新版本能力后才启用 QUIC。

初始能力协商发生在后端最终授权之前；任一参与者不支持 v4 时，从开始就使用现有 v3 WebRTC 流程。v4 会话获批后，QUIC 到 WebRTC 的回退仍由 v4 工作流管理，使用同一份批准的 `allowed_transports` 与权限，新增对应的 WebRTC 描述、候选和路由提交消息。它复用现有 ICE、TURN 和 mux 适配器，但不能把 v4 grant 直接传给只接受 `SessionGrantV3`、v3 request commitment 和 generation zero 的 coordinator。已获批的 v4 会话不会在回退时偷偷降级成 v3。

后端批准的会话绑定 `allowed_transports`、路由策略、参与设备、权限、有效期及策略 revision。签名协商描述再绑定授权 commitment、QUIC 证书指纹、候选 manifest、ICE generation、角色、协商 nonce 和 deadline。realtime server 只转发给已授权的两个参与者，QUIC 证书和协商内容由双方验证。

首期沿用完整、有界的签名 candidate manifest，不同时引入未经承诺的 trickle 候选。候选消息只接受与该 generation 的签名描述一致的内容。后续采用 Trickle ICE 时，需要定义可签名的增量承诺及顺序规则。[Trickle ICE 规范](https://www.rfc-editor.org/rfc/rfc8838.html)。

peer-reflexive 地址来自有效 ICE username、MESSAGE-INTEGRITY 和 transaction 验证后的运行时检查，绑定到已授权 session 与 generation；它不是任意远端地址注入接口。首次 STUN 发现允许按目录 authority 请求，检查结果通过双向验证确认。

QUIC TLS 校验绑定到签名协商中的证书指纹。握手完成后，双方通过可靠控制流完成会话证明，绑定 session、grant commitment、generation、两端设备身份和 TLS channel binding。两端证明与最终路由提交完成前，不发送媒体、不执行输入、不开放文件传输。

WAN 身份不能沿用 LAN `accept_from(expected_peer_ip)` 的信令源 IP 假设。公网路径以经认证的 nominated pair 和实际 QUIC connection 为网络证据，以设备签名和会话证明为身份依据。首期禁止用 0-RTT 执行有副作用的输入命令。

## 会话流程和回退

```mermaid
flowchart TD
  A[IPC 请求 Auto] --> B{存在已认证的新鲜 LAN 记录}
  B -->|有| C[现有 LAN QUIC]
  B -->|无| E{双方及服务器支持 QUIC WAN 协议}
  E -->|支持| D[v4 后端授权和目标端同意]
  D --> F[同 socket STUN 和 ICE 双向检查]
  F --> G{候选对和 QUIC 会话证明通过}
  G -->|通过| H[提交 QUIC WAN 路由并启动媒体]
  G -->|可恢复超时或网络失败| O[v4 WebRTC 回退 复用现有适配器]
  E -->|不支持| I[现有 v3 授权和 WebRTC DirectFirst]
  O --> J
  I --> J{实际 ICE 候选对}
  J -->|direct| K[WebRTC 直连]
  J -->|relay| L[TURN 中继]
  M[IPC 请求 WanRelay] --> N[后端授权和目标端同意]
  N --> L
```

在等待目标端同意时不创建未授权的媒体路径。批准后可准备 QUIC 与 WebRTC 回退资源，但同一时刻只有一个路由提交获得媒体和输入权限。控制端提出最终选择，目标端核验并确认相同的 session、attempt 和 generation；迟到成功的候选不能激活第二条路径。v4 的 WebRTC 选路证明按批准的传输集合和当前 generation 验证，不直接复用现有仅允许 generation zero DirectFirst 的放行条件。

建议初始调参预算：QUIC 从授权完成起占用最多 3 秒，整个初始 WAN 建连最多 10 秒。它们是待实验调整的默认值，必须小于剩余授权有效期并包含 DNS、STUN、ICE、握手和清理耗时。探测节奏、重传、角色冲突处理使用 ICE 实现；不使用自定义密集广播或公网端口扫描。

网络超时、UDP 不通或没有可用 direct pair 可转入 WebRTC。完全相同的认证消息重复投递按幂等规则处理；旧 generation、过期事务和未通过签名或 STUN 前置认证的噪声丢弃并按上限计数，不能据此终止合法会话或改变路由。已认证上下文中的授权矛盾、冲突重复、证书指纹或身份绑定不匹配，以及 grant 撤销属于终止错误，不能通过回退绕过。WebRTC 仍核验自己的实际选路与 TURN authority。

对于端点相关 NAT 映射、CGNAT 和复杂防火墙，不承诺必定直连；以实际双向检查结果决定路径。UDP 受限时复用已配置的 TURN TCP/TLS 接入；TURN/TLS 的端口和证书按已验证目录配置。[TURN 规范](https://www.rfc-editor.org/rfc/rfc8656.html)。

## 断线和网络变化

QUIC 自身的 path validation 与应用授权分别检查。空闲保活使用传输层保活，ICE sidechannel 负责维护穿透需要的检查。保活和 consent deadline 在实现中明确分开，单向持续发包不能证明对端仍同意通信。[QUIC 路径迁移规范](https://www.rfc-editor.org/rfc/rfc9000.html#section-9)。

首期网络切换后先停止接收新的输入，递增 attempt/generation，再探测和重建路径。目标端在本地发现路由失败、授权撤销或输入租约失效时，立即释放该会话持有的键鼠状态；控制端尽力发送 ReleaseAll，但目标端的释放不能依赖该包跨越断开的网络。输入租约通过会话级双向心跳维护，失效后保持禁止输入。

若 QUIC 无法恢复，则与对端在 v4 工作流内协商回退 WebRTC，完成新路由证明和提交后恢复媒体。恢复输入必须等待目标端确认新的 input epoch 与序号屏障；旧路由、旧 epoch 和旧 generation 的输入一律丢弃。这个跨传输恢复需要新增协调逻辑和能够验证非零 generation 的适配入口，不能仅调用已有的 WebRTC relay migration 或 generation-zero DirectFirst coordinator。

进入 TURN 后首期保持该路径到会话结束，不自动执行 TURN 到 QUIC 的热切换。后续热切换另行验证重复帧、输入序号、关键帧恢复和路径切换屏障。

取消、到期、撤销和关闭都取消该 attempt 的探测任务、关闭 ICE/QUIC、释放未使用的 WebRTC 资源和后端 reservation。旧 generation 的回调与已关闭会话的事件不再写入 mux。

## 观测和真实验收

UI 和审计输出路由类型、阶段耗时、稳定失败原因及经过处理的统计，不输出凭据、完整 SDP、原始候选或授权内容。每次实验记录独立 invocation ID、会话和 generation、候选类型、实际 nominated pair、QUIC 连接证据、双向媒体及控制计数、回退原因和清理结果。含公网地址的详细诊断仅在显式启用的受控诊断文件中保存。

现有 `apps/mrd-service/tests/wan_session_negotiation.rs` 有真实 loopback WebRTC 连接和已认证 mux 数据测试，但它不能证明跨 NAT 成功率。QUIC 接入的验收必须增加：

| 测试层 | 必须证明的行为 |
| --- | --- |
| socket 和分流 | 从探测到 QUIC 源端口及候选 base 不变；并发 STUN/QUIC 不丢包、不串包；队列满、ECN、分段、IPv4/IPv6 与取消正确 |
| 协议和授权 | 错误签名、grant、指纹、事务、角色、重放、迟到候选、generation 不匹配被拒绝；认证前不能执行输入或发媒体 |
| 两服务集成 | 经 realtime server 交换授权消息，用实际 QUIC 传输 Video、ControlReliable、ControlRealtime 和 Bulk；回退后无第二条活动媒体路径 |
| 真实网络 | 两个独立家庭 NAT、双 NAT、CGNAT、端点相关映射、同路由器 hairpin、IPv6、UDP 全封、仅 TURN TCP/TLS、Wi-Fi 切换 |
| 资源和撤销 | 每个失败阶段都释放任务、socket、缓冲和 reservation；关闭后旧任务不能再次激活会话 |

结果分别报告 QUIC direct、WebRTC direct、TURN relay、产品失败和基础设施不可用。缺少第二台跨网络设备或 NAT 测试环境标为未验证或 `INFRA_FAIL`，不能以端口开放、进程存活或 loopback 通过代替公网打洞验收。

## 分阶段交付

1. 先对当前 WebRTC DirectFirst 完成跨 NAT 基线，区分候选发现、实际直连和 TURN 回退。
2. 以独立组件验证持久 socket、STUN/ICE 分流和 Quinn 外部 socket seam，不改默认产品选路。
3. 增加 QUIC WAN 签名协议、后端允许的传输集合、路由证明和 mux 分类；旧客户端继续使用 v3。
4. 接入服务选路、初始连接回退、关闭与恢复，在真实网络矩阵通过后启用桌面端 Auto 的 QUIC 优先策略。

实现前需要确认 QUIC 优先方案及桌面端范围。实现计划、代码变更和正式启用另行评审；本草案未改变当前产品行为。
