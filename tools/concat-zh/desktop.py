# SPDX-License-Identifier: AGPL-3.0-or-later
"""Use these same workers with an installed version of Concat via SRT and WAV."""
from pathlib import Path
import json
import os
import webbrowser
import subprocess
import tempfile
import tkinter as tk
from tkinter import ttk, filedialog, messagebox

from install import ROOT, interpreter
from evaluate import normalize, errors

VERSION = (ROOT / "version.txt").read_text().strip()
SAMPLE = "清晨，扬州的老街慢慢醒来。你听，第一班渡船已经靠岸了。"
from worker import settings, srt, VOICES


class Desk:
    def __init__(self, win):
        self.win = win
        win.title(f"Concat · 中文字幕与配音  v{VERSION}")
        win.geometry("800x660")
        win.minsize(740, 570)
        win.protocol("WM_DELETE_WINDOW", self.close)
        self.proc = None
        body = ttk.Frame(win, padding=20)
        body.pack(expand=True, fill="both")
        body.columnconfigure(0, weight=1)
        body.rowconfigure(6, weight=1)
        cfg = settings()
        self.context = tk.StringVar(value=cfg.get("context", ""))
        self.style = tk.StringVar(value=cfg.get("style", ""))
        self.voice = tk.StringVar()
        self.rate = tk.StringVar(value="1.0")
        ttk.Label(body, text="01    中文字幕", font=("Microsoft YaHei UI", 15, "bold")).grid(sticky="w")
        ttk.Label(body, text="本片专名提示（可选）    例如：扬州、邗江区、瘦西湖、AIGC").grid(sticky="w", pady=5)
        ttk.Entry(body, textvariable=self.context).grid(sticky="ew")
        self.asr = ttk.Button(body, text="选择视频或音频，生成 SRT", command=lambda: self.run("asr"))
        self.asr.grid(sticky="w", pady=12)
        self.check = ttk.Button(body, text="用内置样音测试识别",
                                command=lambda: self.run("asr", True))
        self.check.grid(row=3, column=0)
        ttk.Button(body, text="试听和对比", command=lambda: webbrowser.open(
            (ROOT / "Test.html").as_uri())).grid(row=3, column=0, sticky="e")
        ttk.Label(body, text="02    中文配音", font=("Microsoft YaHei UI", 15, "bold")).grid(sticky="w")
        row = ttk.Frame(body)
        row.grid(sticky="ew", pady=10)
        voices = ttk.Combobox(row, state="readonly", textvariable=self.voice,
                              values=["温柔讲述 · Serena", "纪录片 · 福叔", "明快口播 · Vivian",
                                      "京味闲谈 · Dylan", "川味闲谈 · Eric"])
        voices.current(0)
        voices.pack(side="left")
        self.voices = voices
        ttk.Label(row, text="    语速").pack(side="left")
        ttk.Combobox(row, width=6, state="readonly", textvariable=self.rate,
                     values=["0.85", "0.95", "1.0", "1.05", "1.15"]).pack(side="left")
        self.script = tk.Text(body, height=6, wrap="word", font=("Microsoft YaHei UI", 12), padx=10, pady=8)
        self.script.grid(sticky="nsew")
        ttk.Button(row, text="填入试音稿", command=self.example).pack(side="right")
        ttk.Label(body, text="语气指导（可选）    例如：像跟老朋友聊天，语速舒缓，结尾轻一点").grid(sticky="w", pady=5)
        ttk.Entry(body, textvariable=self.style).grid(sticky="ew")
        self.tts = ttk.Button(body, text="生成 WAV 配音", command=lambda: self.run("tts"))
        self.tts.grid(sticky="w", pady=10)
        self.bar = ttk.Progressbar(body)
        self.bar.grid(sticky="ew")
        self.status = ttk.Label(body, text="输出文件可直接导入 Concat。")
        self.status.grid(sticky="w", pady=5)
        ready = [label for k,label in (("asr","字幕"),("tts","配音")) if (ROOT/("."+k)/"ready").exists()]
        self.status["text"] = "已安装 " + "、".join(ready) if ready else "首次使用请双击 Install.cmd 安装模型"
        self.cancel = ttk.Button(body, text="取消任务", state="disabled", command=self.stop)
        self.cancel.grid(sticky="e")

    def example(self):
        if self.script.get("1.0", "end").strip() and not messagebox.askyesno("试音稿", "替换当前文稿？"):
            return
        self.script.delete("1.0", "end")
        self.script.insert("1.0", SAMPLE)

    def run(self, kind, sample=False):
        self.sample = sample
        py = interpreter(kind)
        if not py.exists() or not (ROOT / ("."+kind) / "ready").is_file():
            return messagebox.showerror("未安装", "请先运行 Install.cmd 安装对应组件。")
        if kind == "asr":
            media = str(ROOT / "samples/yangzhou.mp3") if sample else filedialog.askopenfilename(title="选择媒体文件")
            if not media:
                return
            req = dict(media=media, context="" if sample else self.context.get())
            ext = ".srt"
        else:
            text = self.script.get("1.0", "end").strip()
            if not text:
                return messagebox.showwarning("缺少文稿", "先粘贴一段文稿。")
            req = dict(text=text, voice=list(VOICES)[self.voices.current()],
                       style=self.style.get(), speed=float(self.rate.get()))
            ext = ".wav"
        name = Path(media).stem if kind == "asr" else VOICES[req["voice"]][0]
        dest = filedialog.asksaveasfilename(initialfile=f"{name}_v{VERSION}{ext}",
                                             defaultextension=ext, filetypes=[(ext, "*"+ext)])
        if not dest:
            return
        self.dest = Path(dest)
        if kind == "asr" and Path(media).resolve() == self.dest.resolve():
            return messagebox.showerror("请选择新文件", "输出路径不能与输入相同。")
        self.temp = tempfile.TemporaryDirectory(dir=self.dest.parent)
        self.folder = Path(self.temp.name)
        self.kind = kind
        try:
            (self.folder / "request.json").write_text(json.dumps(req), encoding="utf8")
            with (self.folder / "log").open("wb") as log:
                self.proc = subprocess.Popen([str(py), "-I", str(ROOT / "worker.py"), kind,
                                              str(self.folder)], stdout=log, stderr=log)
        except OSError as exc:
            self.temp.cleanup()
            return messagebox.showerror("启动失败", str(exc))
        self.check["state"] = self.asr["state"] = self.tts["state"] = "disabled"
        self.cancel["state"] = "normal"
        self.bar["value"] = 0
        self.status["text"] = "正在加载模型，首次运行请耐心等待…"
        self.timer = self.win.after(300, self.poll)

    def poll(self):
        if self.proc is None:
            return
        if self.proc.poll() is None:
            try:
                self.bar["value"] = 100 * float((self.folder / "progress").read_text())
                self.status["text"] = "处理中…"
            except (OSError, ValueError):
                pass
            self.timer = self.win.after(300, self.poll)
            return
        try:
            if self.proc.returncode:
                raise RuntimeError((self.folder / "log").read_text(encoding="utf8", errors="replace")[-900:])
            result = json.loads((self.folder / "result.json").read_text(encoding="utf8"))
            if not result:
                raise ValueError("没有检测到可用语音。")
            if self.kind == "asr":
                out = self.folder / "output.srt"
                out.write_text(srt(result), encoding="utf-8-sig")
            else:
                out = self.folder / "voice.wav"
            os.replace(out, self.dest)
            self.bar["value"] = 100
            self.status["text"] = f"已保存 {self.dest.name}"
            if self.sample:
                heard = "".join(c["text"] for c in result)
                ref = normalize(SAMPLE)
                edits = errors(ref, normalize(heard))
                messagebox.showinfo("本机识别结果", f"{heard}\n\n字错率 {edits/len(ref):.2%}，参考字数 {len(ref)}。\n只反映本次样音。")
            if os.name == "nt":
                subprocess.Popen(["explorer.exe", "/select,", str(self.dest)])
        except Exception as exc:
            self.status["text"] = "生成失败"
            messagebox.showerror("生成失败", str(exc))
        finally:
            self.reset()

    def reset(self):
        self.proc = None
        self.temp.cleanup()
        self.check["state"] = self.asr["state"] = self.tts["state"] = "normal"
        self.cancel["state"] = "disabled"

    def stop(self):
        if self.proc is not None:
            self.win.after_cancel(self.timer)
            self.proc.kill()
            self.proc.wait()
            self.reset()
            self.status["text"] = "已取消"

    def close(self):
        self.stop()
        self.win.destroy()


if __name__ == "__main__":
    root = tk.Tk()
    Desk(root)
    root.mainloop()
