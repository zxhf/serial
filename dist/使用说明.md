# SSCOM-RS 串口助手 + SSH 终端

用 Rust + egui 编写的 Linux 桌面工具，界面仿 SSCOM，并内置 SSH 终端与 SFTP 文件管理器。

当前版本：**v0.6.0**

## v0.6.0 主要更新

- SSH 页改为真正的交互式终端，不再由程序在本地解析命令或维护输入历史。
- 每个按键原样发送给远端 PTY，命令行编辑、历史、Tab 补全全部由 Shell 处理。
- 内置 VT100/ANSI 终端模拟：颜色、粗体、下划线、反白、光标、清屏、滚动区域和备用屏幕。
- `vi`/`vim`、`top`/`htop`、`less`、`nano` 等全屏程序可直接使用。
- 支持 Tab、Shift+Tab、方向键、Home/End、Insert/Delete、PageUp/PageDown、F1–F12、Esc、Alt 与 Ctrl 组合键。
- 终端尺寸随窗口和右侧文件面板变化，并通过 SSH 同步给远端 PTY。
- 支持中文输入提交、UTF-8 分片、滚轮与 Shift+PageUp/PageDown 回看、 bracketed paste。
- SSH keepalive 防止连接因长时间无操作被中间设备断开。
- SSH 页右侧保留 SFTP 文件管理器：目录浏览、筛选、上传、下载、删除、新建目录、覆盖开关。

## 运行

```bash
chmod +x sscom-rs
./sscom-rs
```

Linux x86_64，需要图形桌面环境（X11/Wayland + OpenGL）。缺少中文字体时程序会尝试加载系统自带 Noto CJK / 文泉驿字体。

## 串口助手

- 选择串口、波特率、数据位、校验位、停止位，点击“打开串口”。
- 支持文本/十六进制显示与发送、接收时间戳、自动追加换行。
- 接收区可一键清空。

## SSH 终端

1. 点击顶部“SSH 终端”标签。
2. 填写主机、端口、用户名、密码（默认 `192.168.0.100:22`，用户 `root`）。
3. 点击“连接”，点击终端区域获得键盘焦点。
4. 此后操作与系统自带的 `ssh` 命令行一致：
   - 直接输入命令，`Enter` 执行；
   - `Tab` 由远端 Shell 补全，`↑`/`↓` 浏览远端历史；
   - `Ctrl+C` 中断当前程序，`Ctrl+D` 发送 EOF/退出 Shell，`Ctrl+L` 清屏；
   - `vi`/`vim` 中按 `i` 进入插入模式，`Esc` 返回普通模式，`:wq` 保存退出；
   - `top`、`less` 等程序使用各自的键盘命令，按 `q` 退出；
   - `Ctrl+Shift+C` 复制当前终端屏幕，`Ctrl+Shift+V` 粘贴剪贴板；
   - 滚轮或 `Shift+PageUp/PageDown` 回看历史；回到普通输入时自动返回底部。

终端使用 `xterm-256color`，窗口或文件管理器宽度改变时会自动通知远端调整行列数。若远端程序没有立即重绘，可按 `Ctrl+L`，或在 `vi` 中执行 `:redraw!`。

> 说明：图形界面无法做到与任意终端模拟器 100% 的行为完全相同，但常用 Shell、`vi`/Vim、`less`、`top` 所需的原始按键透传、VT 屏幕和尺寸同步均已支持。
>
> 若中文输入或显示变成 `?`，通常是远端 Shell 使用了 POSIX/C locale。可在远端执行 `export LANG=C.UTF-8 LC_ALL=C.UTF-8`（或服务器支持的其他 UTF-8 locale）后重试。

## 文件管理器（SFTP）

- 顶部路径栏可直接输入远端路径，回车跳转；`⬆` 返回上级，`⟳` 刷新。
- 双击目录进入，双击文件下载到程序工作目录下的 `downloads/`。
- “本地文件路径”填写本机文件后点击“上传”，上传到当前远端目录。
- 右键文件/目录可下载或删除（删除目录要求为空）。
- “覆盖”勾选后允许覆盖同名文件。

## 配置

配置自动保存在 `~/.config/sscom-rs/settings.json`（可用环境变量 `SSCOM_RS_CONFIG_DIR` 指定目录）。SSH 密码不会写入配置文件。

## 从源码编译

```bash
cargo build --release
# 产物：target/release/sscom-rs
```

依赖：Rust 1.92+、系统 OpenGL 与常见字体。
