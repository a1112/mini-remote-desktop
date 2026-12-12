# Rdesk 本机状态 API v1

`mrd-service` 持有服务、能力和会话状态。Rdesk 桌面经本机 IPC 读这三项，独立程序可经同一服务的回环 HTTP 读取。两种传输使用 [`StatusReadV1`](../crates/mrd-ipc/src/status.rs) 定义的同三条请求 `ServiceHealth`、`CapabilitySnapshot` 和 `ListSessions`。桌面和现有 Web bridge 保留原有请求名和响应形状。

## 启用与授权

状态 API 默认关闭。启动受信任的本机服务实例前，为该实例设置 `MRD_STATUS_READ_TOKEN`。令牌由 32 个随机字节编码为无填充的 base64url，长度为 43 个字符。该令牌只授予本实例的状态读取，应通过受保护的配置或凭据文件交付给读者。服务重启后可换发令牌，旧令牌随即失效。

`MRD_WEB_BRIDGE_BIND` 默认为 `127.0.0.1:9533`。启用状态 API 时只允许绑定回环 IP。HTTP 请求以字面回环 IP 作为 Host（如 `127.0.0.1` 或 `[::1]`），携带 `Authorization: Bearer <令牌>`，直接从本机发起。`Origin` 请求头会被拒绝。状态 API 自身不提供 WebSocket、CORS 访问或通用 IPC 转发。

仅设置状态令牌会启用只读监听器。如同时通过 `MRD_WEB_BRIDGE_ENABLED=true` 启用原 Web bridge，必须额外配置 `MRD_WEB_BRIDGE_TOKEN`。旧客户端继续使用 `X-MRD-Bridge-Token`。两个令牌必须不同，且各自只在自己的路由上生效。状态读取授权与远程画面或输入授权独立，远控仍走既有目标侧同意、身份和会话权限检查。

Linux 的 systemd 驻留服务可独立启用只读状态路由，原 Web bridge 不在这个入口启动。

## 请求与响应

| GET 请求 | `data` |
| --- | --- |
| `/v1/status/service` | `ServiceStatus` 中的 `running`、`healthy` 和 `pid` |
| `/v1/status/capabilities` | 本机 `CapabilitySnapshot`，其中 `schema_version` 是能力对象自身的版本。[`CapabilitySnapshot`](../crates/mrd-ipc/src/lib.rs) |
| `/v1/status/sessions` | [`SessionStatusV1`](../crates/mrd-ipc/src/status.rs) 数组，覆盖当前服务维护的 LAN 和 WAN 会话 |

每次成功读取返回 `200` 和 JSON `{"api_version":1,"data":...}`。每条请求是一次独立读取，客户端可重读以刷新。健康对象示例为 `{"api_version":1,"data":{"running":true,"healthy":true,"pid":1234}}`。无会话时 `data` 是空数组。会话只返回 ID、角色、生命周期、传输实现和发送/接收状态。传输实现不代表已走直连或中继。

| HTTP 状态 | 含义 |
| --- | --- |
| `401` | 令牌缺失或无效，返回 `E_STATUS_UNAUTHORIZED` |
| `403` | Host 或 Origin 不符合本机约定，返回 `E_STATUS_ORIGIN` |
| `404` | 版本、路由未启用或查询项不存在。已认证的 v1 未知查询项返回 `E_STATUS_NOT_FOUND` |
| `405` | 对只读地址使用了写方法 |
| `503`、`504` | 服务不能提供该项状态或读取超过四秒，分别返回 `E_STATUS_UNAVAILABLE` 或 `E_STATUS_TIMEOUT` |

状态 API 生成的错误为 `{"api_version":1,"error":{"code":"…","message":"…"}}`。有版本的响应带 `Cache-Control: no-store`。会话标识只用于诊断关联，读取方可见的字段以会话摘要契约为准。

## 最小独立消费者

在服务运行后，从仓库根目录执行。脚本使用 Python 3 标准库，支持 `--section service|capabilities|sessions`，也可一次打印三项。令牌从进程环境 `MRD_STATUS_READ_TOKEN` 或由调用者独占的私有文件读取。

```sh
python3 scripts/rdesk_status.py --url http://127.0.0.1:9533 \
  --token-file /path/to/private/status-token
```

用 Rdesk 托盘的「退出 Rdesk」关闭桌面，再运行相同命令。重新打开桌面后，可将「设置 → 网络 → mrd-service」的健康状态和 PID 与独立读数对照。正常托盘退出与「退出并停止后台服务」是两个不同操作，后者会使服务端点停止响应。

在 macOS 实机上，用独立测试用户解压已签名的 Rdesk 包，将 `rdesk_app` 指向该 `Rdesk.app`。在该用户的 Terminal 用实际桌面入口启动，环境变量会传给内嵌的常驻服务。该启动使用单独的回环端口与私有临时令牌。

```sh
umask 077
rdesk_status_dir=$(mktemp -d "${TMPDIR%/}/rdesk-status.XXXXXXXX")
python3 -c 'import secrets; print(secrets.token_urlsafe(32))' > "$rdesk_status_dir/token"
env -u MRD_WEB_BRIDGE_ENABLED -u MRD_WEB_BRIDGE_TOKEN \
  MRD_STATUS_READ_TOKEN="$(cat "$rdesk_status_dir/token")" \
  MRD_WEB_BRIDGE_BIND=127.0.0.1:29653 \
  MRD_RDESK_SINGLE_INSTANCE_ADDR=127.0.0.1:29654 \
  "$rdesk_app/Contents/MacOS/app" > "$rdesk_status_dir/ui.log" 2>&1 &
python3 scripts/rdesk_status.py --url http://127.0.0.1:29653 --token-file "$rdesk_status_dir/token"
```

界面显示服务就绪后采集首份快照，用「退出 Rdesk」关闭界面后重读，再用同一条 `env` 命令重开复测。核对三个阶段的后台 PID、健康、能力和会话快照。每个阶段用不带 Authorization 的客户端分别检查三个 v1 路由，预期都是 401。

Unix 隔离回归使用内存服务和合成会话。它实际打开本机 IPC 和回环监听器，从独立 Python 进程读取，在断开并重连 native IPC 后核对同一服务 PID 和会话。测试不需要安装驻留服务或打开实体设备会话。

```sh
cargo test --offline --locked -j1 -p mrd-service --test status_api
cargo test --offline --locked -j1 -p mrd-service --test status_api \
  unix::independent_consumer_reads_the_same_state_after_native_reconnect -- --ignored --exact
```

窗口验收可在隔离环境运行同一测试文件的 `unix::serve_status_ui_fixture`。设置 `MRD_STATUS_UI_FIXTURE=1`、状态令牌和 `MRD_WEB_BRIDGE_BIND=127.0.0.1:0` 后，用 `--ignored --exact --nocapture` 运行该用例。启动日志给出实际 HTTP 地址，`STATUS_FIXTURE` 给出测试进程 PID 和两个本机 IPC 地址。临时桌面通过 `MRD_SERVICE_IPC_ENDPOINT` 和 `MRD_SERVICE_MANAGEMENT_IPC_ENDPOINT` 指向这两个地址，并用 `MRD_SERVICE_BOOTSTRAP_DISABLED=true` 保证只使用该服务。需要切换合成会话时，给该测试进程发送 `SIGUSR1`，再到「设置 → 网络 → 已有连接」核对状态。测试进程在五分钟后自动退出。

R-SDK 的 `rdesk` 条目目前消费 WebRTC 路径判定功能。需要查询本机状态的客户端可以直接消费上述 v1 路由或本仓类型契约。部署时由该服务实例的运行方配置并分发只读令牌。
