#!/usr/bin/env python3
"""Local HTTP bridge for VieNeu-TTS v3 Turbo used by Concat.

Runs on http://127.0.0.1:8765 (override with VIENEU_PORT) with zero extra web
framework dependencies — only Python's standard library + the `vieneu` SDK.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
import threading
import wave
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

HOST = os.environ.get("VIENEU_HOST", "127.0.0.1")
PORT = int(os.environ.get("VIENEU_PORT", "8765"))

_engine_lock = threading.Lock()
_engine: Any = None
_cloned_voices: dict[str, Any] = {}


def get_engine() -> Any:
    global _engine
    if _engine is None:
        from vieneu import Vieneu  # type: ignore

        print("[VieNeu] Loading VieNeu-TTS v3 Turbo model (first run may download weights)...", flush=True)
        _engine = Vieneu()
        print("[VieNeu] Model ready!", flush=True)
    return _engine


def wav_duration_seconds(wav_bytes: bytes) -> float:
    import io

    try:
        with wave.open(io.BytesIO(wav_bytes), "rb") as wf:
            frames = wf.getnframes()
            rate = wf.getframerate()
            return frames / float(rate) if rate > 0 else 0.0
    except Exception:
        return 0.0


def resolve_voice(tts: Any, voice_name: str, ref_audio: str) -> Any:
    if ref_audio:
        ref_path = Path(ref_audio)
        if not ref_path.is_file():
            raise FileNotFoundError(f"Reference audio file not found: {ref_audio}")
        key = str(ref_path.resolve())
        if key not in _cloned_voices:
            print(f"[VieNeu] Cloning voice from: {ref_path.name}", flush=True)
            _cloned_voices[key] = tts.add_voice(str(ref_path))
        return _cloned_voices[key]

    if voice_name and voice_name.lower() not in ("default", "auto", ""):
        try:
            return tts.get_preset_voice(voice_name)
        except Exception:
            pass
    return None


class VieNeuHandler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args: Any) -> None:
        print(f"[VieNeu] {self.address_string()} - {format % args}", flush=True)

    def _send_json(self, code: int, payload: dict[str, Any]) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self) -> None:
        if self.path.rstrip("/") in ("", "/health"):
            self._send_json(
                200,
                {
                    "status": "ok",
                    "engine": "vieneu-tts-v3-turbo",
                    "loaded": _engine is not None,
                },
            )
            return
        if self.path.rstrip("/") == "/voices":
            try:
                with _engine_lock:
                    tts = get_engine()
                    voices = tts.list_preset_voices() if hasattr(tts, "list_preset_voices") else []
                self._send_json(200, {"voices": voices})
            except Exception as exc:
                self._send_json(500, {"error": str(exc)})
            return
        self._send_json(404, {"error": "Not found"})

    def do_POST(self) -> None:
        if self.path.rstrip("/") != "/synthesize":
            self._send_json(404, {"error": "Not found"})
            return

        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length > 0 else b"{}"
        try:
            req = json.loads(raw.decode("utf-8"))
        except Exception as exc:
            self._send_json(400, {"error": f"Invalid JSON: {exc}"})
            return

        text = str(req.get("text", "")).strip()
        if not text:
            self._send_json(400, {"error": "Text is empty"})
            return

        voice_name = str(req.get("voice", "")).strip()
        ref_audio = str(req.get("ref_audio", "")).strip()

        try:
            with _engine_lock:
                tts = get_engine()
                voice_obj = resolve_voice(tts, voice_name, ref_audio)
                kwargs: dict[str, Any] = {"text": text}
                if voice_obj is not None:
                    kwargs["voice"] = voice_obj
                audio_spec = tts.infer(**kwargs)
                with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tmp:
                    tmp_path = tmp.name
                try:
                    tts.save(audio_spec, tmp_path)
                    wav_bytes = Path(tmp_path).read_bytes()
                finally:
                    try:
                        os.remove(tmp_path)
                    except OSError:
                        pass
        except Exception as exc:
            self._send_json(500, {"error": str(exc)})
            return

        duration = wav_duration_seconds(wav_bytes)
        self.send_response(200)
        self.send_header("Content-Type", "audio/wav")
        self.send_header("Content-Length", str(len(wav_bytes)))
        self.send_header("X-Audio-Duration", f"{duration:.4f}")
        self.end_headers()
        self.wfile.write(wav_bytes)


def main() -> None:
    print(f"[VieNeu] Starting local VieNeu-TTS v3 Turbo bridge on http://{HOST}:{PORT}", flush=True)
    # Preload engine if requested, otherwise lazy-load on first synthesis.
    if os.environ.get("VIENEU_PRELOAD", "1") == "1":
        try:
            with _engine_lock:
                get_engine()
        except Exception as exc:
            print(f"[VieNeu] Warning: preload failed ({exc}). Will retry on request.", flush=True)
    server = ThreadingHTTPServer((HOST, PORT), VieNeuHandler)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\n[VieNeu] Shutting down.", flush=True)


if __name__ == "__main__":
    main()
