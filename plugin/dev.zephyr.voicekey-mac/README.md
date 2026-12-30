# VoiceKey Mac — 语音自动按键 · MicYou 原生插件 (macOS)

[![runtime](https://img.shields.io/badge/runtime-native-blue)](https://github.com/MicYou-Dev/MicYou)
[![platform](https://img.shields.io/badge/platform-macOS%20arm64%20%7C%20x86__64-lightgrey)](#)
[![license](https://img.shields.io/badge/license-Unlicense-green)](LICENSE)

对着手机说话，插件自动触发语音输入快捷键（默认右 Option，适配豆包输入法「免按模式」），静音后自动结束。让你在用 MicYou 把手机当麦克风时，**免提完成语音输入**，不用手去碰键盘。

Windows 版见 [Denlist/MicYou-VoiceKey](https://github.com/Denlist/MicYou-VoiceKey)。

## 解决什么问题

MicYou 把手机变成 Mac 的麦克风后，想用豆包输入法的语音输入，通常要手动按一下语音快捷键（「免按模式」）或按住不放（「按住说话」）——但你正在看屏幕/说话，腾不出手。VoiceKey Mac 检测到有语音（电平超过阈值）就替你按，静音后替你结束，完全模拟「按一下 / 按住说话」。

## 功能

- 🎙️ **自动触发语音输入**：检测到语音 → 按下快捷键 → 静音 → 结束，无需手碰键盘。
- ⌨️ **按键可自定义**：`right_option`（默认）/ `left_option` / `right_command` / `fn` / `f5` 等。
- 🔁 **两种模式**：`toggle`（按一下开始，再按一下结束，对应豆包「免按模式」）/ `hold`（按住不放，静音后松开，对应「按住说话，松手结束」）。
- 🛡️ **保险机制**：最短/最长时长、静音超时、设备断开自动松开——绝不卡键。
- 🔇 **不改动音频**：`kind=utility`，只读取音频电平做触发，不进入 DSP 链，不影响音质。
- 🍎 **通用二进制**：arm64 + x86_64（universal dylib）。

## 安装

### 方式一：插件市场
在 MicYou 的插件市场里搜索 **VoiceKey Mac** 安装。

### 方式二：手动导入
1. 下载本仓库 [Releases](https://github.com/qqqleonardo/MicYou-VoiceKey-mac/releases) 里最新的 `plugin.zip`。
2. 用 MicYou 的「从文件安装插件」导入。

> **⚠️ 安装/启用后必须重启 MicYou。**

### 授权（macOS 必做）

系统设置 → **隐私与安全性 → 辅助功能** → 允许 **MicYou**。
（插件用 `CGEventPost` 发按键，没有这个权限按键会被系统吞掉，日志却一切正常。）

### 豆包输入法设置

- 语音输入模式：**免按模式**（按一次快捷键开始说话，再按一次结束）→ 插件保持默认 `mode: toggle`
- 快捷键：**右 Option**（和插件 `keys: right_option` 一致）
- 麦克风：BlackHole 2ch 或 MicYou 虚拟麦克风

## 使用

1. 安装并重启 MicYou 后，打开插件页里的 **VoiceKey Mac** 面板。
2. 确认「触发按键」= `right_option`（默认）。
3. 豆包输入法里确认语音模式 = **免按模式**，快捷键 = **右 Option**。
4. 对着手机说话 → 插件检测到语音自动按一下右 Option → 豆包开始语音输入 → 静音后自动结束。
5. 验证：日志 `~/Library/Logs/com.lanrhyme.micyou/MicYou.log` 出现
   `[dev.zephyr.voicekey-mac] VoiceKey-Mac 已启动` 和 `检测到语音，已触发语音输入`。

## 面板参数

| 参数 | 说明 | 默认 |
| --- | --- | --- |
| `enabled` | 启用插件 | `true` |
| `keys` | 触发按键：`right_option` / `left_option` / `right_command` / `fn` / `f5` … | `right_option` |
| `mode` | `toggle`（按一下）/ `hold`（按住） | `toggle` |
| `threshold` | 语音电平阈值（0–1） | `0.015` |
| `silenceMs` | 静音多久判为说完（ms） | `1200` |
| `minHoldMs` | 最短时长（防抖，ms） | `800` |
| `maxHoldMs` | 最长时长（保险，ms） | `60000` |
| `startDelayMs` | 检测到语音后延迟多久按下（ms） | `120` |
| `cooldownMs` | 结束后这段时间内忽略新语音，防止尾音二次触发（ms） | `800` |
| `onlyWhenStreaming` | 仅在音频流活动中才触发 | `true` |

## 常见问题

**Q：装了没反应？**
确认已重启 MicYou，并检查日志里是否有 `VoiceKey-Mac 已启动`。再检查 **系统设置 → 隐私与安全性 → 辅助功能** 里 MicYou 的开关是否打开（更新/重签名后权限可能失效，需要取消再勾一次）。

**Q：日志显示"已触发语音输入"但豆包没反应？**
先看豆包的语音快捷键是不是 **右 Option**；再看「免按模式 / 长按模式」哪个在用、对应的快捷键是什么。

**Q：想用「按住说话，松手结束」？**
把豆包「长按模式」的快捷键**改绑成右 Option**（默认是 `fn`），插件 `mode` 改成 `hold`、`keys` 保持 `right_option`。
> ⚠️ 不要把插件 `keys` 设成 `fn`：macOS 上 `CGEventPost` 合成的 `fn` 键会被系统吞掉，实测无效。

**Q：容易误触发 / 一直按住？**
调高 `threshold`（阈值），或调大 `startDelayMs`。

**Q：说完了不结束？**
调小 `silenceMs`。若你常在句中停顿，可适当调大 `silenceMs`。

**Q：升级 MicYou 后插件加载失败（`dlopen failed`）？**
MicYou 2.3.0 的 App 启用了 Hardened Runtime 但没有 `com.apple.security.cs.disable-library-validation` entitlement，ad-hoc 签名的 native 插件会被 macOS Library Validation 拦掉。临时解法（自己重签名）：

```sh
cat > /tmp/disable-lib-validation.plist <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>com.apple.security.cs.disable-library-validation</key><true/>
</dict></plist>
PLIST
osascript -e 'quit app "MicYou"'
codesign --force --deep --sign - --options runtime --entitlements /tmp/disable-lib-validation.plist /Applications/MicYou.app
open -a MicYou
```

## 技术说明

- 原生 C 插件，`CGEventPost(kCGHIDEventTap)` 在 HID 层注入按键（豆包等输入法监听 HID 层，`osascript` 层注入无效）。
- 通过宿主提供的 `set_interval` 轮询 `audio_state().inputLevel` 做 VAD，只读电平、不碰音频数据。
- ABI：`MPL_ABI_VERSION=1` / `MPL_API_VERSION=2`，`micyou_plugin_abi.h` 与宿主 Rust crate 布局一致。

## 构建

```sh
./build.sh
# cc -dynamiclib -O2 -Wall -arch arm64 -arch x86_64 -framework CoreGraphics -framework CoreFoundation \
#    -o voicekey.dylib src/voicekey_mac.c -Isrc
# codesign --force --sign - voicekey.dylib && zip -r plugin.zip plugin.json panel.html voicekey.dylib
```

仓库带 GitHub Actions 工作流（`.github/workflows/release.yml`）：推 `v*` 标签时，CI runner 用 macOS 编译器从源码构建 universal `voicekey.dylib`、打包 `plugin.zip`，并自动创建 Release 上传 `plugin.zip` 与 `plugin.json`。

## 目录结构

```
MicYou-VoiceKey-mac/
├─ .github/workflows/
│  └─ release.yml      # CI：打 tag 自动构建并发布 Release
├─ plugin.json          # MicYou 插件清单
├─ panel.html           # 插件配置面板
├─ build.sh             # 本地构建 / 打包
├─ src/
│  ├─ voicekey_mac.c    # 插件主逻辑（C）
│  └─ micyou_plugin_abi.h
├─ LICENSE              # Unlicense
└─ README.md
```

## 许可

本项目以 [Unlicense](LICENSE)（公有领域）发布。
