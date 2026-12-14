// SPDX-License-Identifier: AGPL-3.0-or-later
//! Optional local Qwen workers. Scripts ship alongside the editor. Models live in app data.
//! No project, media file or RPC request supplies an executable or script path.
use crate::{JobStage, transcribe::Segment, tts::SpeakResult};
use concat_core::Halt;
use serde_json::json;
use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};

/// Stable model identifier for Mandarin captions.
pub const ASR: &str = "qwen3-asr-zh";
/// Stable model identifier for Mandarin narration.
pub const TTS: &str = "qwen3-tts-zh";
pub(crate) const VOICES: &[(i32, &str)] = &[
    (5100, "zf_温柔讲述 · Serena"),
    (5101, "zm_纪录片 · 福叔"),
    (5102, "zf_明快口播 · Vivian"),
    (5103, "zm_京味闲谈 · Dylan"),
    (5104, "zm_川味闲谈 · Eric"),
];

fn bundle() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join("speech-zh");
    (cfg!(windows)
        && ["worker.py", "install.py", "python/python.exe"]
            .iter()
            .all(|part| dir.join(part).is_file()))
    .then_some(dir)
}

pub(crate) fn available() -> bool {
    bundle().is_some()
}

fn location(data: &Path, kind: &str) -> PathBuf {
    data.join("speech-zh").join(kind)
}

pub(crate) fn ready(data: &Path, kind: &str) -> bool {
    let dir = location(data, kind);
    available() && dir.join("env/Scripts/python.exe").is_file() && dir.join("ready").is_file()
}

pub(crate) fn remove(data: &Path, kind: &str) -> Result<(), String> {
    let dir = location(data, kind);
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("无法删除中文模型：{e}"))?;
    }
    Ok(())
}

fn python(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.args(["-I", "-X", "utf8"]).stdin(Stdio::null());
    cmd
}

pub(crate) fn download(
    data: &Path,
    kind: &str,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(crate::DownloadProgress),
) -> Result<(), Halt> {
    let dir = bundle().ok_or("请安装完整的 Concat Personal Windows 版")?;
    let dest = location(data, kind);
    if ready(data, kind) {
        return Ok(());
    }
    let job = Job::new(data)?;
    let (id, total) = if kind == "asr" {
        (ASR, ASR_BYTES)
    } else {
        (TTS, TTS_BYTES)
    };
    let log = job.0.join("install.log");
    let out = fs::File::create(&log).map_err(io_error)?;
    let mut child = python(&dir.join("python/python.exe"))
        .arg(dir.join("install.py"))
        .arg(kind)
        .arg(&dest)
        .arg(&job.0)
        .stdout(out.try_clone().map_err(io_error)?)
        .stderr(out)
        .spawn()
        .map_err(io_error)?;
    let mut stopping = false;
    loop {
        if cancel.load(Ordering::Relaxed) && !stopping {
            fs::write(job.0.join("cancel"), b"").map_err(io_error)?;
            stopping = true;
        }
        let status = child.try_wait().map_err(io_error)?;
        let bytes = fs::read_to_string(job.0.join("bytes"))
            .ok()
            .and_then(|s| s.parse::<u64>().ok());
        let done = status.is_some_and(|s| s.success()) && ready(data, kind);
        progress(crate::DownloadProgress {
            id: id.into(),
            received: if done {
                total
            } else {
                bytes.unwrap_or(0).min(total - 1)
            },
            total,
            unpacking: bytes.is_none() && !done,
            done,
        });
        if status.is_some() {
            if stopping {
                return Err(Halt::Cancelled);
            }
            if done {
                return Ok(());
            }
            let message = fs::read_to_string(log).unwrap_or_default();
            return Err(format!(
                "中文模型安装失败：{}",
                message.lines().last().unwrap_or("请检查网络和磁盘空间")
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(450));
    }
}

pub(crate) const ASR_BYTES: u64 = 6_534_000_000;
pub(crate) const TTS_BYTES: u64 = 4_516_000_000;

struct Job(PathBuf);
impl Drop for Job {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn io_error(e: std::io::Error) -> Halt {
    Halt::Failed(format!("中文语音任务失败：{e}"))
}

impl Job {
    fn new(parent: &Path) -> Result<Self, Halt> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(parent).map_err(io_error)?;
        loop {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!(".concat-zh-{}-{n}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(io_error(e)),
            }
        }
    }

    fn run<T: serde::de::DeserializeOwned>(
        &self,
        data: &Path,
        kind: &str,
        request: serde_json::Value,
        cancel: &AtomicBool,
        progress: &mut impl FnMut(JobStage),
    ) -> Result<T, Halt> {
        let dir = bundle()
            .filter(|_| ready(data, kind))
            .ok_or("请先在设置中下载中文模型")?;
        let dest = location(data, kind);
        fs::write(self.0.join("request.json"), request.to_string()).map_err(io_error)?;
        progress(JobStage::Loading);
        let mut child = python(&dest.join("env/Scripts/python.exe"))
            .env("CONCAT_ZH_DATA", &dest)
            .arg(dir.join("worker.py"))
            .arg(kind)
            .arg(&self.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(self.0.join("log")).map_err(io_error)?)
            .spawn()
            .map_err(io_error)?;
        let mut last = -1.0;
        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Halt::Cancelled);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => (),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io_error(e));
                }
            }
            if let Ok(raw) = fs::read_to_string(self.0.join("progress"))
                && let Ok(done) = raw.parse::<f32>()
                && done > last
                && done <= 1.0
            {
                progress(JobStage::Working {
                    done,
                    next: (done + 0.05).min(1.0),
                });
                last = done;
            }
            std::thread::sleep(Duration::from_millis(150));
        };
        if !status.success() {
            let log = fs::read_to_string(self.0.join("log")).unwrap_or_default();
            return Err(format!(
                "中文语音进程 {status}：{}",
                log.lines().last().unwrap_or("请检查模型及内存")
            )
            .into());
        }
        serde_json::from_slice(&fs::read(self.0.join("result.json")).map_err(io_error)?)
            .map_err(|e| Halt::Failed(format!("中文语音结果无效：{e}")))
    }
}

pub(crate) fn transcribe(
    data: &Path,
    samples: &[f32],
    context: &str,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(JobStage),
) -> Result<Vec<Segment>, Halt> {
    let job = Job::new(data)?;
    {
        let mut file = BufWriter::new(fs::File::create(job.0.join("audio.f32")).map_err(io_error)?);
        for block in samples.chunks(16000) {
            if cancel.load(Ordering::Relaxed) {
                return Err(Halt::Cancelled);
            }
            for sample in block {
                file.write_all(&sample.to_le_bytes()).map_err(io_error)?;
            }
        }
        file.flush().map_err(io_error)?;
    }
    job.run(data, "asr", json!({"context":context}), cancel, progress)
}

pub(crate) fn speak(
    data: &Path,
    file: &Path,
    request: &crate::tts::SpeakRequest,
    text: &str,
    speed: f32,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(JobStage),
) -> Result<SpeakResult, Halt> {
    let job = Job::new(file.parent().ok_or("无效音频目录")?)?;
    let duration: f64 = job.run(
        data,
        "tts",
        json!({"style":request.mandarin_style,"voice":request.voice,"text":text,"speed":speed}),
        cancel,
        progress,
    )?;
    let wav = job.0.join("voice.wav");
    if duration <= 0.0 || fs::metadata(&wav).map_err(io_error)?.len() <= 44 {
        return Err("合成结果为空".into());
    }
    fs::rename(wav, file).map_err(io_error)?;
    Ok(SpeakResult {
        path: file.to_string_lossy().into_owned(),
        duration,
    })
}
