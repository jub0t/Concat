# SPDX-License-Identifier: AGPL-3.0-or-later
"""Internal model installer invoked by Concat's Settings download action."""
import os
from pathlib import Path
import subprocess
import sys
import venv

SPECS = {
    "asr": ("qwen-asr==0.0.6", ["Qwen3-ASR-1.7B", "Qwen3-ForcedAligner-0.6B"]),
    "tts": ("qwen-tts==0.1.1", ["Qwen3-TTS-12Hz-1.7B-CustomVoice"]),
}

DOWNLOAD = """
from pathlib import Path
import sys
model, target = sys.argv[1:]
try:
    from modelscope import snapshot_download
    snapshot_download('Qwen/' + model, local_dir=target)
except Exception:
    from huggingface_hub import snapshot_download
    snapshot_download('Qwen/' + model, local_dir=target, max_workers=3)
folder = Path(target)
if not (folder/'config.json').is_file() or not list(folder.glob('*.safetensors')):
    raise RuntimeError('模型下载不完整，请重试 ' + model)
"""


def run(cmd, job, models=None):
    if (job / 'cancel').exists():
        raise SystemExit(2)
    flags = getattr(subprocess, 'CREATE_NO_WINDOW', 0)
    with subprocess.Popen(cmd, creationflags=flags) as process:
        while process.poll() is None:
            if (job / 'cancel').exists():
                if os.name == 'nt':
                    # A venv interpreter on Windows is a launcher with a child.
                    subprocess.run([str(Path(os.environ['SystemRoot']) / 'System32/taskkill.exe'),
                                    '/PID', str(process.pid), '/T', '/F'], creationflags=flags)
                if process.poll() is None:
                    process.kill()
                raise SystemExit(2)
            if models:
                try:
                    size = sum(f.stat().st_size for f in models.rglob('*') if f.is_file())
                    (job / 'bytes').write_text(str(size), encoding='ascii')
                except OSError:
                    pass  # Temporary files can be renamed during the scan.
            try:
                process.wait(timeout=0.8)
            except subprocess.TimeoutExpired:
                continue
        if process.returncode:
            raise SystemExit(1)  # Keep the failing command's own diagnostic.


def install(kind, dest, job):
    package, names = SPECS[kind]
    env = dest / 'env'
    marker = dest / 'ready'
    marker.unlink(missing_ok=True)
    venv.create(env, with_pip=False)
    py = str(env / 'Scripts/python.exe')
    pip = [sys.executable, '-I', '-X', 'utf8', '-m', 'pip', '--isolated', '--python', py,
           '--disable-pip-version-check', '--no-input']
    system = Path(os.environ['SystemRoot']) / 'System32'
    wheels = 'cu128' if (system / 'nvcuda.dll').exists() else 'cpu'
    run(pip + ['install', 'torch==2.8.0', 'torchaudio==2.8.0', '--index-url',
               'https://download.pytorch.org/whl/' + wheels], job)
    run(pip + ['install', package, 'imageio-ffmpeg', 'filelock', 'soundfile',
               'modelscope', 'setuptools<81'], job)
    run(pip + ['check'], job)
    prefix = [py, '-I', '-X', 'utf8', '-c']
    run(prefix + ['import torch, torchaudio, soundfile, filelock, imageio_ffmpeg, qwen_' + kind], job)
    models = dest / 'models'
    for name in names:
        target = models / name
        target.mkdir(parents=True, exist_ok=True)
        run(prefix + [DOWNLOAD, name, str(target)], job, models)
    if not (job / 'cancel').exists():
        marker.write_text(package, encoding='ascii')


if __name__ == '__main__':
    install(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]))
