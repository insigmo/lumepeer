# Lumepeer

[English](../../README.md) · [Русский](README.ru.md) · [Deutsch](README.de.md) · [Français](README.fr.md) · [Español](README.es.md) · [Português](README.pt.md) · [日本語](README.ja.md) · **简体中文** · [Українська](README.uk.md) · [Polski](README.pl.md) · [Türkçe](README.tr.md) · [Italiano](README.it.md) · [العربية](README.ar.md)

> 本文译自 2026 年 12 月 23 日的[英文版](../../README.md)。如有出入，以英文版为准。

**你的另一台电脑，就在眼前。免费、直连、难以封锁。**

* **完全免费。** 没有付费版，没有时间限制，不需要帐户。
* **电脑到电脑直接连接。** 屏幕、声音、文件和聊天都经过端到端加密，任何服务器都无法读取。公共服务器只帮助两台电脑找到彼此，或在没有直连路径时转发加密后的数据。
* **难以封锁。** 没有可以关停的中央服务器。直连流量经过伪装，一条路不通，Lumepeer 就会尝试另一条。
* **现代编解码器。** AV1 以及硬件 H.265 和 H.264 带来流畅清晰的画面，Opus 带来清晰的声音。

![Lumepeer 实际使用：建立连接，在远程桌面上打开文档、网页和 60 FPS 动画，然后使用文件、终端和聊天](../media/lumepeer-demo.webp)

真实录制，字幕为俄语。[下载完整画质的视频](https://github.com/insigmo/lumepeer/raw/master/docs/media/lumepeer-demo.mp4)（1080p，60 FPS，6 MB）。

Lumepeer 是一款简单的远程桌面应用：连接到另一台电脑，像坐在它面前一样使用它。

你可以：

* 实时查看并控制远程屏幕
* 共享文件和剪贴板内容
* 在会话中使用声音和聊天
* 使用多个屏幕和全屏模式
* 自动调整画质，让连接保持灵敏
* 连接受信任的设备，远程电脑旁无需有人
* 用链接或二维码连接，不必输入很长的代码
* 通过同一网络中的另一台电脑，唤醒已保存的休眠电脑
* 只在自己的网络或 VPN 内使用，不联系任何外部服务器
* 在系统允许的情况下，为没有显示器的电脑创建与您的屏幕大小相符的虚拟屏幕

远程电脑前的人始终决定对方可以访问什么。权限可以在会话期间更改或收回。

Lumepeer 支持 **Windows、Linux 和 macOS**。

## 安装

从 [Releases](https://github.com/insigmo/lumepeer/releases/latest) 页面下载最新版本。

### Linux

```sh
curl -fsSL https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.sh | bash
```

### Windows

```powershell
irm https://raw.githubusercontent.com/insigmo/lumepeer/refs/heads/master/install.ps1 | iex
```

## 命令行

`lumepeer-cli` 随应用一起安装，并与正在运行的应用通信：

```sh
# 这台电脑能否被访问，谁已连接
lumepeer-cli status
# 用于连接到这里的链接、代码和二维码
lumepeer-cli invite --qr
# 连接到另一台电脑
lumepeer-cli connect '<代码或链接>'
# 已保存的电脑
lumepeer-cli peers
# 唤醒休眠的电脑
lumepeer-cli wake <名称>
# 结束所有会话
lumepeer-cli stop
```

加上 `--json` 可得到便于程序读取的输出。允许他人进入、权限和密码仍只在窗口中处理。[SKILL.md](../../SKILL.md) 告诉 AI 代理如何安装和使用它；详情见 [ADR 0194](../adr/0194-a-command-line-that-asks-the-running-application.md)。

在 macOS 上，该程序位于应用内部；`install.sh` 会在 `/usr/local/bin` 中创建链接，或显示用于创建链接的命令。

## 从源代码构建

```sh
cd apps/desktop
npm install
npm run build
cd ../..

cargo build --workspace
cargo test --workspace
```

在 Windows 上，发布版构建还需要 PATH 中有 `ninja`（`winget install Ninja-build.Ninja`）；否则 libopus 会在未优化的情况下编译（[ADR 0149](../adr/0149-libopus-is-built-with-ninja-on-windows.md)）。

## 支持本项目

Lumepeer 对所有人免费。如果它对你有帮助，可以通过 [GitHub Sponsors](https://github.com/sponsors/insigmo) 或 [Buy Me a Coffee](https://buymeacoffee.com/insigmo) 支持开发。捐赠完全自愿，不会解锁任何功能。

## 许可

专有软件，保留所有权利：见 [LICENSE](../../LICENSE)。应用依据最终用户许可协议使用，并由隐私政策加以说明；两份文件位于 [`legal/`](../../legal/)，提供英文和俄文版本，随每个安装程序提供，并显示在应用的“关于”页面。[`legal/legal.json`](../../legal/legal.json) 中的当事方信息在构建时填入（`ci/render-legal.mjs`，[ADR 0175](../adr/0175-the-legal-texts-ship-with-every-build.md)）。第三方组件保留各自的许可；相关声明为每次构建生成，并显示在同一页面。Windows 版本包含 Amyuni Technologies 的 USB Mobile Monitor Virtual Display 驱动程序。
