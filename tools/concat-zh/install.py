# SPDX-License-Identifier: AGPL-3.0-or-later
"""Install two isolated, local inference environments under this folder."""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import venv

ROOT = Path(__file__).resolve().parent
SPECS = {
    "asr": ("qwen-asr==0.0.6", ["Qwen3-ASR-1.7B", "Qwen3-ForcedAligner-0.6B"]),
    "tts": ("qwen-tts==0.1.1", ["Qwen3-TTS-12Hz-1.7B-CustomVoice"]),
}


def interpreter(kind):
    return ROOT / ("." + kind) / ("Scripts/python.exe" if os.name == "nt" else "bin/python")


def setup(kind, cpu, provider):
    package, models = SPECS[kind]
    env = ROOT / ("." + kind)
    venv.create(env, with_pip=True)
    marker = env / "ready"
    marker.unlink(missing_ok=True)
    py = str(interpreter(kind))
    pip = [py, "-m", "pip", "install", "--disable-pip-version-check"]
    wheels = "cpu" if cpu else "cu128"
    subprocess.run(pip + ["torch==2.8.0", "torchaudio==2.8.0", "--index-url",
                          "https://download.pytorch.org/whl/" + wheels], check=True)
    subprocess.run(pip + [package, "imageio-ffmpeg", "filelock", "soundfile"], check=True)
    if provider == "modelscope":
        subprocess.run(pip + ["modelscope"], check=True)
    subprocess.run([py, "-m", "pip", "check"], check=True)
    for model in models:
        path = ROOT / "models" / model
        path.mkdir(parents=True, exist_ok=True)
        if provider == "hf":
            script = ("from huggingface_hub import snapshot_download; import sys; "
                      "snapshot_download(sys.argv[1],local_dir=sys.argv[2],max_workers=3)")
        else:
            script = ("from modelscope import snapshot_download; import sys; "
                      "snapshot_download(sys.argv[1],local_dir=sys.argv[2])")
        subprocess.run([py, "-I", "-c", script, "Qwen/" + model, str(path)], check=True)
        if not (path / "config.json").is_file() or not list(path.glob("*.safetensors")):
            raise RuntimeError(f"模型下载不完整，请重新安装 {model}")
    marker.write_text(package, encoding="ascii")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--cpu", action="store_true")
    parser.add_argument("--only", choices=SPECS)
    parser.add_argument("--provider", choices=["hf", "modelscope"], default="modelscope")
    args = parser.parse_args()
    for name in ([args.only] if args.only else SPECS):
        setup(name, args.cpu, args.provider)
    print("安装完成。双击 Start.cmd。")
