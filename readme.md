# SSCOM-RS 串口助手 v0.3.1

使用 Rust + egui 编写的仿 SSCOM 串口调试工具，内置 SSH 终端和 SFTP 文件传输。

## 功能

- 串口：串口枚举、手动输入设备名；波特率、数据位、停止位、校验位、流控可调；文本 / HEX 收发；时间戳；快捷发送；收发计数；日志保存。
- SSH 终端：密码认证（含 keyboard-interactive 回退）；known_hosts 首次信任、密钥变更拒绝；独立页签；命令历史（↑/↓）；Ctrl+C / Ctrl+D / Ctrl+L；ANSI 过滤；UTF-8 / GBK 自动解码；日志保存。
- 文件传输：SFTP 目录浏览、进入上级、刷新；上传本机文件、下载选中文件；进度显示；默认不覆盖同名文件，可勾选“允许覆盖”。

## 运行

```bash
chmod +x sscom-rs-linux-x86_64
./sscom-rs-linux-x86_64
```

需要图形桌面（X11 / Wayland）。Debian/Ubuntu 缺库时：

```bash
sudo apt install libxkbcommon-x11-0 libgl1 libgl1-mesa-dri fonts-wqy-microhei
```

配置保存在 `~/.config/sscom-rs/settings.json`，主机密钥记录在 `~/.config/sscom-rs/known_hosts`。密码只保存在内存中，不写入配置文件。

## SSH 使用

1. 打开“SSH 终端”页签。
2. 填写主机、端口、用户名、密码，点击“连接”。
3. 连接成功后底部输入行输入命令，回车发送；↑/↓ 调历史。
4. 设备较老、握手失败时，保持“兼容旧设备”勾选（默认开启）。

## 文件传输使用

1. 先连接 SSH，再切换到“文件传输”页签。
2. 双击目录进入，或用“上级”“刷新”导航。
3. 上传：在“上传文件”填写本机文件完整路径，点击“上传到当前目录”。
4. 下载：单击选中文件，确认“保存到”目录（默认 `downloads`），点击“下载选中”。

## 已知限制

- 串口和 SSH 不能同时使用：串口连接时不能切换 SSH 页，SSH 连接时不能切换串口页。
- 上传 / 下载通过文本路径输入，没有系统文件选择对话框。
- 当前只提供 Linux x86_64 版本。
- SSH 仅支持密码认证，不支持私钥文件登录。

## 验证情况

- `cargo clippy --all-targets -- -D warnings` 通过。
- 8 项单元测试通过。
- 使用本地 OpenSSH 服务端完成端到端验证：密码登录、远程 shell 执行、SFTP 列目录、上传 100000 字节、下载回读一致。
- 界面在 Xvfb 下完成三个页签的渲染验证（截图见 `screenshot.png`、`screenshot-ssh.png`、`screenshot-files.png`）。

## 校验

见 `SHA256SUMS.txt`。
