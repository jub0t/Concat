# Concat 中文语音增强版 · 首轮测试

[试听 7.6 秒女声](samples/yangzhou.mp3) · [查看同一段配音的回识字幕](samples/yangzhou.srt)

## Windows 上先试一段

已有 Concat 正式版可以用独立窗口生成 SRT 和 WAV，再导入剪辑工程。要在编辑器里直接选择新模型，需要用本分支编译的程序。

1. 下载并解压本分支，进入 `tools\concat-zh`。建议放在可写的短路径，例如 `D:\Concat\tools\concat-zh`。安装 [Python 3.12 x64](https://www.python.org/downloads/windows/)，保留 Python Launcher 和 Tcl/Tk。
2. 双击 **Install.cmd**。默认安装 PyTorch 2.8 的 CUDA 12.8 版，从 ModelScope 下载模型。三个模型的权重合计约 11.05 GB，建议为两个 Python 环境、下载缓存和模型预留 35 GB 以上空间。下载需要联网，推理使用本地权重。若显卡驱动不支持、显存不足或只用 CPU，见下方选项。
3. 双击 **Start.cmd**。选择视频前可填地名、人名、产品名。选择媒体后保存 SRT。配音时粘贴文稿，选音色，必要时写一句语气指导，生成 WAV。建议先用 15 秒素材、1.0 倍速试音。
4. 在 Concat 字幕面板导入 SRT。将 WAV 导入媒体库并拖到时间线。独立窗口按媒体的第一条音轨从头识别，剪过的片段应从剪辑点对齐。想直接处理裁切范围和所选音轨，请用下方集成版。

在当前目录的 PowerShell 可单独安装或切换下载源。以下命令按需选一条。

```powershell
.\Install.cmd --only asr
.\Install.cmd --only tts
.\Install.cmd --cpu
.\Install.cmd --provider hf
```

已装 GPU 版也可临时在 PowerShell 设置 `$env:CONCAT_ZH_CPU="1"` 后运行 `.\Start.cmd`。模型按任务加载，任务结束释放，两个进程通过文件锁排队。首次运行和每个新片段都要等待加载。若命令窗口提示找不到 py，请检查 Python Launcher。安装中途失败可在同一目录重试，保留已下载的模型。

## 在编辑器内直接使用

按 [上游构建说明](../../README.md#build-from-source) 准备 Rust、FFmpeg 等依赖。在仓库的 src 目录执行 `cargo build --locked --profile app -p concat`，确保所需 DLL 能加载。Windows 下 **Start.cmd** 会优先打开同目录的 concat.exe，其次打开源码目录下的 src/target/app/concat.exe。两者都没有时才打开独立窗口。请勿把原版 exe 放到组件目录，它没有新增接口。也可以执行 `py -3.12 desktop.py` 强制打开独立窗口。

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
