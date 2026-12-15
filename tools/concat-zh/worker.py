# SPDX-License-Identifier: AGPL-3.0-or-later
"""Local speech worker for Concat. Media, text and prompts stay on this machine."""
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from contextlib import ExitStack

ROOT = Path(__file__).resolve().parent
DATA = Path(os.environ.get("CONCAT_ZH_DATA", ROOT))
MODELS = DATA / "models"
ASR = "Qwen3-ASR-1.7B"
ALIGN = "Qwen3-ForcedAligner-0.6B"
TTS = "Qwen3-TTS-12Hz-1.7B-CustomVoice"
VOICES = {
    5100: ("Serena", "用温柔自然的普通话，像面对面讲故事，语气亲切，轻重有变化。"),
    5101: ("Uncle_Fu", "用沉稳、克制的普通话讲述纪录片，留出呼吸，避免夸张的播音腔。"),
    5102: ("Vivian", "用明快、有亲和力的普通话做短视频口播，自然强调关键信息。"),
    5103: ("Dylan", "像北京朋友聊天，放松，语气自然。"),
    5104: ("Eric", "像成都朋友闲聊，亲切松弛。"),
}
STOP = "。！？!?；;"
PAUSE = "，,、：:"
os.environ.update(GRADIO_ANALYTICS_ENABLED="False", DO_NOT_TRACK="1", HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", HF_HUB_DISABLE_TELEMETRY="1")


def options():
    try:
        import onnxruntime
        onnxruntime.disable_telemetry_events()
    except ImportError:
        pass
    import torch
    torch.set_num_threads(min(6, os.cpu_count() or 2))
    gpu = torch.cuda.is_available() and os.getenv("CONCAT_ZH_CPU") != "1"
    dtype = torch.float32
    if gpu:
        dtype = torch.bfloat16 if torch.cuda.is_bf16_supported() else torch.float16
    elif os.getenv("CONCAT_ZH_BF16") == "1":
        dtype = torch.bfloat16
    return dict(device_map="cuda:0" if gpu else "cpu", dtype=dtype, attn_implementation="sdpa")


def progress(folder, value):
    try:
        (folder / "progress").write_text(str(round(value, 5)), encoding="ascii")
    except PermissionError:
        pass  # A Windows reader may briefly have the file open.


def chunks(text, limit=86):
    """Keep sentences together. A paragraph break is a longer breath."""
    for line in text.splitlines():
        line = line.strip()
        while line:
            cut = len(line)
            if cut > limit:
                cut = max((i+1 for i, c in enumerate(line[:limit]) if c in STOP), default=0)
                if cut < limit // 3:
                    cut = max((i+1 for i, c in enumerate(line[:limit]) if c in PAUSE+" "), default=limit)
            part, line = line[:cut].strip(), line[cut:].strip()
            if part:
                yield part, (0.32 if not line else 0.18 if part[-1] in STOP else 0.08)


def synthesize(folder, req):
    import numpy as np
    import soundfile as sf
    cfg = options()
    from qwen_tts import Qwen3TTSModel
    speaker, style = VOICES[int(req["voice"])]
    style = req.get("style", "").strip() or style
    text = req["text"].strip()
    for a, b in req.get("pronunciation", {}).items():
        if a:
            text = text.replace(a, b)
    parts = list(chunks(text))
    rate = float(req.get("speed", 1))
    if not parts or not 0.5 <= rate <= 2:
        raise ValueError("请填写有效文稿，并把语速设在 0.5 至 2 之间")
    model = Qwen3TTSModel.from_pretrained(str(MODELS / TTS), **cfg)
    progress(folder, 0)
    wav = folder / "voice.wav"
    raw = wav if rate == 1 else folder / "raw.wav"
    with ExitStack() as stack:
        for i, (part, gap) in enumerate(parts):
            audios, sr = model.generate_custom_voice(text=part, language="Chinese",
                                                     speaker=speaker, instruct=style)
            y = np.array(audios[0], dtype="float32", copy=True).reshape(-1)
            if not y.size or not np.isfinite(y).all() or np.max(np.abs(y)) < 1e-5:
                raise ValueError(f"第 {i+1} 段音频为空或损坏")
            if i == 0:
                out = stack.enter_context(sf.SoundFile(str(raw), "w", sr, 1, subtype="PCM_16"))
            if sr != out.samplerate:
                raise ValueError("采样率不一致")
            # Short fades prevent clicks. Keep the model's internal dynamics.
            fade = min(sr // 200, len(y)//2)
            if fade:
                ramp = np.linspace(0, 1, fade)
                y[:fade] *= ramp
                y[-fade:] *= ramp[::-1]
            out.write(y / max(1.0, np.max(np.abs(y)) / 0.98))
            if i+1 < len(parts):
                out.write(np.zeros(round(gap * sr), dtype="float32"))
            progress(folder, (i+1)/len(parts))
    if rate != 1:
        subprocess.run([ffmpeg(), "-v", "error", "-nostdin", "-y", "-i", str(raw),
                        "-af", f"atempo={rate}", str(wav)], check=True)
    return sf.info(str(wav)).duration


def ffmpeg():
    exe = ROOT / "ffmpeg.exe"
    if exe.is_file():
        return str(exe)
    if shutil.which("ffmpeg"):
        return shutil.which("ffmpeg")
    import imageio_ffmpeg
    return imageio_ffmpeg.get_ffmpeg_exe()


def settings():
    return json.loads((ROOT / "settings.json").read_text(encoding="utf-8-sig"))


def main():
    kind, directory = sys.argv[1:]
    folder = Path(directory).resolve()
    req = {**settings(), **json.loads((folder / "request.json").read_text(encoding="utf-8-sig"))}
    from filelock import FileLock
    with FileLock(str(DATA.parent / ".gpu.lock"), timeout=1800):
        result = synthesize(folder, req) if kind == "tts" else transcribe(folder, req)
    (folder / "result.json").write_text(json.dumps(result, ensure_ascii=False, allow_nan=False),
                                         encoding="utf-8")

def aligned(result, offset, duration):
    """Restore original punctuation and numbers around the aligner's word spans."""
    text = result.text.strip()
    if not text:
        return []
    items = list(result.time_stamps or ())
    if not items:
        raise ValueError(f"{offset:.1f} 秒附近没有对齐结果，请复核该段音频")
    starts, pos = [], 0
    for item in items:
        match = re.search(re.escape(item.text), text[pos:], re.IGNORECASE)
        if not match:
            # The aligner can strip symbols within a word, e.g. 3.5 or A/B.
            match = re.search(r"[\W_]*".join(map(re.escape, item.text)), text[pos:], re.IGNORECASE)
        if not match:
            raise ValueError(f"{offset:.1f} 秒附近无法对齐词语 {item.text!r}")
        starts.append(pos + match.start())
        pos += match.end()
    starts[0] = 0
    starts.append(len(text))
    words = []
    prev = 0.0
    for i, item in enumerate(items):
        a, b = float(item.start_time), float(item.end_time)
        if not math.isfinite(a) or not math.isfinite(b):
            raise ValueError("模型返回非法时间戳")
        a = min(duration, max(prev, a))
        b = min(duration, max(a, b))
        part = text[starts[i]:starts[i+1]]
        words.append(dict(text=part, start=round(offset+a, 3), end=round(offset+b, 3),
                          confidence=0.0))
        prev = b
    return words


def captions(words, limit):
    limit = min(36, max(6, int(limit)))
    cues, buf = [], []

    def flush():
        if not buf:
            return
        line = "".join(w["text"] for w in buf).strip()
        if buf[-1]["end"] <= buf[0]["start"]:
            if not cues:
                raise ValueError("首条字幕时间戳异常")
            cues[-1]["text"] += line
            cues[-1]["words"].extend(buf)
        else:
            cues.append(dict(start=buf[0]["start"], end=buf[-1]["end"], text=line,
                             words=buf.copy()))
        buf.clear()

    for word in words:
        if buf:
            length = sum(len(w["text"]) for w in buf)
            if (word["start"] - buf[-1]["end"] >= 0.48 or
                    word["end"] - buf[0]["start"] > 5 or
                    length + len(word["text"].rstrip()) > limit):
                flush()
        buf.append(word)
        last = word["text"].rstrip(" ”’」』）】")
        if last and (last[-1] in STOP or
                     (last[-1] in PAUSE and sum(len(w["text"]) for w in buf) >= limit // 2)):
            flush()
    flush()
    return cues


def windows(samples):
    """Split at a quiet 100 ms interval near 30 s, without dropping samples."""
    import numpy as np
    start = 0
    while len(samples)-start > 35*16000:
        lo = start + 25*16000
        frames = samples[lo:lo+10*16000].reshape(-1, 1600)
        end = lo + int(np.argmin(np.mean(frames**2, axis=1))) * 1600 + 800
        yield start, end
        start = end
    if start < len(samples):
        yield start, len(samples)


def transcribe(folder, req):
    import numpy as np
    cfg = options()
    from qwen_asr import Qwen3ASRModel
    pcm = folder / "audio.f32"
    if "media" in req:
        subprocess.run([ffmpeg(), "-v", "error", "-nostdin", "-y", "-i",
                        str(Path(req["media"]).resolve()), "-map", "0:a:0", "-ac", "1",
                        "-ar", "16000", "-f", "f32le", str(pcm)], check=True)
    samples = np.memmap(pcm, mode="c", dtype="<f4")
    model = Qwen3ASRModel.from_pretrained(
        str(MODELS / ASR), **cfg, forced_aligner=str(MODELS / ALIGN),
        forced_aligner_kwargs=cfg.copy(), max_inference_batch_size=1, max_new_tokens=512)
    progress(folder, 0)
    words = []
    for start, end in windows(samples):
        audio = samples[start:end]
        if np.max(np.abs(audio)) > 1e-5:
            result = model.transcribe(audio=(np.array(audio), 16000), language="Chinese",
                                      context=req.get("context", "").strip(),
                                      return_time_stamps=True)[0]
            words.extend(aligned(result, start/16000, (end-start)/16000))
        progress(folder, end/len(samples))
    return captions(words, req.get("line_length", 16))


def srt(cues):
    def stamp(sec):
        mins, ms = divmod(round(sec*1000), 60000)
        return f"{mins//60:02d}:{mins%60:02d}:{ms//1000:02d},{ms%1000:03d}"
    return "".join(f"{i}\n{stamp(c['start'])} --> {stamp(c['end'])}\n{c['text']}\n\n"
                   for i, c in enumerate(cues, 1))


if __name__ == "__main__":
    main()
