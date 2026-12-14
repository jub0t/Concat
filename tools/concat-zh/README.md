# Concat 中文语音 · Windows 本地测试版 v0.3.0

[下载 Windows 测试包](https://raw.githubusercontent.com/love191954/Concat/feat/chinese-speech/tools/windows/Concat-ZH-Windows.zip) · [版本记录](https://github.com/love191954/Concat/commits/feat/chinese-speech/)

## 第一次试用

把 ZIP 全部解压到一个长期使用的可写目录，例如 D:\ConcatZH。不要直接在压缩包里运行。测试包是独立的字幕和配音工具，能和已有的 Concat 配合使用，不含完整编辑器、Python 或模型。它不会替换现有的剪辑软件。

| 想做什么 | 双击哪个文件 | 怎样检查效果 |
| --- | --- | --- |
| 立即试听 | Test.html | 用 Edge 或 Chrome 打开，播放 7.6 秒扬州老街配音，点时间码跳转。无需联网或安装。 |
| 安装本机推理环境 | Install.cmd | 首次选择字幕、配音或两者。没有 Python 3.12 时会询问是否安装，装好后重开一次。 |
| 本机验证字幕 | Start.cmd | 点“用内置样音测试识别”，保存 SRT，完成后查看本机字错率。也可输入地名等专名后选择自己的视频。 |
| 本机验证配音 | Start.cmd | 点“填入试音稿”或输入自己的稿子，选音色，点“生成 WAV 配音”。默认文件名带版本号。 |
| 比较两版 | Test.html | 把旧版和新版的文件分别放到 A、B 两栏，交替播放。填写人工逐字稿并加载两份 SRT，可比较字错率。 |
| 更新或回退 | Update.cmd 或 Restore.cmd | 关闭软件后检查版本，输入 Y 执行。保留一份上次程序文件备份，模型、安装环境、个人设置和作品不参与替换。 |

建议留一段固定的 30 秒真人采访、逐字校对稿和配音稿。每次升级用相同素材、同一音色和相同语速再测一遍。关注人名、停顿、数字读法和字幕与声音是否同步。请勿把私有素材提交到公共仓库。

更新从本分支获取测试包，检查 GitHub 文件哈希与包内清单后再替换。若网络访问失败，可从上方链接下载新版 ZIP 放到其他目录，在旧版所在目录用 PowerShell 执行以下命令，路径替换为实际下载位置。

~~~powershell
py -3.12 update.py "D:\Downloads\Concat-ZH-Windows.zip"
~~~

请只使用信任的安装包。更新程序不会自行联网运行，也不会自动安装新的模型。若新版提出新的依赖要求，按版本说明补装。旧源码目录没有 manifest.json，请在独立测试包里使用更新功能。


## 运行环境与高级选项

双击 **Install.cmd**。默认安装 PyTorch 2.8 的 CUDA 12.8 版，从 ModelScope 下载模型。三个模型的权重合计约 11.05 GB，建议为两个 Python 环境、下载缓存和模型预留 35 GB 以上空间。下载需要联网，推理使用本地权重。若显卡驱动不支持、显存不足或只用 CPU，见下方选项。

双击 **Start.cmd**。选择视频前可填地名、人名、产品名。选择媒体后保存 SRT。配音时粘贴文稿，选音色，必要时写一句语气指导，生成 WAV。建议先用 15 秒素材、1.0 倍速试音。

在 Concat 字幕面板导入 SRT。将 WAV 导入媒体库并拖到时间线。独立窗口按媒体的第一条音轨从头识别，剪过的片段应从剪辑点对齐。想直接处理裁切范围和所选音轨，请用下方集成版。

在当前目录的 PowerShell 可单独安装或切换下载源。以下命令按需选一条。

```powershell
.\Install.cmd --only asr
.\Install.cmd --only tts
.\Install.cmd --cpu
.\Install.cmd --provider hf
```

已装 GPU 版也可临时在 PowerShell 设置 `$env:CONCAT_ZH_CPU="1"` 后运行 `.\Start.cmd`。模型按任务加载，任务结束释放，两个进程通过文件锁排队。首次运行和每个新片段都要等待加载。若命令窗口提示找不到 py，请检查 Python Launcher。安装中途失败可在同一目录重试，保留已下载的模型。

## 在编辑器内直接使用

按 [上游构建说明](../../README.md#build-from-source) 准备 Rust、FFmpeg 等依赖。在仓库的 src 目录执行 `cargo build --locked --profile app -p concat`，确保所需 DLL 能加载。通过源码启动时，Windows 下 **Start.cmd** 会优先打开同目录的 concat.exe，其次打开源码目录下的 src/target/app/concat.exe。两者都没有时才打开独立窗口。请勿把原版 exe 放到组件目录，它没有新增接口。也可以执行 `py -3.12 desktop.py` 强制打开独立窗口。

- 自动字幕选择 **中文精准字幕 · Qwen3-ASR**。语言固定为中文。音频由 Concat 原有解码器按原片入点、窗口、音轨读取，时间轴速度仍由编辑器换算。逐字模式按对齐单元拆分，其余模式使用中文断句，暂不按双行样式重新排版。
- 文字转语音选择 **中文自然配音 · Qwen3-TTS**。Serena 适合轻声讲述，福叔适合纪录片，Vivian 适合口播，Dylan 和 Eric 带地域口音。生成的 WAV 保存在项目 audio 目录。
- 模型由安装脚本管理。直接打开程序且未设置 CONCAT_ZH_HOME 时，原有模型仍可正常使用。只在受信任的目录启动，程序会执行该目录内的 worker.py。
- 集成版参数在 [settings.json](settings.json) 中调整。context 填本片专名提示，如“扬州、邗江区、瘦西湖”。line_length 默认 16，范围 6–36。style 留空使用各音色默认语气。pronunciation 是仅用于朗读的文字替换表，例如 `{"2026年":"二零二六年"}`。独立窗口输入的提示和语气仅对当前任务生效。

## 验证与限制

使用 [Qwen3-ASR 1.7B 和 ForcedAligner 0.6B](https://github.com/QwenLM/Qwen3-ASR) 以及 [Qwen3-TTS 1.7B CustomVoice](https://github.com/QwenLM/Qwen3-TTS)。两个包分别固定 transformers 4.57.6 和 4.57.3，故使用两个虚拟环境。未在仓库分发模型。运行环境里的 ONNX Runtime 遥测、Gradio 分析和 Hugging Face 遥测均显式关闭或禁用。推理测试另用系统级网络隔离，Windows 启动器本身不提供网络沙箱。

- Linux CPU 隔离测试使用 BF16。Serena 合成“清晨，扬州的老街慢慢醒来。你听，第一班渡船已经靠岸了。”，7.6 秒，转写得到 3 条字幕，包含标点的文本与原稿相同。试听 MP3 由合成 WAV 转码。
- 另测 [Qwen 官方中文语音](https://qianwen-res.oss-cn-beijing.aliyuncs.com/Qwen3-ASR-Repo/asr_zh.wav)，得到“甚至出现交易几乎停滞的情况。”，0.40–3.68 秒，与其仓库对齐示例的文本相同。两个短例不能代表真实采访、重口音、背景音乐或多人重叠的准确率，另有 [10 段普通话对照测试](BENCHMARK.md)。音色自然度请以试听为准。
- 识别先在约 25–35 秒内寻找较安静处切块，跨块可能出现断词。每个字词的时间来自对齐模型，英文按词处理。无可靠时间戳时返回错误。confidence 字段为 0，表示没有经校准的置信度。
- 运行 `.asr\Scripts\python.exe -m unittest -v` 检查字幕标点、时间、窗口覆盖与长文切分。当前未在 Windows 实机和 RTX 4060 上验收。未提供编译好的 Windows 安装包。
