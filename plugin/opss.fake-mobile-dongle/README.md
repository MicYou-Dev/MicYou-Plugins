# Fake Mobile Dongle · 虚拟手机音频源

**让你可以直接使用本机连接的麦克风输入MicYou处理。** 这是一个 [MicYou](https://github.com/MicYou-Dev/MicYou) 原生工具插件：采集指定的本机麦克风，以虚拟移动端音频源的身份接入本机 MicYou，让音频经过完整的 DSP 处理链后再输出。

> 本插件是 MicYou 的 utility 插件，不是 DSP 节点，也不需要真实手机。

## 工作原理

MicYou 只会在收到已接受的移动端音频包时运行 DSP 链。本插件在 MicYou 进程内启动一个仅访问本机的虚拟移动端客户端：

```text
指定本机麦克风（或系统默认输入）
        │  CPAL 输入流：F32 / I16 / I32 → f32，无锁有界环形缓冲
        ▼
声道映射 → 三次插值重采样到 48 kHz 立体声 → 20 ms 定长帧
        │  TCP 127.0.0.1（本机回环），端口自动读取宿主 server.json
        ▼
MicYou 原生麦克风协议（MicYouCheck1/2 握手 + Connect + Ordered AudioPacket）
        │  PCM Float32 / 48 kHz / 双声道 / codec=PCM
        ▼
MicYou 音频处理链：AEC、降噪、EQ、AGC、其他插件…… → 监听 / 虚拟麦克风 / WebSocket
```

关键点：

- 使用 MicYou 公开线协议里当前宿主已接受的 `transport: "tcp"`、原始 PCM（`codec: 0`、`audio_format: 4`）路径，无 Opus 编码延迟，也不依赖主仓库的私有符号。
- `Connect.platform` 发送 `"unknown"`，所以宿主主界面只显示通用的“已成功连接至设备 / 正在接收音频”，不会伪称连上了某台 Android 或 iOS 手机。
- 只有 MicYou 处于 **Wi-Fi 模式**、完成握手并接受 `Connect` 之后才会打开麦克风；服务未运行、连接被拒或宿主处于其他模式时不会采集、缓存声音，也不会尝试连接。
- 插件不处理音量：不做增益、衰减或响度策略，只清除非有限样本。增益、AGC、EQ、降噪等全部交给 MicYou 的 DSP 链。
- 音频只在本机回环连接的内存缓冲区中流转，不写文件、不上传任何服务器。

## 宿主上的表现

| 时机 | MicYou 主界面 | 插件面板 |
| --- | --- | --- |
| 插件刚启用，但 MicYou 服务未启动 | 仍为空闲 / 未启动 | “等待本机 MicYou 服务…”；不占用麦克风 |
| MicYou 在 Wi-Fi 模式或 `micyou-cli serve` 下运行，插件自动接入 | 显示**已连接 / 正在接收音频**，可能弹一次正常的“设备已成功连接”通知 | “正在向 MicYou 推流” |
| 面板点“停止”，或禁用插件 | 发出正常的设备断开事件，Wi-Fi 模式下回到“等待设备连接…”；服务仍在运行 | 已停止；麦克风立即释放 |
| 停止 MicYou 服务或退出程序 | 空闲 / 已停止 | 释放麦克风并等待重连；服务恢复后自动重新接入 |
| 真实手机接入 | 宿主只保留一个活动连接，真实手机接管显示 | 虚拟源自动待机，不抢线；真实手机断开后自动恢复 |
| 麦克风无法打开（被占用、设备被拔掉） | 关闭虚拟连接，不再显示已连接 | 红色报错并等待；修复设备后点“开始”重试 |
| 切换到 USB 或 Web 模式 | 插件立即断开虚拟源并释放麦克风，不再连接或重试；宿主恢复正常模式逻辑 | 提示“请使用 Wi-Fi 模式”；切回 Wi-Fi 后自动恢复接入 |

主界面的“已连接”是 MicYou 的真实状态机行为，不是插件伪造的 UI。若希望在宿主主界面区分“虚拟音频源”或定制通知，需要修改 MicYou 宿主本身。

## 运行要求

- MicYou 宿主 **2.2.3 或更新**（`minHostVersion: "2.2.3"`，宿主 API v2，ABI v1）。
- 平台：**Windows x86_64**、**Linux x86_64**（当前构建矩阵）。
- **仅支持 Wi-Fi 模式**（或使用 Wi-Fi 传输的 CLI/TUI `serve`）。**USB 模式**和 **Web 模式**下插件不会连接宿主、不会占用麦克风，面板会提示用户使用 Wi-Fi 模式；切回 Wi-Fi 后自动恢复。Wi-Fi 模式下本插件也只连回环地址，不经过局域网或手机。
- Linux 运行时需要 ALSA（CPAL 依赖）。常见桌面发行版已自带；编译需要 `libasound2-dev` 与 `pkg-config`，GitHub Actions 工作流会自动安装。
- macOS 暂未列入支持平台：当前 MicYou 宿主 `Info.plist` 缺少 `NSMicrophoneUsageDescription`，原生插件直接开麦会被系统隐私保护拦截，需要主仓库先补充权限声明。

## 安装

1. 打开本仓库的 [Releases](https://github.com/OrientCOMPASS/fake-mobile-dongle/releases/latest)，下载 `plugin.zip` 或 `plugin.json`。
2. 在 MicYou 的插件页面导入 `plugin.zip`，启用 **Fake Mobile Dongle**。
3. 以 **Wi-Fi 模式**启动 MicYou 服务（或运行 `micyou-cli serve`）。
4. 打开插件面板，选择输入麦克风（留空为系统默认输入），点击 **开始**。
5. 在 MicYou 的音频处理链中像平常一样配置降噪、EQ、AGC、其他 DSP 插件以及输出设备。

也可以在设置页面手动把已解压的 `plugin.zip` 内容放成插件目录（入口应为 `fake_mobile_dongle.dll` 或 `fake_mobile_dongle.so`，与 `plugin.json` 同目录）。

## 面板与配置

| 键 | 默认值 | 说明 |
| --- | --- | --- |
| `device` | `""` | 输入设备名称；留空使用系统默认输入。名称来自 CPAL 枚举，Linux/ALSA 下使用 PCM id |
| `autoStart` | `true` | 启用插件或随 MicYou 启动时自动尝试接入；关闭后需手动点“开始” |
| `status` | 运行时写入 | 插件发布的实时状态，供面板轮询，不属于用户设置 |

连接目标不可配置：IP 固定为本机回环地址 `127.0.0.1`；端口和连接模式都不是插件设置，而是只读解析 MicYou 自己的 `server.json`（Windows 为 `%APPDATA%\micyou\server.json`，Linux 为 `$XDG_CONFIG_HOME/micyou/server.json` 或 `~/.config/micyou/server.json`）。端口文件缺失或损坏时采用 MicYou 宿主自身的默认端口，宿主更改端口后插件下一次连接会自动跟随。插件不修改宿主的任何配置文件。

面板功能：

- 实时状态：已停止 / 等待 MicYou / 正在打开麦克风 / 正在推流 / 真实手机优先 / 采集失败 / 请使用 Wi-Fi 模式。虚拟源未连接时会提示仅支持 Wi-Fi 模式。
- 设备列表与刷新；推流时显示当前麦克风、采集采样率/声道，输出固定 48 kHz 双声道 f32。
- 精简统计：已发送帧、丢弃的缓冲帧、欠载补零帧。
- 仅可调整输入设备与“启用后自动接入”；点“保存”生效，手动“开始”会先保存当前选择。

行为细节：

- **真实设备优先**：宿主同一时刻只接受一个活动连接。真实手机接入后宿主会关闭本插件的连接；插件等待重连宽限期，通过 `connected_devices` 发现仍有其他设备时进入待机，不会反复抢回。其他设备离开后自动恢复。
- **严格仅 Wi-Fi**：插件每 0.5 秒只读检查宿主保存的连接模式。处于 USB / Web 或未知模式时，会话线程停泊在“请使用 Wi-Fi 模式”，不发起任何 TCP 连接、不打开麦克风；若正在推流，立即断开并等待清理完成。恢复 Wi-Fi 后自动重新接入。
- **自动重连**：本地 MicYou 尚未启动、被拒绝连接或服务重启时，以 0.5 s → 1 s → 2 s 上限退避重试，每次尝试重新读取 `server.json` 的端口；重连使用新的会话号并清空旧的采集缓冲，不补播断线前的陈旧声音。
- **采集异常不刷屏**：设备缺失、忙或被拔出时记录错误并停止推流；重新选择设备后点“开始”或“保存并应用”即可重试。
- **实时回调安全**：CPAL 回调只做格式转换和原子写入预分配的有界环形缓冲；溢出丢弃最新样本并计数，不阻塞设备线程。重采样、组帧、网络发送在独立线程完成。
- **抖动与延迟**：固定 20 ms（960 帧）一包；重采样输出最多缓存 120 ms 供节拍器发送，超出丢最旧帧；若调度/采集暂时欠载则用静音帧补齐，保持宿主会话连续。

## 从源码构建（仅 GitHub Actions）

本仓库不要求在本地安装 Rust 或执行构建。`.github/workflows/release.yml` 会在 GitHub 提供的 runner 上完成一切验证：

- `ubuntu-22.04` x86_64：安装 `libasound2-dev`、`pkg-config`，运行 `cargo test`，产出 `fake_mobile_dongle.so`。
- `windows-latest` x86_64：运行 `cargo test`，产出 `fake_mobile_dongle.dll`。
- `manifest-and-panel`：校验 manifest（无作者、Unlicense、版本与 Cargo 一致）和内联面板脚本语法。
- `package`：汇总两个平台的动态库与 `plugin.json`、`panel.html`、`LICENSE`、`README.md`，生成 `plugin.zip`。
- 推送 `v*` 标签时由 `release` job 发布 `plugin.zip` 与 `plugin.json` 到 GitHub Releases。

CI 单元测试使用合成 PCM 与回环 mock 服务，覆盖：协议帧/握手编码、回环 TCP 握手与首帧音频、48 kHz 定长 PCM 帧、单/双/多声道映射与原始电平保持、非有限样本、`server.json` 端口/连接模式读取与回退、非 Wi-Fi 模式下不建立连接也不占用麦克风的停泊状态、三次插值重采样（44.1/48/96/32 kHz、分块一致性）、有界环形缓冲溢出与环绕。托管 runner 没有真实物理麦克风，因此实际声学效果仍需安装到带麦克风的电脑上试听。

## 许可证

[Unlicense](LICENSE) · 公有领域。本插件是独立实现，不复制 MicYou 的 GPL 源码；MicYou 本身仍遵循其自身许可证。
