# macOS 最小远控构建

从仓库根目录构建并签名当前主线的桌面应用。MacBook Air 已有注册身份时，沿用该设备现有的签名配置、钥匙串、设备注册和权限。在干净检出上可以先执行 `git pull --ff-only`。已有本地改动时先核对差异。

```sh
pnpm --dir apps/Rdesk install --frozen-lockfile
bash scripts/packaging/build_macos_client.sh --remote-control
```

可启动应用位于 `target/mrd-remote-control-ui/release/bundle/macos/Rdesk.app`，带 SHA-256 校验的归档位于 `target/macos-client-artifacts/remote-control/`。这个配置编译桌面壳和驻留服务，打包屏幕采集、键鼠输入、硬件编解码、OpenH264 回退和传输后端。音频动态库和 Workbench 在完整包中提供。`CARGO_TARGET_DIR` 可以指定构建父目录。内核与桌面壳分别在 `mrd-remote-control/` 和 `mrd-remote-control-ui/` 中构建。

macOS 通过已签名外层 `Rdesk.app` 将同意请求绑定到当前服务及界面。更新时正常退出该设备当前的 Rdesk 和驻留服务，再打开整个新 `Rdesk.app`。在 MacBook Air 的「隐私与安全性」中核对本地网络、屏幕录制和辅助功能权限，并确认该台设备显示原有设备码。

在同一个局域网的控制端打开 Rdesk，选择 MacBook Air，按界面进行设备配对。发起受控会话，请求屏幕和键鼠。在 Air 上确认请求方和权限后同意本次连接。在控制端确认实时画面，使用测试窗口验证移动指针和输入一段可删除的文本。两端记录 Git 提交、可见画面、输入结果和连接显示的路由。

## 不启动已安装产品的验收

以下命令构建单独的最小驻留服务并对签名后端运行本机回环测试。测试使用独立内存身份、临时会话与回环地址，校验现场同意前输入被拒绝、批准后收到解码画面以及签名按键到达测试接收器。默认画面来自合成图案。

```sh
node scripts/packaging/prepare-kernel.mjs --remote-control --release
python3 tests/kernel-sdk/run_remote_control_smoke.py
```

传 `--capture-source macos:display:0x1` 可显式使用本机显示源。`--native-input` 额外验证真实 Quartz 输入接口，测试拦截并丢弃本进程生成的事件。两项分别需要屏幕录制和辅助功能权限。单独的 `MrdService.app` 可用于上述验收和 SDK 开发。交互远控使用签名外层 `Rdesk.app` 完成同意。
