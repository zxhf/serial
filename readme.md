# SSCOM-RS 串口助手

一个使用 Rust 编写的 SSCOM 风格桌面串口助手。界面基于 `egui`，串口通信基于 `serialport`，支持 Windows、Linux 和 macOS。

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

需要 Rust 1.88 或更高版本（当前使用 Rust 1.92 验证）。在项目目录执行：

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

1. 连接串口设备，选择端口和波特率，点击“打开串口”。
2. 在下方输入发送内容。HEX 模式可输入 `AA 55 01 FF`、`AA,55` 或 `0xAA 0x55`。
3. 文本模式的“文本结尾”会作用于主发送框，以及勾选了“追加文本结尾”的快捷指令。
4. “保存日志”保存当前接收显示内容；HEX 显示模式下保存的也是 HEX 文本。
5. 配置文件位置：
   - Windows：`%APPDATA%\sscom-rs\settings.json`
   - Linux：`~/.config/sscom-rs/settings.json`
   - macOS：`~/Library/Application Support/sscom-rs/settings.json`

## 测试

```bash
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

测试包括 HEX 解析、GBK 编码，以及 Unix 虚拟串口上的二进制/中文双向收发。Linux 版本还已通过真实图形界面点击与虚拟串口回显测试。

## 说明

本项目是参考 SSCOM 常用操作习惯实现的开源串口工具，并非 SSCOM 官方产品。当前未包含固件烧录、TCP/UDP 网络调试、Modbus 自动解析等扩展功能。
