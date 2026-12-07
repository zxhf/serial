# SSCOM-RS 串口助手 v0.3.0

使用 Rust + egui 编写的仿 SSCOM 串口调试工具，内置 SSH 终端与 SFTP 文件传输。

## 下载

进入 `/workspace` 目录，右键下载 `sscom-linux-x86_64.zip`（或直接下载 `sscom-rs-linux-x86_64`）。

- `sscom-rs-linux-x86_64`：可直接运行的 Linux 可执行文件
- `sscom-linux-x86_64.zip`：可执行文件 + 使用说明
- `dist/sscom-rs-source.zip`：完整源码

## 运行

```bash
chmod +x sscom-rs-linux-x86_64
./sscom-rs-linux-x86_64
```

需要图形桌面（X11 / Wayland）。Debian/Ubuntu 缺库时：

```bash
sudo apt install libxkbcommon-x11-0 libgl1 libgl1-mesa-dri fonts-wqy-microhei
```

## 功能概览

- 串口收发：串口枚举、参数配置、文本/HEX、时间戳、快捷发送、日志保存
- SSH 终端：密码登录、命令历史、Ctrl+C/D/L、ANSI 过滤、UTF-8/GBK 自动解码
- 文件传输：SFTP 目录浏览、上传、下载、进度显示、覆盖保护

详细说明见 `dist/使用说明.md` 或压缩包内文档。

## 验证

- clippy `-D warnings` 通过
- 7 项单元测试通过
- 本地 sshd 端到端验证：登录、shell、SFTP 上传/下载回读一致（100000 字节）
- Xvfb 下界面渲染验证

## 配置

- 配置文件：`~/.config/sscom-rs/settings.json`
- 主机密钥：`~/.config/sscom-rs/known_hosts`
- 密码仅保存在内存中

## 限制

- 串口与 SSH 不能同时连接
- 上传/下载通过文本路径输入，无系统文件选择框
- 仅提供 Linux x86_64 版本
- SSH 仅密码认证
