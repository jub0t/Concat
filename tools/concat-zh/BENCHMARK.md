# 普通话字幕对照测试

同样的 10 段普通话录音，总时长 117.36 秒。参考文本规范化后共 351 字。

| 引擎 | 插入、删除和替换的合计次数 | 字错率 CER |
| --- | ---: | ---: |
| Whisper Small 多语言版 | 32 | 9.12% |
| Qwen3-ASR 1.7B + ForcedAligner 0.6B | 7 | 1.99% |

这组录音上，编辑距离总和减少 25，降幅 78.1%。Qwen 的人名识别仍需人工复核，也观察到了重复字和漏字。对齐结果不能证明每个字幕入点都准确，配音自然度也不在该指标的测量范围内。

## 样本与结果

数据来自 [Google FLEURS](https://huggingface.co/datasets/google/fleurs) 的 cmn_hans_cn 测试集。按 [test.tsv](https://huggingface.co/datasets/google/fleurs/resolve/main/data/cmn_hans_cn/test.tsv) 文件顺序，以第三列为原文，略过含英文字母、阿拉伯数字或左括号的行，同一文本 ID 只取第一条符合条件的录音，选前十条。没有按结果剔除样本。测试集的 [音频压缩包](https://huggingface.co/datasets/google/fleurs/resolve/main/data/cmn_hans_cn/audio/test.tar.gz) SHA-256 为 `09d19ad18f5d7e91076880807e866cd16abd924c7052b55f71cdae91714fc166`。

| 文本 ID | 音频文件 | 秒 | 参考字数 | Whisper 编辑距离 | Qwen 编辑距离 |
| --- | --- | ---: | ---: | ---: | ---: |
| 1847 | 7669819575583671099.wav | 11.82 | 38 | 3 | 1 |
| 1922 | 17791005930196814474.wav | 14.16 | 45 | 5 | 1 |
| 1687 | 6567034835218108721.wav | 8.22 | 23 | 3 | 0 |
| 1711 | 4048226328336996391.wav | 17.08 | 48 | 2 | 1 |
| 1812 | 16272218284004703131.wav | 10.86 | 49 | 12 | 3 |
| 1686 | 10852536777113131618.wav | 8.22 | 38 | 0 | 0 |
| 1661 | 1868048601472473390.wav | 12.96 | 28 | 0 | 0 |
| 1870 | 8424295226444731846.wav | 10.04 | 18 | 2 | 0 |
| 1894 | 8702090716396029445.wav | 12.06 | 26 | 3 | 1 |
| 1911 | 16106752411261640702.wav | 11.94 | 38 | 2 | 0 |

## 测试条件

- Linux CPU，同一份 FFmpeg 解码的 16 kHz 单声道浮点音频，各段独立识别。未添加热词或人工改写。语料只有约两分钟，未覆盖方言、背景音乐、多人对话、长视频切块或中英混说。
- 基线使用本仓库内置 whisper.cpp 和 Concat 列出的 ggml-small.bin，SHA-256 为 `1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b`。指定中文、贪心解码、best_of 为 5、开启词元时间戳、抑制空白。直接调用推理引擎，不包含 Concat 前后处理中的 VAD 与过滤逻辑。
- Qwen 通过 qwen-asr 0.0.6 加载，BF16、批量 1、最大输出 512 个词元。中文模式，开启强制对齐，将本分支断句后的字幕拼接评分。
- 两侧均经 OpenCC t2s、Unicode NFKC、大小写折叠，仅保留文字与数字。各段独立计算 Levenshtein 距离，再将距离总和除以参考字数总和。参考稿和录音的自然差异也会计入。

## 用自己的素材复测

用相同范围的音频，准备一份逐字校过的 UTF-8 文稿，再从两个引擎分别导出 SRT。可以直接运行以下命令，输入也支持 TXT。

```powershell
py -3.12 evaluate.py 校对稿.txt 原版.srt 中文增强.srt
```

如需复现上面的繁简统一规则，执行以下两行。

```powershell
.asr\Scripts\python.exe -m pip install opencc-python-reimplemented==0.1.7
.asr\Scripts\python.exe evaluate.py 校对稿.txt 原版.srt 中文增强.srt --simplify
```

长节目按短片段分别测量更快。字错率越低越好。节目润色稿若省略了口头语，不能当成逐字校对稿使用。
