# Rdesk 本地自动化控制 API

本机脚本可通过回环 HTTP 或 Unix domain socket 创建远控会话、查询状态、读取画面和发送键鼠输入。受控设备通过 Rdesk 临时密码认证，按会话授予查看画面和输入的权限。可导入的接口定义见 [OpenAPI 3.1 契约](local-remote-api.openapi.json)。

从仓库根目录运行 `pnpm --dir apps/Rdesk test:remote:api` 可复验本机 HTTP 认证、socket 访问、会话生命周期、键鼠权限和断线释放。

## 启动

### 无人值守项目调试

在已安装 Rust、Node 和 pnpm 的工作副本执行以下命令。首次安装依赖后，只需重复第二条命令。它在测试进程内验证回环 API、前端单击授权、IPC 契约和服务端授权状态，以退出码报告结果。可在锁屏或没有 Rdesk 登录会话的机器上运行。相同入口由 GitHub Actions 的 `Rdesk project debug` 在相关变更推送到 main 或提交 PR 时触发，也可手动运行。

```sh
pnpm --dir apps/Rdesk install --frozen-lockfile
pnpm --dir apps/Rdesk debug:project
```

Air 已安装签名包后，使用 `--launch` 启动并等待客户端、后台通过检查。再次运行会复用相同的运行进程。使用 `--runtime` 可以只读检查。两种模式都校验两个实际 PID 的可执行文件路径和运行时代码签名哈希，同时支持通用二进制。发现旧进程会报告其 PID 和路径，保留正在进行的会话。

```sh
pnpm --dir apps/Rdesk debug:project --launch "$HOME/Applications/Rdesk.app"
pnpm --dir apps/Rdesk debug:project --runtime "$HOME/Applications/Rdesk.app"
```

实际控制已绑定设备可使用 Rdesk 的同账号连接，服务端核验两端账号和设备公钥后授予本次会话。访客 API 继续使用临时密码和受控端现场确认。Mac 上使用固定签名及固定安装路径，可以复用系统已经授予该身份的权限。更换签名后访问原设备密钥可能需要所有者在系统界面确认一次。详见[同账号连接](browser-remote-control.md#同账号连接)和[macOS 签名说明](../../../docs/macos-signing.md)。

### 启动本机 API

```bash
pnpm --dir apps/Rdesk remote:api
```

从仓库根目录启动。API 默认监听 `http://127.0.0.1:9540`，也可在启动前通过 `RDESK_LOCAL_API_PORT` 设置端口。启动输出给出实际访问地址和 socket 路径。默认 socket 位于 Node 的 `os.tmpdir()` 和当前用户 UID 对应的目录中。

```text
<os.tmpdir()>/rdesk-local-<uid>/control.sock
```

其中 `<uid>` 是 `process.getuid()` 的十进制值。可以使用 `RDESK_LOCAL_SOCKET_DIR` 指定仓库外、当前用户独占的绝对目录（`0700`）。目录中包含 `control.sock` 和保存本机 HTTP Bearer 令牌的 `http-token`，两者的权限都是 `0600`。服务每次启动都会生成新令牌，正常退出时删除令牌文件。

浏览器运行时由同一个命令管理。Vite 只绑定回环地址 `127.0.0.1:9531`，控制页面使用隔离的 Chrome 临时 profile。`apps/Rdesk` 已锁定 Playwright 版本，默认使用本机已安装的 Chrome；通常不需要额外的浏览器模块或可执行文件配置。

隔离 profile 在 API 进程退出时销毁。已有 Chrome cookies、扩展和登录状态不会被复用。

## 本机调用

下面的示例假设启动输出中的实际 socket 路径已经保存到 `RDESK_SOCKET`。优先直接复制启动输出中的路径。若需要由 Node 按同一规则计算（macOS 的 `os.tmpdir()` 通常不是 `/tmp`），可使用：

```bash
export RDESK_SOCKET="$(node --input-type=module -e '
  import { tmpdir } from "node:os";
  import { join } from "node:path";
  const uid = process.getuid?.();
  if (uid === undefined) throw new Error("Unix UID unavailable");
  const dir = process.env.RDESK_LOCAL_SOCKET_DIR || join(tmpdir(), `rdesk-local-${uid}`);
  console.log(join(dir, "control.sock"));
')"
curl --unix-socket "$RDESK_SOCKET" http://localhost/health
```

回环 HTTP 的每个请求都需要本机令牌，包括健康检查和 OpenAPI 文档。下面的 Bash / zsh 示例通过标准输入让 curl 读取请求头。命令参数和输出中只出现令牌文件的路径。

```bash
RDESK_API_URL="http://127.0.0.1:${RDESK_LOCAL_API_PORT:-9540}"
RDESK_TOKEN_FILE="$(dirname "$RDESK_SOCKET")/http-token"

rdesk_get() {
  { printf 'header = "Authorization: Bearer '; tr -d '\r\n' < "$RDESK_TOKEN_FILE"; printf '"\n'; } |
    curl --silent --show-error --fail --noproxy '*' --config - "$RDESK_API_URL/$1"
}
rdesk_get health
rdesk_get sessions
rdesk_get openapi.json
```

本机 CLI 可以省略 `Origin`，浏览器请求的 `Origin` 必须与 API 来源匹配。HTTP 令牌缺失或无效时返回 `401`，Host 或 Origin 校验失败时返回 `403`。Unix socket 调用使用文件系统权限，即可访问相同的会话和接口。创建远控会话仍需受控设备的临时密码。

### 以本机桌面为控制目标

在本机运行 Rdesk 和驻留服务，确认设备在线并启用临时访问。在 `POST /sessions` 请求中使用本机 Rdesk 显示的设备码和当前临时密码。默认配置下，受控桌面的 Rdesk 会请求现场确认，请核对查看、鼠标和键盘权限后允许本次会话。轮询该会话至 `streaming`，读取一次 `/frame` 即可确定屏幕尺寸，再按已获批的权限调用 `/input`。macOS 还需要允许驻留服务录屏和操作辅助功能。实机验证步骤见 [macOS 浏览器控制验收说明](../../../tests/browser-control-macos/README.md)。

## HTTP 约定

受控端收到需要现场同意的请求时，会主动显示对方身份和申请范围。macOS 驻留服务会在已解锁的本机桌面唤起 Rdesk。Windows 安装版的驻留服务会让当前交互桌面的 Rdesk Agent 显示屏幕和键鼠请求，即使 Rdesk 主窗口已退出也可确认。

点一次「同意本次连接」（Windows 为 “Allow”）即可批准这次远控。请求中的屏幕、鼠标和键盘权限已预选，可以逐项取消。文件和剪贴板等额外权限需要单独勾选。API 调用方通过会话状态和 `grantedScopes` 读取结果。

### `GET /openapi.json`

返回当前运行版本的 OpenAPI 3.1 JSON，可用于生成客户端或导入支持 OpenAPI 的 API 工具。契约里的服务器地址 `/` 指向提供该文档的同一个本机端口。

### `GET /health`

返回本地 API 的运行状态。成功响应为 `200`，示例：

```json
{
  "ready": true,
  "sessions": 0
}
```

`ready` 表示本地 API 已开始接收请求，`sessions` 是当前进程内仍登记的会话数。

### `GET /sessions`

返回 `{ "sessions": [...] }`。每项包含会话 `id`、目标 `deviceId`、阶段、授权范围、路由及画面状态。进程内没有会话时返回空数组。调用方可按 `id` 恢复轮询、释放输入或关闭会话。

### `POST /sessions`

创建一个免登录临时密码会话。请求体示例如下。

```json
{
  "deviceId": "1234567890",
  "temporaryPassword": "<从受控设备获取的 8 位密码>",
  "routePreference": "auto"
}
```

`deviceId` 是远端设备码，`temporaryPassword` 是设备上当前显示的临时密码。`routePreference` 可选，取值为 `auto` 或 `wan_relay`，默认值为 `auto`。密码只在创建请求体内存在，服务端不得回显、落盘或写入日志。

成功返回 `201`。初始阶段通常是 `waiting_consent`：

```json
{
  "id": "d53ee979-b8fc-4f30-b489-09d169ecfc12",
  "deviceId": "1234567890",
  "phase": "waiting_consent",
  "grantedScopes": [],
  "frameWidth": null,
  "frameHeight": null,
  "frameCount": 0,
  "route": null,
  "error": null
}
```

状态对象直接包含 `frameWidth`、`frameHeight` 和 `frameCount`。读取 `grantedScopes` 可获得本次会话实际批准的权限列表。

`phase` 的稳定值为 `waiting_consent`、`negotiating`、`streaming`、`denied`、`failed` 和 `closed`。`streaming` 表示已经取得可解码画面，输入权限以 `grantedScopes` 为准。`route` 为 `direct`、`relay` 或 `null`。`error` 为可展示的错误文本或 `null`。

### `GET /sessions/:id`

返回会话当前状态，响应字段与 `POST /sessions` 相同。自动化程序应轮询到 `phase=streaming`，或在 `denied`、`failed`、`closed` 时停止并记录错误。

### `GET /sessions/:id/frame`

返回最近一次真实解码的远端帧，`Content-Type: image/png`，并带 `Cache-Control: no-store`。没有首帧时返回 `409`，会话不存在时返回 `404`。读取画面需要 `screen.view` 权限。

### `POST /sessions/:id/input`

发送一个已授权的鼠标或键盘事件。坐标使用当前远端视频帧的像素坐标，原点在左上角。服务端按会话的实际帧尺寸校验坐标。

移动鼠标：

```json
{ "kind": "move", "x": 640, "y": 360 }
```

点击鼠标。`button` 支持 `left`、`middle`、`right`、`x1` 和 `x2`，默认 `left`。一次 `click` 包含按下和释放。

```json
{ "kind": "click", "x": 640, "y": 360, "button": "left" }
```

拖拽时按顺序发送三个独立的请求，收到前一步的成功响应再发送下一步。以下三行分别是起点按下、移动和终点松开的请求体。

```jsonl
{ "kind": "button", "x": 240, "y": 150, "button": "left", "pressed": true }
{ "kind": "move", "x": 400, "y": 220 }
{ "kind": "button", "x": 400, "y": 220, "button": "left", "pressed": false }
```

滚轮。`delta` 为有符号整数，`axis` 可取 `vertical` 或 `horizontal`，省略时使用 `vertical`：

```json
{ "kind": "scroll", "x": 640, "y": 360, "delta": -480, "axis": "vertical" }
```

键盘。`code` 是 Windows virtual-key 数字。省略 `pressed` 时执行一次按下和释放，提供 `pressed` 时只发送对应的键状态转换：

```json
{ "kind": "key", "code": 13 }
{ "kind": "key", "code": 65, "pressed": true }
{ "kind": "key", "code": 65, "pressed": false }
```

成功响应为以下小响应体：

```json
{ "acknowledged": true }
```

指针事件需要 `input.pointer`，键盘事件需要 `input.keyboard`。会话必须已进入 `streaming`，坐标须在当前帧内。输入失败时应读取会话状态，并在清理流程中释放输入。

### `POST /sessions/:id/release`

释放服务跟踪的全部按下键和鼠标按钮。该调用应在每次自动化结束、浏览器失焦、页面隐藏和异常退出清理阶段执行。

如果会话发送过输入，随后因断线或应答丢失导致释放无法确认，API 返回 `502`。成功响应为：

```json
{ "released": true }
```

### `DELETE /sessions/:id`

关闭会话、撤销浏览器凭据并释放输入。调用是幂等的：已关闭会话，以及格式合法但当前不存在的会话 ID，都会返回 `200` 和 `{ "closed": true }`；格式不合法的路径仍返回 `404`。自动化程序应在最后一次取帧或输入后始终调用 `release`，再调用 `DELETE`。

## 不把密码放进命令行

控制脚本只通过环境变量传递密码文件路径。密码文件应由受控设备上的正式 UI 或受保护的测试步骤写入，并保持 `0600`。下面的命令不会把密码写进 shell 历史或参数：

```bash
export RDESK_TARGET_DEVICE_ID=1234567890
export RDESK_TARGET_PASSWORD_FILE=/private/path/target.password
# Prefer the exact path printed by remote:api; otherwise compute it as above.
export RDESK_SOCKET="$(node --input-type=module -e '
  import { tmpdir } from "node:os";
  import { join } from "node:path";
  const uid = process.getuid?.();
  if (uid === undefined) throw new Error("Unix UID unavailable");
  const dir = process.env.RDESK_LOCAL_SOCKET_DIR || join(tmpdir(), `rdesk-local-${uid}`);
  console.log(join(dir, "control.sock"));
')"

jq --rawfile temporaryPassword "$RDESK_TARGET_PASSWORD_FILE" \
   --arg deviceId "$RDESK_TARGET_DEVICE_ID" \
   -n '{deviceId:$deviceId, temporaryPassword:($temporaryPassword | rtrimstr("\n")), routePreference:"auto"}' \
| curl --unix-socket "$RDESK_SOCKET" \
    -H 'Content-Type: application/json' \
    --data-binary @- \
    http://localhost/sessions
```

Node 调用方应只接收路径，并在读取前确认文件权限：

```js
import { statSync, readFileSync } from 'node:fs';
import http from 'node:http';

const socketPath = process.env.RDESK_SOCKET;
const passwordPath = process.env.RDESK_TARGET_PASSWORD_FILE;
const deviceId = process.env.RDESK_TARGET_DEVICE_ID;
if (!socketPath || !passwordPath || !deviceId) throw new Error('missing local API paths');
if ((statSync(passwordPath).mode & 0o077) !== 0) throw new Error('password file must be private');
const temporaryPassword = readFileSync(passwordPath, 'utf8').trim();

const body = JSON.stringify({ deviceId, temporaryPassword, routePreference: 'auto' });
const request = http.request({
  socketPath,
  path: '/sessions',
  method: 'POST',
  headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) },
}, response => {
  response.setEncoding('utf8');
  let text = '';
  response.on('data', chunk => { text += chunk; });
  response.on('end', () => process.stdout.write(text));
});
request.on('error', error => { throw error; });
request.end(body);
```

调用方不得把 `temporaryPassword` 放入 URL、进程标题、日志、截图、报告或持久化浏览器存储。会话响应中的 `id` 可以保存，密码不可以保存。
