# SPDX-License-Identifier: AGPL-3.0-or-later
"""Update only packaged code. Never replace settings, models or generated media."""
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parent
API = ("https://api.github.com/repos/love191954/Concat/contents/"
       "tools/windows/Concat-ZH-Windows.zip?ref=feat%2Fchinese-speech")
LIMIT = 800_000
# This fixed allowlist applies in both directions, even to a manually provided ZIP.
FILES = ("version.txt Test.html Install.cmd Start.cmd Python312.cmd Update.cmd "
         "Restore.cmd desktop.py install.py worker.py update.py evaluate.py "
         "README.md BENCHMARK.md LICENSE samples/yangzhou.mp3 samples/yangzhou.srt "
         "test_worker.py").split()
ALL = FILES + ["settings.json", "manifest.json"]


def tag(text):
    if not re.fullmatch(r"\d+\.\d+\.\d+", text):
        raise ValueError("版本号格式不正确")
    return tuple(map(int, text.split(".")))


def download():
    request = urllib.request.Request(API, headers={"User-Agent": "Concat-ZH-updater",
                                                   "Cache-Control": "no-cache"})
    with urllib.request.urlopen(request, timeout=40) as response:
        item = json.loads(response.read(1600000))
    content = base64.b64decode(item["content"])
    header = f"blob {len(content)}\0".encode()
    if (len(content) > LIMIT or len(content) != item["size"] or
            hashlib.sha1(header + content).hexdigest() != item["sha"]):
        raise ValueError("GitHub 文件校验失败")
    return content


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unpack(data):
    if len(data) > LIMIT:
        raise ValueError("更新包过大")
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        if sorted(z.namelist()) != sorted(ALL) or sum(x.file_size for x in z.infolist()) > 3000000:
            raise ValueError("更新包文件清单不匹配，请下载完整测试包")
        parts = {p: z.read(p) for p in ALL}
    manifest = json.loads(parts["manifest.json"])
    if manifest != {p: digest(parts[p]) for p in ALL if p != "manifest.json"}:
        raise ValueError("更新包内容校验失败")
    tag(parts["version.txt"].decode().strip())
    return parts


def atomic(path, data):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as tmp:
        tmp.write(data)
    try:
        os.replace(tmp.name, path)
    finally:
        Path(tmp.name).unlink(missing_ok=True)


def apply(root, parts):
    # Existing installations may have personal pronunciation tables in settings.json.
    targets = FILES[1:] + ["manifest.json", "version.txt"]
    if any((root / p).resolve() != root / p for p in targets + ["previous.zip"]):
        raise ValueError("请在完整解压的普通目录中更新")
    current = {p: (root / p).read_bytes() for p in targets}
    hashes = json.loads(current["manifest.json"])
    for name in FILES:
        if digest(current[name]) != hashes[name]:
            raise ValueError(f"{name} 已被本地修改，已停止覆盖")
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
        # Backups contain stock defaults only. No user settings or transcripts.
        for name in FILES:
            z.writestr(name, current[name])
        old_defaults = parts["settings.json"]
        z.writestr("settings.json", old_defaults)
        hashes["settings.json"] = digest(old_defaults)
        z.writestr("manifest.json", json.dumps(hashes, sort_keys=True))
    unpack(archive.getvalue())
    atomic(root / "previous.zip", archive.getvalue())
    done = []
    try:
        for name in targets:
            if current[name] != parts[name]:
                atomic(root / name, parts[name])
                done.append(name)
    except BaseException:
        for name in reversed(done):
            atomic(root / name, current[name])
        raise


def main():
    restore = "--restore" in sys.argv
    if not (ROOT / "manifest.json").exists():
        raise ValueError("请使用 Windows 测试包，源码目录请用 Git 更新")
    if restore:
        if not (ROOT / "previous.zip").exists():
            raise ValueError("还没有可恢复的版本")
        raw = (ROOT / "previous.zip").read_bytes()
    elif len(sys.argv) == 2:
        raw = Path(sys.argv[1]).read_bytes()
    else:
        print("正在从 love191954/Concat 检查测试版…")
        raw = download()
    parts = unpack(raw)
    old = (ROOT / "version.txt").read_text().strip()
    new = parts["version.txt"].decode().strip()
    if not restore and tag(new) <= tag(old):
        print(f"当前版本 {old}，没有更新。")
        return
    print(f"{old} → {new}。请关闭正在运行的 Concat 和测试窗口。模型和个人配置将保留。")
    if input("输入 Y 确认，其他按键退出：").strip().upper() == "Y":
        apply(ROOT, parts)
        print(f"已切换到 {new}。双击 Start.cmd 或打开 Test.html。")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        print(f"操作失败：{error}。请检查网络、文件占用和目录权限。")
        sys.exit(1)
