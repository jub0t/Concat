<p align="center">
  <img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/concat-mark-dark.png" alt="Concat" width="100" />
</p>

<h1 align="center">Concat</h1>
<h3 align="center">适用于 Windows、Mac、Linux 和 Android 的免费开源视频编辑器。</h3>

<div align="center">

<img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/editor.png" alt="免费开源视频编辑器 Concat，时间线上排着视频、字幕和声音" width="100%" />

<p align="center">
  <a href="https://github.com/jub0t/Concat/releases"><img src="https://img.shields.io/github/downloads/jub0t/concat/total?style=flat&logo=github&logoColor=F8F8F8&label=Downloads&labelColor=212123&color=0568FD" alt="Total Downloads" /></a>
  <a href="https://github.com/jub0t/Concat/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/jub0t/Concat/ci.yml?style=flat&logo=githubactions&logoColor=F8F8F8&label=Build&labelColor=000000" alt="Build Status" /></a>
  <a href="https://github.com/jub0t/Concat/releases"><img src="https://img.shields.io/badge/Version-0.2.15-0568FD?style=flat&logo=semver&logoColor=F8F8F8&labelColor=212123" alt="Concat Version 0.2.15" /></a>
  <a href="https://discord.gg/DVuPfpXfqP"><img src="https://img.shields.io/badge/Discord-Join%20the%20server-5865F2?style=flat&logo=discord&logoColor=F8F8F8&labelColor=000000" alt="Join Concat Discord" /></a>
  <a href="../LICENSE"><img src="https://img.shields.io/badge/License-AGPL%20v3-0568FD?style=flat&logo=gnu&logoColor=F8F8F8&labelColor=212123" alt="License: AGPL-3.0-or-later" /></a>
</p>

<p align="center">
  <a href="https://www.star-history.com/jub0t/concat"><img src="https://api.star-history.com/badge?repo=jub0t/concat&type=rank" alt="Star History Rank" height="62" /></a>
  <a href="https://concatapp.com/"><img src="../assets/download_button.svg" alt="Download Concat" width="251" /></a>
  <a href="https://trendshift.io/repositories/191379?utm_source=repository-badge&amp;utm_medium=badge&amp;utm_campaign=badge-repository-191379" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/repositories/191379" alt="jub0t%2FConcat | Trendshift" width="250" height="55"/></a>
</p>

[🇬🇧 English](../README.md) · [🇩🇪 Deutsch](README.de.md) · [🇪🇸 Español](README.es.md) · [🇫🇷 Français](README.fr.md) · [🇮🇹 Italiano](README.it.md) · [🇳🇱 Nederlands](README.nl.md) · [🇵🇱 Polski](README.pl.md) · [🇧🇷 Português (Brasil)](README.pt-BR.md) · [🇵🇹 Português (Portugal)](README.pt-PT.md) · [🇷🇺 Русский](README.ru.md) · [🇺🇦 Українська](README.uk.md) · [🇹🇷 Türkçe](README.tr.md) · [🇦🇿 Azərbaycanca](README.az.md) · [🇭🇷 Hrvatski](README.hr.md) · [🇭🇺 Magyar](README.hu.md) · [🇮🇩 Bahasa Indonesia](README.id.md) · [🇻🇳 Tiếng Việt](README.vi.md) · [🇹🇭 ไทย](README.th.md) · [🇯🇵 日本語](README.ja.md) · [🇰🇷 한국어](README.ko.md) · **🇨🇳 简体中文** · [🇹🇼 繁體中文](README.zh-TW.md) · [🇸🇦 العربية](README.ar.md) · [🇮🇱 עברית](README.he.md) · [🇮🇷 فارسی](README.fa.md) · [🇮🇳 हिन्दी](README.hi.md) · [🇵🇰 اردو](README.ur.md) · [🇧🇩 বাংলা](README.bn.md)

> 译自 2026 年 12 月 27 日的英文 README。以英文版为准，它才是持续更新的版本。

## 付费赞助商

<table width="100%">
  <tr>
    <td align="center">
      <a href="https://proxyon.io/?ref=RyT0teOs"><img src="https://cdn.jsdelivr.net/gh/jub0t/Concat@main/assets/proxyon_sponsor_logo.png" alt="Proxyon" width="80" /></a><br />
      <a href="https://proxyon.io/?ref=RyT0teOs"><b>Proxyon</b></a><br />
      <sub>面向开发者的按量付费代理<br />使用代码 <code>JUB0T</code> 享 20 % 折扣</sub>
    </td>
  </tr>
</table>

</div>

> [!IMPORTANT]
> **请从 [concatapp.com](https://concatapp.com/) 或 [GitHub Releases](https://github.com/jub0t/Concat/releases) 下载 Concat，这是它仅有的两个官方来源。** 在这里下载永远免费，没有广告。

## 关于

Concat 是一款免费、开源的视频编辑器，支持 Windows、macOS、Linux 和 Android。改文字稿就能剪视频，把长录像变成短视频，加上跟着每个字走的字幕，去掉背景，导出 4K。没有水印，不用账号，无需订阅。

所有功能都在你自己的电脑或手机上运行，AI 也一样。装好软件，把素材拖进来，就可以开剪。字幕、语音和背景移除所需的内容只需下载一次，之后离线可用。素材始终留在你手里。

**适合用来做：** 抖音（TikTok）视频、Instagram Reels、YouTube Shorts 和完整的 YouTube 长视频，教程、录屏、播客片段和表情包。

**AI 代理也能用：** 内置 MCP 服务器，让 Claude 等代理用 Concat 剪视频（`concat --mcp`，[设置方法](MCP.md)），JSON-RPC API 则让你的脚本做同样的事。

## 亮点

**免费，而且属于你**

- 🚫 **没有水印，不用账号，没有付费墙。** 永远如此。
- 🔒 **生来重视隐私。** 素材留在你的设备上，离线也能剪辑。
- 🖥️ **Windows、macOS、Linux 和 Android。** 支持 28 种语言，项目文件处处通用。

**借助 AI，剪得更快**

- 📜 **像改文档一样剪视频。** Concat 把说过的话全部写成文字。删掉文字，对应的画面也跟着剪掉。停顿和“嗯”这类口头语，一步就能清干净。
- 📱 **长视频变短视频。** Concat 找出可以独立成篇的精彩段落，逐一做成带字幕的竖屏视频，人物始终在画面里。
- 💬 **逐字自动字幕。** Karaoke、Highlight、Pop 等动态样式跟着声音走。字幕可直接修改，也能导入或导出 SRT。
- 🥁 **踩点剪辑。** 选一首歌，Concat 帮你排好片段，每次切换都落在节拍上。
- 🗣️ **文字转语音和声音克隆。** 多种语言的自然嗓音，也可以用一小段录音复刻任意声音。
- 🎤 **人声分离。** 把人声从音乐或噪音中提出来，还能分别调节各部分音量。
- 🧍 **背景移除、绿幕抠像和蒙版。** 一键抠出人物和物体，处理绿幕，还能叠加随关键帧移动的蒙版。
- 🪄 **画质增强和防抖。** 让模糊或老旧的画面重新焕发光彩，最高 2K，让晃动的镜头稳下来。

**让作品更出彩**

- 🔠 **350 多种文字样式，120 多款字体。** 从霓虹到手写，各种氛围的标题都有，支持阿拉伯文、中文、印地文、日文、韩文、泰文等多种文字。描边、阴影、发光和底板随意搭配，调出你自己的风格。
- ✨ **150 多种特效、滤镜和转场。** 电影感调色、抖动、故障风、复古胶片和擦除，全部在预览中实时呈现。素材库里还会不断上新。
- 🌀 **入场、出场和循环动画。** 片段、图片、标题和形状都能用。选之前先看看播放效果。
- 🎞️ **关键帧和曲线变速。** 用内置曲线编辑器为位置、大小、旋转、不透明度、音量和特效做动画。定格和倒放也有。
- 🎙️ **配音和人声净化。** 对着剪好的画面录音，再降噪、增强人声、统一响度。还有从机器人到电话音的 25 种音频效果。

**专业的时间线**

- ✂️ **剪得快，也剪得准。** 分割、修剪、波纹编辑和合并，还可开启磁性时间线。每一刀都精确到帧。
- 🎚️ **轨道和时间线，要多少有多少。** 视频、图片、标题和形状，支持混合模式，裁剪可直接在画面上完成。
- 📥 **带着旧作一起来。** 导入 CapCut 项目，整个文件夹一次添加，还能保存自己的模板。
- ⚡ **从第一秒就很快。** 视频导入即可剪辑，Concat 会充分发挥你的显卡性能。
- 📤 **最高导出 4K 60 帧。** H.264、HEVC 和 AV1，10 位色彩，还支持透明视频。

## 下载

**[从 concatapp.com 下载 Concat](https://concatapp.com/#download)**。页面会为你的电脑选好合适的版本，[安装指南](https://concatapp.com/guides/install)带你一步步完成。所有版本也都在 [GitHub Releases](https://github.com/jub0t/Concat/releases) 上。

- **Windows** · 64 位 Intel 和 AMD，提供安装程序或 `.msi`
- **macOS** · Apple 芯片和 Intel
- **Linux** · x86_64 和 ARM，提供 `.deb`、`.rpm`、`.AppImage`、Arch 软件包，以及 [Flatpark](https://flatpark.org/apps/app.concat.editor/) 上的社区版 Flatpak
- **Android** · 手机和平板

第一次用 Concat？从[你的第一次剪辑](https://concatapp.com/guides/first-edit)开始，看看[电脑需要什么配置](https://concatapp.com/guides/system-requirements)，或者[到论坛提问](https://concatapp.com/forum/help)。

## 常见问题

**Concat 真的免费吗？** 是的。整个编辑器完全免费，没有水印、广告和订阅。

**离线能用吗？** 能。剪辑和导出不需要联网，字幕、语音和背景移除下载一次后也一样。

**需要注册账号吗？** 不需要。登录是可选的。

**我的素材安全私密吗？** 是的。素材留在你的设备上。Concat 在哪些情况下联网，[隐私政策](https://concatapp.com/privacy)里写得很清楚。

**可以用来做 YouTube、TikTok 和客户的项目吗？** 可以。你做的视频归你所有。

**它开源吗？** 开源，采用 AGPL 许可。欢迎阅读代码、自行构建、一起改进。

## 如何贡献

> [!IMPORTANT]
> 参与贡献的最好方式，就是[用一用 Concat](https://github.com/jub0t/Concat/releases)，再[告诉我们](https://github.com/jub0t/Concat/issues)怎样能让它更好。
>
> 准备写代码了？[CONTRIBUTING.md](../CONTRIBUTING.md) 介绍了环境搭建、目录结构、要运行的检查以及贡献的许可方式。要从脚本、服务或代理驱动 Concat？[开发者文档](https://concatapp.com/docs) 介绍了 Concat API 及其传输方式：JSON-RPC。项目在 [这个 Discussion](https://github.com/jub0t/Concat/discussions/3) 里发布。
> 
> 贡献者可以在 Discord 服务器申请 `@Contributor` 身份组，开口要就行。

## Star 历史

<a href="https://www.star-history.com/?repos=jub0t%2Fconcat&type=date&releases=&legend=bottom-right">
 <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=jub0t/concat&type=date&legend=bottom-right" />
</a>

## 贡献者

<a href="https://github.com/jub0t/Concat/graphs/contributors">
  <img alt="Contributors" src="https://contrib.rocks/image?repo=jub0t/concat">
</a>

## DMCA

如果您认为本仓库、其发布版本，或其分发的某个软件包或模型中的内容侵犯了您的版权，请发送邮件至 [jub0trd@gmail.com](mailto:jub0trd@gmail.com)，并附上：对您拥有的作品的描述；侵权内容在此处出现位置的链接；您的联系方式；一份声明，表明您善意地相信该使用未获得您、您的代理人或法律的授权；以及一份在承担伪证罪责任的前提下作出的声明，表明通知内容准确无误，且您是权利人或经授权代表权利人行事，并附有您的手写签名或电子签名。有效的通知会得到及时处理；任何内容被移除的人，都可以向同一地址发送反通知。

<sub>Concat 是一个独立项目。CapCut 是其所有者的商标，Concat 与之没有任何关联。</sub>
