# SSCOM-RS 串口助手 v0.3.0

Rust 编写的本地桌面串口 / SSH 工具，支持 Windows、Linux、macOS 源码构建。

## 连接 192.168.0.100

程序默认已切换到 **SSH 网络登录** 并填好：

- 主机：`192.168.0.100`
- 端口：`22`
- 用户名：`root`
- 密码：`root`（v0.2.2 已预填，仅本次运行有效，不写入配置文件）

步骤：

1. 下载并启动可执行文件。
2. 确认密码框为 `root`；如不一致请重新输入。
3. 首次连接勾选 **信任新主机**。
4. 点击 **连接并登录**。
5. 在底部输入 Linux 命令，按 `Ctrl+Enter` 或点击“发送”。

前提：运行程序的电脑必须与 `192.168.0.100` 在同一局域网，且设备已开启 SSH、允许 root 密码登录。
若设备禁止 root 密码登录，需要在设备上配置 `PermitRootLogin yes` 与 `PasswordAuthentication yes` 并重启 sshd。

### 登录失败如何判断

- **TCP 连接超时**：不是密码错误。检查本机 IP/网段、网线或 Wi-Fi、设备 IP、`sshd` 是否启动以及防火墙。
- **TCP 已连通但 SSH 握手失败/没有共同算法**：勾选“旧设备兼容算法”。v0.2.2 默认启用，现代算法仍优先。
- **Unknown server key/主机密钥未信任**：核对设备指纹后勾选“信任新主机”。
- **Key changed/主机密钥不一致**：可能是设备重装或 IP 被其他设备占用，也可能是中间人攻击。先通过串口控制台核对，不要直接删除 known_hosts。
- **密码错误**：核对 `root/root`，注意键盘布局、大小写以及设备是否实际使用该密码。
- **只允许 publickey**：程序暂不支持 SSH 私钥登录；需要在设备上启用密码认证，或使用支持密钥的 OpenSSH/PuTTY。
- **root 被拒绝**：即使密码正确，`PermitRootLogin no` 也会拒绝 root。可先用普通用户登录后执行 `su -`，或在设备上临时允许 root 密码登录。

状态栏的完整错误可直接选中，也可点击“复制状态”。在 Windows PowerShell 中可执行
`Test-NetConnection 192.168.0.100 -Port 22` 区分网络与认证问题；
若 22 端口可达，`ssh -v root@192.168.0.100` 会显示服务器允许的认证方式。

## 下载

- Windows x64：`sscom-rs-windows-x64.exe`
- Linux x86_64：`sscom-rs-linux-x86_64`

Linux 首次运行：

```bash
chmod +x sscom-rs-linux-x86_64
./sscom-rs-linux-x86_64
```

## SSH 终端与文件传输

v0.3.0 起主界面分为 **串口助手 / SSH 终端 / SSH 文件** 三个页签。

- SSH 终端：回车直接执行命令，`↑/↓` 调出历史命令，Tab 远端补全，
  `Ctrl+C` 发送中断，`Ctrl+D` 发送 EOF，`Ctrl+L` 清本地显示；可保存终端原文。
- SSH 文件：登录后可浏览远程目录、双击目录进入、上传本地文件到当前目录、
  选中文件后下载到本地，并显示传输进度。
- 同名远程/本地文件默认不覆盖；确认要覆盖时勾选“覆盖已有文件（谨慎）”。
- 文件传输使用 SFTP 子系统，需要设备的 sshd 启用 SFTP（OpenSSH 默认通常已启用）。
- 暂不支持整个目录递归上传/下载、断点续传和远程文件编辑。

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
