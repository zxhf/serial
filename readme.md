# SSCOM-RS 串口助手

一个使用 Rust 编写的 SSCOM 风格桌面助手，支持串口通信、SSH 登录 Linux，以及串口控制台自动登录。界面基于 `egui`，串口使用 `serialport`，SSH 使用纯 Rust 的 `russh`，支持 Windows、Linux 和 macOS。

## 直接运行

- Windows x64：运行 `sscom-rs-windows-x64.exe`（Windows 交叉编译成功，尚未在 Windows 实机验证）。
- Linux x86_64：运行 `sscom-rs-linux-x86_64`。若提示权限不足，先执行 `chmod +x sscom-rs-linux-x86_64`。

Linux 打开串口失败时，可将当前用户加入 `dialout` 组，然后重新登录：

```bash
sudo usermod -aG dialout "$USER"
```

Linux 桌面版还需要常见的 OpenGL、X11/Wayland 运行库。Ubuntu/Debian 可安装：

```bash
sudo apt install libgl1 libxkbcommon-x11-0 libudev1
```

## 从源码构建

需要 Rust 1.89 或更高版本（当前使用 Rust 1.92 验证）。在项目目录执行：

```bash
cargo run --release
```

只编译可执行文件：

```bash
cargo build --release
```

Linux 编译依赖（Ubuntu/Debian）：

```bash
sudo apt install build-essential pkg-config libudev-dev libxkbcommon-dev \
  libgl1-mesa-dev libxcb1-dev libxcb-render0-dev libxcb-shape0-dev \
  libxcb-xfixes0-dev
```

Windows 安装 Rust 后，可直接执行 `cargo build --release`；生成的程序位于 `target/release/sscom-rs.exe`。macOS 同样使用 Cargo 构建。

## 已实现功能

### Linux 登录

- **SSH 网络登录**：填写主机、端口、用户名和密码，打开交互 shell 并执行 Linux 命令。
- 支持密码认证和常见 PAM 密码键盘交互；验证码、密钥和两步验证暂不支持。
- 主机密钥使用 `~/.ssh/known_hosts` 校验；可主动信任未知主机，已有密钥变更始终拒绝。
- **串口控制台自动登录**：打开串口后识别 `login:`、`Password:` 等提示，自动输入一次账号密码；支持常见中文提示和超时设置。
- SSH 输出支持 ANSI 颜色/标题序列过滤；HEX 显示仍保留原始字节。
- 密码仅保存在本次运行内存中，不写入配置文件，也不作为普通 TX 数据显示或保存。

### 串口与通用功能

- 自动枚举串口，也可手动输入 `COM3`、`/dev/ttyUSB0` 等设备路径。
- 常用波特率预设及自定义波特率。
- 5/6/7/8 数据位、1/2 停止位、无/奇/偶校验。
- 无流控、RTS/CTS 硬件流控、XON/XOFF 软件流控。
- DTR/RTS 电平控制。
- 文本与 HEX 接收显示，接收区时间戳、自动滚动。
- UTF-8/GBK 接收解码和发送编码。
- 文本发送、HEX 发送、LF/CRLF 结尾。
- `Ctrl+Enter` 快捷发送，10 ms～1 小时定时循环发送。
- RX/TX 字节计数与一键清零。
- 显示已发送数据、清空接收区、保存文本日志。
- 可新增、删除、编辑快捷指令；每条指令可独立设置 HEX 和文本结尾。
- 串口异常断开提示；收发线程独立于界面，避免阻塞窗口。
- 参数和快捷指令自动保存。

## 使用说明

1. **普通串口**：连接设备，选择端口和波特率，点击“打开串口”。
2. **串口登录 Linux**：勾选“串口控制台自动登录 Linux”，填写账号密码，再打开串口。若系统已停在 shell 提示符，不会重复发送登录信息；超时后可手动登录。
3. **SSH 登录 Linux**：将连接方式切换为“SSH 网络登录”，填写主机、端口、用户名和密码，点击“连接并登录”。首次连接陌生主机时勾选“信任新主机”。登录成功后，在发送框输入命令并发送；SSH 默认使用 CR 回车。
4. 在下方输入发送内容。HEX 模式可输入 `AA 55 01 FF`、`AA,55` 或 `0xAA 0x55`。
5. 文本模式的“文本结尾”会作用于主发送框，以及勾选了“追加文本结尾”的快捷指令。
6. “保存日志”保存当前接收显示内容；HEX 显示模式下保存的也是 HEX 文本。
7. 配置文件位置：
   - Windows：`%APPDATA%\sscom-rs\settings.json`
   - Linux：`~/.config/sscom-rs/settings.json`
   - macOS：`~/Library/Application Support/sscom-rs/settings.json`

## 测试

```bash
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

测试包括 HEX 解析、GBK 编码、ANSI 过滤、控制台提示识别，以及 Unix 虚拟串口上的二进制/中文双向收发和自动登录。

SSH 集成测试默认跳过。需要测试真实服务器时，通过环境变量提供测试账号（不要把真实密码写入源码）：

```bash
SSCOM_TEST_SSH_HOST=127.0.0.1 \
SSCOM_TEST_SSH_PORT=22 \
SSCOM_TEST_SSH_USER=testuser \
SSCOM_TEST_SSH_PASSWORD='test-password' \
cargo test --test ssh_session -- --nocapture
```

Linux 版本还已通过真实图形界面点击、虚拟串口回显和本机 OpenSSH 密码登录测试。

## 说明

本项目是参考 SSCOM 常用操作习惯实现的开源串口工具，并非 SSCOM 官方产品。当前未包含固件烧录、TCP/UDP 网络调试、Modbus 自动解析等扩展功能。
