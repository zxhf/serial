# SSCOM-RS 串口助手

使用 Rust 编写的 SSCOM 风格桌面助手，支持串口通信、SSH 登录 Linux、串口控制台自动登录。界面基于 `egui`，串口使用 `serialport`，SSH 使用纯 Rust 的 `russh`，支持 Windows、Linux 和 macOS。

## 直接运行

- Windows x64：运行 `sscom-rs-windows-x64.exe`。
- Linux x86_64：运行 `sscom-rs-linux-x86_64`，如无执行权限：

```bash
chmod +x sscom-rs-linux-x86_64
./sscom-rs-linux-x86_64
```

Linux 打开串口失败时，把当前用户加入 `dialout` 组后重新登录：

```bash
sudo usermod -aG dialout "$USER"
```

Linux 桌面运行库（Ubuntu/Debian）：

```bash
sudo apt install libgl1 libxkbcommon-x11-0 libudev1
```

## 从源码构建

需要 Rust 1.89 或更高版本。

```bash
cargo run --release
```

编译依赖（Ubuntu/Debian）：

```bash
sudo apt install build-essential pkg-config libudev-dev libxkbcommon-dev \
  libgl1-mesa-dev libxcb1-dev libxcb-render0-dev libxcb-shape0-dev \
  libxcb-xfixes0-dev
```

## 功能

### Linux 登录

- **SSH 网络登录**：填写主机、端口、用户名和密码，打开交互 shell 执行命令。
- 支持密码认证和常见 PAM 密码键盘交互；验证码、密钥登录和两步验证暂不支持。
- 主机密钥通过 `~/.ssh/known_hosts` 校验；首次连接可勾选“信任新主机”，已记录密钥变更始终拒绝。
- **串口控制台自动登录**：识别 `login:`、`Password:` 等提示，自动输入一次账号密码，支持超时设置。
- SSH 输出支持 ANSI 颜色/标题序列过滤；HEX 显示仍保留原始字节。
- 密码仅保存在本次运行内存中，不写入配置，也不作为普通 TX 数据显示或保存。

### 串口与通用功能

- 自动枚举串口，也可手动输入 `COM3`、`/dev/ttyUSB0` 等路径。
- 波特率预设及自定义；5/6/7/8 数据位、1/2 停止位、无/奇/偶校验。
- 无流控、RTS/CTS 硬件流控、XON/XOFF 软件流控；DTR/RTS 控制。
- 文本与 HEX 接收显示，时间戳、自动滚动、UTF-8/GBK 解码。
- 文本/HEX 发送，LF/CR/CRLF 结尾，`Ctrl+Enter` 快捷发送。
- 10 ms～1 小时定时循环发送，RX/TX 字节计数。
- 可编辑快捷指令，每条独立设置 HEX 和文本结尾。
- 清空显示、保存日志、参数自动保存。

## 使用

1. 串口：选择端口和波特率，点击“打开串口”。
2. 串口登录 Linux：勾选“串口控制台自动登录 Linux”，填写账号密码后打开串口。
3. SSH 登录 Linux：连接方式切换为“SSH 网络登录”，填写主机、端口、用户名、密码，点击“连接并登录”。首次连接未知主机需勾选“信任新主机”。
4. HEX 输入支持 `AA 55 01 FF`、`AA,55`、`0xAA 0x55`。

配置文件位置：

- Windows：`%APPDATA%\sscom-rs\settings.json`
- Linux：`~/.config/sscom-rs/settings.json`
- macOS：`~/Library/Application Support/sscom-rs/settings.json`

## 测试

```bash
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

SSH 集成测试默认跳过，可用环境变量指定测试服务器：

```bash
SSCOM_TEST_SSH_HOST=127.0.0.1 \
SSCOM_TEST_SSH_PORT=22 \
SSCOM_TEST_SSH_USER=testuser \
SSCOM_TEST_SSH_PASSWORD='test-password' \
cargo test --test ssh_session -- --nocapture
```

## 说明

本项目参考 SSCOM 常用操作习惯实现，并非 SSCOM 官方产品。暂不包含固件烧录、TCP/UDP 调试、Modbus 自动解析、密钥登录和图形化全屏终端程序支持。
