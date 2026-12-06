# SSCOM-RS 串口助手 v0.2.1

Rust 编写的本地桌面串口 / SSH 工具，支持 Windows、Linux、macOS 源码构建。

## 连接 192.168.0.100

程序默认已切换到 **SSH 网络登录** 并填好：

- 主机：`192.168.0.100`
- 端口：`22`
- 用户名：`root`
- 密码：`root`（需在密码框手动输入，不写入配置文件）

步骤：

1. 下载并启动可执行文件。
2. 在密码框输入 `root`。
3. 首次连接勾选 **信任新主机**。
4. 点击 **连接并登录**。
5. 在底部输入 Linux 命令，按 `Ctrl+Enter` 或点击“发送”。

前提：运行程序的电脑必须与 `192.168.0.100` 在同一局域网，且设备已开启 SSH、允许 root 密码登录。
若设备禁止 root 密码登录，需要在设备上配置 `PermitRootLogin yes` 与 `PasswordAuthentication yes` 并重启 sshd。

## 下载

- Windows x64：`sscom-rs-windows-x64.exe`
- Linux x86_64：`sscom-rs-linux-x86_64`

Linux 首次运行：

```bash
chmod +x sscom-rs-linux-x86_64
./sscom-rs-linux-x86_64
```

## 其他功能

串口参数（波特率/数据位/停止位/校验/流控/DTR/RTS）、串口控制台自动登录 Linux、
HEX/文本收发、UTF-8/GBK、时间戳、定时发送、快捷指令、RX/TX 计数、日志保存、配置持久化。

密码仅保存在本次运行内存中；SSH 主机密钥通过 `~/.ssh/known_hosts` 校验。

## 从源码构建

需要 Rust 1.89+。

```bash
cargo build --release
cargo test --all-targets
```

Linux 编译依赖（Ubuntu/Debian）：

```bash
sudo apt install build-essential pkg-config libudev-dev libxkbcommon-dev \
  libgl1-mesa-dev libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev
```

Windows 可直接 `cargo build --release`，产物在 `target/release/sscom-rs.exe`。

SSH 暂不支持密钥登录、两步验证和全屏 TUI 程序；Windows 交叉编译版未在 Windows 实机验证。
