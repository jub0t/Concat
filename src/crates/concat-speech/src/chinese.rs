// SPDX-License-Identifier: AGPL-3.0-or-later
//! Optional local Qwen workers. Only the launcher sets the trusted install root.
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

fn installation(kind: &str) -> Option<(PathBuf, PathBuf)> {
    let root = PathBuf::from(std::env::var_os("CONCAT_ZH_HOME")?);
    let script = root.join("worker.py");
    let python = root.join(format!(".{kind}")).join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    });
    (root.is_absolute()
        && script.is_file()
        && python.is_file()
        && root.join(format!(".{kind}/ready")).is_file())
    .then_some((python, script))
}

pub(crate) fn ready(kind: &str) -> bool {
    installation(kind).is_some()
}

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
        kind: &str,
        request: serde_json::Value,
        cancel: &AtomicBool,
        progress: &mut impl FnMut(JobStage),
    ) -> Result<T, Halt> {
        let (python, script) =
            installation(kind).ok_or("请先运行中文组件安装程序，再用中文增强启动器打开 Concat")?;
        fs::write(self.0.join("request.json"), request.to_string()).map_err(io_error)?;
        progress(JobStage::Loading);
        let mut cmd = Command::new(python);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .arg("-I")
            .arg(script)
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
    job.run("asr", json!({}), cancel, progress)
}

pub(crate) fn speak(
    file: &Path,
    voice: i32,
    text: &str,
    speed: f32,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(JobStage),
) -> Result<SpeakResult, Halt> {
    let job = Job::new(file.parent().ok_or("无效音频目录")?)?;
    let duration: f64 = job.run(
        "tts",
        json!({"voice":voice,"text":text,"speed":speed}),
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
