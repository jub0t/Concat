# SPDX-License-Identifier: AGPL-3.0-or-later
"""Build and verify the small, model-free Windows trial archive."""
from pathlib import Path
import io
import json
import tempfile
import unittest
import zipfile
from unittest.mock import patch

import update
from update import ROOT, FILES, ALL, digest, unpack, apply

OUT = ROOT.parent / "windows" / "Concat-ZH-Windows.zip"


def package():
    data = {}
    for name in FILES + ["settings.json"]:
        path = (ROOT.parents[1] if name == "LICENSE" else ROOT) / name
        raw = path.read_bytes()
        if not name.endswith(".mp3"):
            raw = raw.replace(b"\r\n", b"\n")
        if name.endswith(".cmd"):
            raw = raw.replace(b"\n", b"\r\n")
        data[name] = raw
    assert b"v" + data["version.txt"].strip() in data["Test.html"]
    return encode(data)


def encode(data):
    data = data.copy()
    data.pop("manifest.json", None)
    data["manifest.json"] = json.dumps({k: digest(v) for k,v in data.items()}, sort_keys=True).encode()
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        for k in ALL:
            entry = zipfile.ZipInfo(k, (2026, 1, 1, 0, 0, 0))
            entry.create_system = 0
            entry.external_attr = 32
            z.writestr(entry, data[k], compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    return out.getvalue()


def verify(raw):
    files = unpack(raw)
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp).resolve()
        for name, content in files.items():
            dest = base / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(content)
        personal = ["settings.json", "models/test.bin", ".asr/ready", ".tts/ready", "采访.wav"]
        for name in personal:
            path = base / name
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(b"private")
        new = unpack(encode({**files, "version.txt":b"99.0.0", "Test.html":b"next",
                             "desktop.py":b"# Next build"}))
        apply(base, new)
        assert (base/"version.txt").read_bytes() == b"99.0.0"
        prev = unpack((base/"previous.zip").read_bytes())
        assert b"private" not in prev.values()
        apply(base, prev)
        assert all((base/k).read_bytes() == files[k] for k in FILES)
        original = update.atomic
        def locked(path, data):
            if path.name == "desktop.py":
                raise PermissionError(path)
            original(path, data)
        with patch.object(update, "atomic", locked):
            with unittest.TestCase().assertRaises(PermissionError):
                apply(base, new)
        assert all((base/k).read_bytes() == files[k] for k in FILES)
        assert all((base/k).read_bytes() == b"private" for k in personal)
        (base/"worker.py").write_bytes(b"local changes")
        with unittest.TestCase().assertRaises(ValueError):
            apply(base, new)


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.discover(str(ROOT), "test_*.py")
    if not unittest.TextTestRunner().run(suite).wasSuccessful():
        raise SystemExit(1)
    raw = package()
    verify(raw)
    OUT.parent.mkdir(exist_ok=True)
    OUT.write_bytes(raw)
    print("Package, update, rollback and personal files verified.", len(raw), digest(raw))
