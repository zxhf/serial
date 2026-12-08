# SSCOM-RS v0.4.0

仿 SSCOM 的串口调试工具，内置 SSH 终端和 SFTP 文件管理器。

## v0.4.0 界面变化

SSH 页改为左右分栏：

- 左侧：SSH 终端和命令输入行
- 右侧：类似 Linux 文件管理器的远程文件视图
- 中间分隔条可拖动调整宽度
- 文件列表显示名称、大小、修改时间，支持文件名筛选
- 双击目录进入，双击文件直接下载
- 右键菜单可进入目录、下载、删除
- 支持新建文件夹、删除（需确认）、上传、下载、覆盖选项

## 运行

```bash
chmod +x sscom-rs-linux-x86_64
./sscom-rs-linux-x86_64
```

需要图形桌面（X11 / Wayland）。Debian/Ubuntu 缺库时：

```bash
sudo apt install libxkbcommon-x11-0 libgl1 libgl1-mesa-dri fonts-wqy-microhei
```

## 串口

- 自动枚举或手动填写串口设备名
- 波特率、数据位、停止位、校验位、流控
- 文本 / HEX 收发、时间戳、快捷发送、收发计数、日志保存

## SSH 终端

- 密码认证和 keyboard-interactive 回退
- known_hosts 首次信任、主机密钥变更拒绝
- 回车发送、↑/↓ 历史、Ctrl+C/D/L、ANSI 过滤、UTF-8/GBK 解码

## 文件传输

1. 连接 SSH 后，右侧会自动列出远程目录。
2. 在“路径”栏输入绝对路径或相对路径并回车；也可双击目录进入、点“上级”返回。
3. 上传：填写本机文件完整路径，点“上传”，保存到当前远程目录。
4. 下载：选中文件，填写本机保存目录（默认 `downloads`），点“下载”；也可直接双击文件下载。
5. 同名文件默认不覆盖，需要时勾选“覆盖同名文件”。
6. 删除目录必须先清空目录。

## 限制

- 串口和 SSH 不能同时连接。
- 暂无系统文件选择对话框，路径需手动输入。
- 仅提供 Linux x86_64 版本。
- SSH 仅支持密码认证。
- 终端按行交互，不支持 vim、top 等全屏程序。

## 验证

- clippy `-D warnings` 通过，6 项测试通过。
- 本地 sshd 实测：SSH 登录、目录跳转、上传 `gui-upload.txt` 后自动刷新、双击下载 `b.bin` 内容一致。

配置：`~/.config/sscom-rs/settings.json`；主机密钥：`~/.config/sscom-rs/known_hosts`；密码仅保存在内存。
