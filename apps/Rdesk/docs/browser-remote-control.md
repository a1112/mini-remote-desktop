# 独立网页远程控制

网页可直接通过浏览器发起远程控制。受控设备运行驻留服务并取得设备码。可用设备码和临时密码发起访客连接，或登录后连接账号下的设备。会话获授 `screen.view` 后显示远端 H.264 画面，键鼠分别要求 `input.pointer`、`input.keyboard`。

## 服务部署与配置

部署配套的 `Rdesk-Server`、`realtime-server`、受控端 `mrd-service` 和 Rdesk 前端构建；仅更新网页静态文件不能提供新的浏览器主体及授权入口。保持既有物理设备凭据与用户数据。

后端启动的可重复迁移增加 `devices.principal_kind` 及 `browser_controllers`，并校验现有约束。生产 PostgreSQL 数据库应按已有数据库升级流程执行及验证；本轮自动回归包含 SQLite 实际 DDL 与 PostgreSQL catalog 契约，未替代生产数据库升级验收。

浏览器入口需要以下现有配置生效：

- `RDESK_SIGNALING_WS_URL`：浏览器可访问的可信 `wss://…/ws` 地址。localhost 开发允许 HTTP 页面访问本地 WS。
- `RDESK_PUBLIC_SIGNAL_SERVER_DEVICE_ID` 和 `RDESK_PUBLIC_SIGNAL_SERVER_KEY_ID`：与 sidecar 实际签名身份一致；key ID 为 raw Ed25519 公钥的 SHA-256 小写十六进制。
- `RDESK_RELAY_DIRECTORY_SIGNING_KEY_ID`：网页使用目录签名公钥的 SHA-256 pin。后端从已配置的目录签名器导出公钥，不向浏览器发送私钥。
- `RDESK_RELAY_DIRECTORY_SIGNING_PRIVATE_KEY`：继续通过既有受保护配置提供，不放入前端环境或静态文件。
- `RDESK_REALTIME_PRESENCE_URL` 和既有私有 presence 鉴权 secret：后端通过同一信任边界调用 sidecar 的 `/internal/identities`，取得当前在线物理目标的已验证公钥。
- `RDESK_CORS_ORIGINS`：精确配置网页 Origin。跨域部署需 API/信令可信证书；前端使用 `VITE_RDESK_SERVER_URL` 指向该 API。
- `RDESK_GUEST_BROWSER_ENABLED=true`：在配套后端、信令与原生目标端完成升级后启用临时密码访客入口。默认关闭，不会通过旧账号或设备凭据替代访客权限。

缺少 pin、目标离线或身份无法验证时，API 返回明确错误，不使用首次连接信任、不导出机器 Device token、不从本机预览冒充远端画面。

网页部署在子路径时，构建需传入相同的 Vite base，例如 `VITE_RDESK_SERVER_URL=https://175.178.16.90/rdesk/api/v1 pnpm build --base /apps/rdesk/`。路由使用构建的 `BASE_URL`，静态服务器需将该前缀下的页面请求回退至同一 `index.html`，并直接提供资源文件；原生客户端和根路径开发保持默认 `/`。

## 浏览器链路

Debug 和 Release 的驻留服务默认等待受控端在 Rdesk 确认访客及其他有人值守请求。用户可检查本次请求的权限，再点一次允许或拒绝。已经核验的同账号连接按下文的同账号策略处理。

Windows 已安装版的驻留服务会把含画面、鼠标或键盘权限的来访交给当前活动控制台的 Session Agent。退出 Rdesk 主窗口后，Agent 仍会展示授权窗。锁屏或使用安全桌面期间收到的请求，会等待原登录用户返回普通桌面；请求到期后自动失效。服务按每个待确认请求记录一次展示，前端同时接收来访也只需确认一次。用户在原生窗口检查请求，可取消部分权限后点击 Allow，也可点击 Deny。服务会核对该 Agent、登录会话、授权请求版本和实际勾选范围。仅请求其他权限时使用 Rdesk 的手动权限选择。

临时密码入口使用 `POST /api/v1/guest-browser-sessions`，仅提交设备码、临时密码、临时公钥和本次规范请求。目标可未绑定账号。后续 GET、close、relay-access 使用该会话独立的短 HTTP 凭据，信令使用不同用途的 guest 凭据；密码及这些凭据不写入 URL 或浏览器持久存储。具体发布签名、验证算法及访客授权边界见 `apps/Rdesk-Server/docs/guest-browser-temporary-access.md`。

本机临时密码由驻留服务生成，默认十分钟，提供显示、隐藏、复制、刷新和关闭。刷新使旧密码和待批准请求失效；已批准会话保留原有效期。关闭临时访问会立即阻止本机输入与媒体，并撤销访客会话。明文仅通过受保护的本机客户端命令读取，不通过网页桥接或普通状态输出。默认配置下，访客提供正确密码后仍需在目标端确认本次请求。驻留服务按本次签名 grant 检查每项输入权限。

`POST /api/v1/browser-sessions` 使用当前用户 JWT、临时公钥、目标及请求权限创建有人值守会话。浏览器身份最多持续十分钟，只能作为 Controller 操作本次 session/target；物理设备接口不接受这种身份。

### 同账号连接

按照 [Rdesk-Server 的 R-Auth 配置](../../Rdesk-Server/README.md#r-auth--keycloak-sign-in) 启用同一个 Keycloak realm。已有设备的 Rdesk 用户可在「设置 → 账户」关联 R-AUTH，沿用当前设备归属。新用户可直接选择「使用 R-AUTH 登录」，桌面客户端通过系统浏览器完成登录，再绑定已登记的本机。身份源启用通行密钥后，登录时可使用系统支持的本机验证方式。

账号页面发起远控时输入设备码即可。对同一 R-AUTH 账号下的远程连接，服务端核验两端实时账号归属，以及签名请求内的控制端和受控端公钥。符合条件的连接自动批准本次请求和目标支持的权限。目标端仍按系统许可访问桌面，Windows 保护型控制台采集需要一并升级 `mrd-service` 与 `mrd-session-agent`。访客或未通过同账号验证的请求按目标设备策略授权。纯局域网 QUIC 使用现有局域网配对和授权流程。

网页经真实 challenge 和签名 registration 接入 v3 信令，验证远端签名 grant、服务器当前授权、完整签名 ICE manifest 和中继目录，再建立 H.264 recvonly WebRTC。实际首帧、已验证选路和必要控制通道均就绪后才能发送输入。网络采用 DirectFirst，无法直连时使用获批 TURN；强制中继仍要求真实 relay 路径。

键鼠使用既有 signed control envelope 和 MRDF/MRMX；键事件等待真实签名 ACK。指针事务先确认定位，再确认按钮/滚轮，再恢复后续普通移动。发送与接收队列有界；失焦、页面隐藏或关闭时释放输入。目标端独立复查会话授权，注销、撤销、过期或网络验证失败会终止媒体和控制。

页面地址为 `/browser-session/:id`。临时私钥只保留在页面内存且不可导出；刷新后没有该身份时，需要返回设备列表重新连接。网页不自动注册当前电脑，不调用本地服务管理、LAN 发现或设备解绑。

## 首期限制与验证范围

首期提供单画面、鼠标、键盘和全屏。音频、文件传输、远程应用、无人值守、网页被控端及不中断的路径迁移尚未接入。受控端未批准或不支持的输入权限不会启用。

验证分为独立层级：签名/目录/控制字节互操作，用户及设备授权 API，真实 Rust WebSocket 生命周期，标准 RTC 与受控服务 H.264 编解码，网页真实 Edge 布局及能力。生成帧的 RTC 测试及 mock RTC 页面测试不等同于 Chrome 到 Mac 实机远控；跨 NAT、真实 TURN 网络和操作系统权限仍需部署后逐项验收。

macOS 同机实测入口为 `pnpm test:browser:macos`，配套说明位于 [`tests/browser-control-macos/README.md`](../../../tests/browser-control-macos/README.md)。测试沿用正式临时密码、签名信令、服务授权策略和 WebRTC 链路。默认测试需在受控端的 Rdesk 中确认本次来访。独立 AppKit 窗口接收输入，并按实际运行服务的 PID 核对事件来源。测试报告分别保存真实解码首帧、已验证路由、输入 ACK、原生窗口事件和释放结果。实机验收还需要 macOS 屏幕录制、辅助功能及观察程序的输入监控权限。

网页实现入口：`src/app/services/browserRemoteSessionService.ts`、`browserRemotePeer.ts`、`browserRemoteControl.ts` 和 `components/BrowserRemoteSessionPage.tsx`。设计及实施记录位于仓库 `docs/plans/2026-10-09-browser-remote-control-*.md`。
