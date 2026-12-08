// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Parakeet TDT 0.6B v3: fast captions in English and 24 other European
//! languages, with punctuation and capitals, every word timed.
//!
//! NVIDIA's model (CC BY 4.0; credited in THIRD_PARTY_NOTICES.md), as the
//! int8 ONNX export the k2-fsa project publishes: an encoder, a prediction
//! network ("decoder") and a joint network ("joiner"), and the SentencePiece
//! vocabulary as `tokens.txt`. Everything around the three graphs is ours:
//!
//! 1. **Features** ([`Mel`]): the model's own front end as its training
//!    config sets it - pre-emphasis 0.97, a 25 ms symmetric Hann window
//!    every 10 ms in a centred 512-point FFT, the power spectrum through
//!    128 Slaney mel filters, `ln(x + 2^-24)`, and each filter normalised
//!    over the clip to zero mean and unit deviation.
//! 2. **Encoder** on the platform's accelerator where it has one
//!    ([`concat_infer`]): 128 features every 10 ms in, 1024 every 80 ms out.
//! 3. **Greedy TDT decoding** ([`greedy_tdt`]): at each encoder frame the
//!    joint network gives the next token and how many frames to move on;
//!    a token moves the prediction network on, and blanks are skipped over
//!    without running it. The decoder and joiner are small and run a step
//!    at a time, on one CPU thread each, where dispatch costs least.
//! 4. **Words** ([`words_of`]): SentencePiece pieces joined on the
//!    word-start mark `▁`, each word timed from its first token's frame to
//!    its last token's frame plus that token's duration.
//!
//! Long speech is heard in windows of up to [`WINDOW`] seconds cut at the
//! quietest moment near each window's end, so a window never cuts a word
//! that a pause was there to take.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use concat_core::Halt;
use concat_host::AppDirs;
use concat_infer::ort::value::{Tensor, TensorRef};
use concat_infer::{Model, Options};
use realfft::RealFftPlanner;

use crate::DownloadProgress;
use crate::words::{Recogniser, Word};

/// The model's id, as Settings and a request name it.
pub const ID: &str = "parakeet-tdt-0.6b-v3";

/// The languages it hears, by the codes of [`crate::transcribe::LANGUAGES`]:
/// English and the 24 others its model card lists.
pub const LANGUAGES: &[&str] = &[
    "bg", "cs", "da", "de", "el", "en", "es", "et", "fi", "fr", "hr", "hu", "it", "lt", "lv", "mt",
    "nl", "pl", "pt", "ro", "ru", "sk", "sl", "sv", "uk",
];

/// Whether it hears `language`.
pub fn covers(language: &str) -> bool {
    LANGUAGES.contains(&language)
}

/// One file of the model, as the mirror and the table name it.
struct KnownModel {
    /// What the file is called on the mirror: the model's name and the
    /// file's own, so it never collides on the flat release.
    id: &'static str,
    /// What it is called on disk.
    local: &'static str,
    upstream: &'static str,
    bytes: u64,
    sha256: &'static str,
}

/// The k2-fsa export, pinned to the Hugging Face commit the digests were
/// taken at. Largest last, so a torn download costs the least.
const FILES: &[KnownModel] = &[
    KnownModel {
        id: "parakeet-tdt-0.6b-v3-int8-tokens.txt",
        local: "tokens.txt",
        upstream: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/ed5d745623472f97cfc2e6c2916ee248798fc5a8/tokens.txt",
        bytes: 93_939,
        sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    },
    KnownModel {
        id: "parakeet-tdt-0.6b-v3-int8-joiner.int8.onnx",
        local: "joiner.int8.onnx",
        upstream: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/ed5d745623472f97cfc2e6c2916ee248798fc5a8/joiner.int8.onnx",
        bytes: 6_355_277,
        sha256: "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98",
    },
    KnownModel {
        id: "parakeet-tdt-0.6b-v3-int8-decoder.int8.onnx",
        local: "decoder.int8.onnx",
        upstream: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/ed5d745623472f97cfc2e6c2916ee248798fc5a8/decoder.int8.onnx",
        bytes: 11_845_274,
        sha256: "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5",
    },
    KnownModel {
        id: "parakeet-tdt-0.6b-v3-int8-encoder.int8.onnx",
        local: "encoder.int8.onnx",
        upstream: "https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/ed5d745623472f97cfc2e6c2916ee248798fc5a8/encoder.int8.onnx",
        bytes: 652_282_294,
        sha256: "1afbe69c1ffdabee94755f42e4daf1d93549131a3da11356bda84fcef0f2c479",
    },
];

/// The whole model's size, for the settings row.
pub const BYTES: u64 = 93_939 + 6_355_277 + 11_845_274 + 652_282_294;

/// Where it lives: beside the whisper models, in a folder of its own.
pub fn folder(dirs: &AppDirs) -> PathBuf {
    dirs.data
        .join("whisper-models")
        .join("parakeet-tdt-0.6b-v3-int8")
}

/// Whether every file is on disk, whole.
pub fn installed(dirs: &AppDirs) -> bool {
    let dir = folder(dirs);
    FILES.iter().all(|file| {
        std::fs::metadata(dir.join(file.local)).is_ok_and(|meta| meta.len() == file.bytes)
    })
}

/// The first file's name and addresses, for a person who fetches it in
/// their browser; see [`crate::Transcriber::model_sources`].
pub fn sources() -> (String, Vec<String>) {
    let file = &FILES[FILES.len() - 1];
    (
        file.id.to_owned(),
        concat_host::models::sources(file.id, file.upstream),
    )
}

/// Fetches whatever of the model is not on disk yet, file by file, each to
/// a `.part` renamed when whole and checked, reporting the bytes of the
/// whole as one download. Blocks: run it on its own thread.
pub fn download(
    dirs: &AppDirs,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(DownloadProgress),
) -> Result<(), Halt> {
    concat_vision::runtime::ready()?;
    let dir = folder(dirs);
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let mut before: u64 = 0;
    for file in FILES {
        let target = dir.join(file.local);
        if std::fs::metadata(&target).is_ok_and(|meta| meta.len() == file.bytes) {
            before += file.bytes;
            continue;
        }
        let partial = dir.join(format!("{}.part", file.local));
        let so_far = before;
        crate::fetch_model(
            file.id,
            file.upstream,
            &partial,
            ID,
            file.bytes,
            file.sha256,
            cancel,
            &mut |report: DownloadProgress| {
                progress(DownloadProgress {
                    id: ID.to_owned(),
                    received: so_far + report.received.min(file.bytes),
                    total: BYTES,
                    unpacking: false,
                    done: false,
                });
            },
        )?;
        std::fs::rename(&partial, &target)
            .map_err(|error| format!("could not finish {}: {error}", target.display()))?;
        before += file.bytes;
        if cancel.load(Ordering::Relaxed) {
            return Err(Halt::Cancelled);
        }
    }
    progress(DownloadProgress {
        id: ID.to_owned(),
        received: BYTES,
        total: BYTES,
        unpacking: false,
        done: true,
    });
    Ok(())
}

/// Removes the model's files, closing it first where it is open.
pub fn delete(dirs: &AppDirs) -> Result<(), String> {
    let dir = folder(dirs);
    concat_infer::forget(&dir);
    std::fs::remove_dir_all(&dir)
        .map_err(|error| format!("could not remove {}: {error}", dir.display()))
}

// ── Features ─────────────────────────────────────────────────────────────

/// The rate it hears at.
const RATE: usize = 16_000;
/// Samples between feature frames: 10 ms.
const HOP: usize = 160;
/// Samples a frame's window covers: 25 ms.
const WINDOW_LEN: usize = 400;
/// The FFT's size.
const N_FFT: usize = 512;
/// Mel filters.
const MELS: usize = 128;
/// Feature frames per encoder frame.
const SUBSAMPLING: usize = 8;
/// Seconds per encoder frame.
const FRAME_SECONDS: f64 = (HOP * SUBSAMPLING) as f64 / RATE as f64;
/// Pre-emphasis.
const PREEMPHASIS: f32 = 0.97;
/// What the log is kept off zero by: `2^-24`.
const LOG_GUARD: f32 = 5.960_464_5e-8;

/// The mel front end, set up once.
pub struct Mel {
    /// The 400-point symmetric Hann window.
    window: Vec<f32>,
    /// Each filter as its first FFT bin and its weights from there.
    filters: Vec<(usize, Vec<f32>)>,
    fft: Arc<dyn realfft::RealToComplex<f32>>,
}

impl Default for Mel {
    fn default() -> Self {
        Self::new()
    }
}

impl Mel {
    /// The front end the model was trained with.
    pub fn new() -> Mel {
        let window = (0..WINDOW_LEN)
            .map(|i| {
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (WINDOW_LEN - 1) as f64).cos()
            })
            .map(|w| w as f32)
            .collect();
        Mel {
            window,
            filters: slaney_filters(RATE as f64, N_FFT, MELS),
            fft: RealFftPlanner::<f32>::new().plan_fft_forward(N_FFT),
        }
    }

    /// Features of `pcm` (16 kHz mono), `MELS` rows of `frames` each,
    /// row-major, and the count of frames.
    pub fn features(&self, pcm: &[f32]) -> (Vec<f32>, usize) {
        let frames = pcm.len() / HOP + 1;
        // Pre-emphasis over the whole signal.
        let mut emphasised = Vec::with_capacity(pcm.len());
        let mut previous = 0.0;
        for (index, &sample) in pcm.iter().enumerate() {
            let sample = if sample.is_finite() { sample } else { 0.0 };
            emphasised.push(if index == 0 {
                sample
            } else {
                sample - PREEMPHASIS * previous
            });
            previous = sample;
        }
        let mut out = vec![0.0f32; MELS * frames];
        let mut input = self.fft.make_input_vec();
        let mut spectrum = self.fft.make_output_vec();
        let mut scratch = self.fft.make_scratch_vec();
        let mut power = vec![0.0f32; N_FFT / 2 + 1];
        // The window sits in the middle of the FFT's frame, and the frame
        // is centred on its time: samples outside the signal are zero.
        let offset = (N_FFT - WINDOW_LEN) / 2;
        for frame in 0..frames {
            input.iter_mut().for_each(|x| *x = 0.0);
            let centre = (frame * HOP) as isize;
            for (k, &w) in self.window.iter().enumerate() {
                let at = centre - (N_FFT / 2) as isize + (offset + k) as isize;
                if at >= 0 && (at as usize) < emphasised.len() {
                    input[offset + k] = emphasised[at as usize] * w;
                }
            }
            if self
                .fft
                .process_with_scratch(&mut input, &mut spectrum, &mut scratch)
                .is_err()
            {
                continue;
            }
            for (p, c) in power.iter_mut().zip(&spectrum) {
                *p = c.re * c.re + c.im * c.im;
            }
            for (mel, (first, weights)) in self.filters.iter().enumerate() {
                let energy: f32 = weights
                    .iter()
                    .zip(&power[*first..])
                    .map(|(w, p)| w * p)
                    .sum();
                out[mel * frames + frame] = (energy + LOG_GUARD).ln();
            }
        }
        normalise_per_feature(&mut out, frames);
        (out, frames)
    }
}

/// Each row of `features` (`frames` long) to zero mean and unit deviation:
/// the deviation the unbiased way, with `1e-5` added, as the model's front
/// end does it.
fn normalise_per_feature(features: &mut [f32], frames: usize) {
    if frames == 0 {
        return;
    }
    for row in features.chunks_mut(frames) {
        let mean = row.iter().map(|&x| f64::from(x)).sum::<f64>() / frames as f64;
        let variance = if frames > 1 {
            row.iter()
                .map(|&x| (f64::from(x) - mean).powi(2))
                .sum::<f64>()
                / (frames - 1) as f64
        } else {
            0.0
        };
        let scale = 1.0 / (variance.sqrt() + 1e-5);
        for x in row {
            *x = ((f64::from(*x) - mean) * scale) as f32;
        }
    }
}

/// Hertz to mel on the Slaney scale: linear to 1 kHz, logarithmic above.
fn hz_to_mel(hz: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4f64.ln() / 27.0;
    if hz >= MIN_LOG_HZ {
        min_log_mel + (hz / MIN_LOG_HZ).ln() / logstep
    } else {
        hz / F_SP
    }
}

fn mel_to_hz(mel: f64) -> f64 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    let min_log_mel = MIN_LOG_HZ / F_SP;
    let logstep = 6.4f64.ln() / 27.0;
    if mel >= min_log_mel {
        MIN_LOG_HZ * (logstep * (mel - min_log_mel)).exp()
    } else {
        mel * F_SP
    }
}

/// `mels` triangular filters from 0 Hz to half of `rate` over an `n_fft`
/// spectrum, evenly spaced in Slaney mels and each scaled to unit area
/// ("slaney" normalisation). Each is kept as its first non-zero bin and its
/// weights from there.
fn slaney_filters(rate: f64, n_fft: usize, mels: usize) -> Vec<(usize, Vec<f32>)> {
    let bins = n_fft / 2 + 1;
    let top = hz_to_mel(rate / 2.0);
    let points: Vec<f64> = (0..mels + 2)
        .map(|i| mel_to_hz(top * i as f64 / (mels + 1) as f64))
        .collect();
    (0..mels)
        .map(|m| {
            let (low, centre, high) = (points[m], points[m + 1], points[m + 2]);
            let norm = 2.0 / (high - low);
            let weights: Vec<f64> = (0..bins)
                .map(|k| {
                    let hz = k as f64 * rate / n_fft as f64;
                    let rising = (hz - low) / (centre - low);
                    let falling = (high - hz) / (high - centre);
                    rising.min(falling).max(0.0) * norm
                })
                .collect();
            let first = weights.iter().position(|&w| w > 0.0).unwrap_or(0);
            let last = weights.iter().rposition(|&w| w > 0.0).unwrap_or(first);
            (
                first,
                weights[first..=last].iter().map(|&w| w as f32).collect(),
            )
        })
        .collect()
}

// ── Decoding ─────────────────────────────────────────────────────────────

/// One token heard: its id, the encoder frame it was heard at, the frames
/// the joint network said it lasts, and its log probability.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Token {
    /// Its id in the vocabulary.
    pub id: usize,
    /// The encoder frame it was heard at.
    pub frame: usize,
    /// Frames it lasts, as the duration head said.
    pub duration: usize,
    /// Its log probability.
    pub log_prob: f32,
}

/// The two small networks greedy decoding steps through.
pub trait Transducer {
    /// The state the prediction network starts from.
    type State: Clone;
    /// The starting state.
    fn start(&self) -> Self::State;
    /// The prediction network's output after `token`, and its next state.
    fn predict(
        &mut self,
        token: usize,
        state: &Self::State,
    ) -> Result<(Vec<f32>, Self::State), String>;
    /// The joint network's logits for an encoder frame and a prediction:
    /// the vocabulary's, blank last, then the duration head's.
    fn joint(&mut self, frame: &[f32], prediction: &[f32]) -> Result<Vec<f32>, String>;
}

/// Most tokens heard at one encoder frame before it is moved past.
const MAX_SYMBOLS_PER_FRAME: usize = 10;

fn argmax(values: &[f32]) -> usize {
    values
        .iter()
        .enumerate()
        .fold((0, f32::NEG_INFINITY), |best, (index, &value)| {
            if value > best.1 { (index, value) } else { best }
        })
        .0
}

fn log_softmax_at(values: &[f32], index: usize) -> f32 {
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f32 = values.iter().map(|&v| (v - max).exp()).sum();
    values[index] - max - sum.ln()
}

/// Greedy TDT decoding of `frames` (`count` encoder frames of `dim` each,
/// row-major). `vocab` is the vocabulary's size with the blank last, and
/// `durations` what each duration logit means in frames. At each frame
/// the best token is taken, and the frame is moved on by the best duration;
/// a token moves the prediction network on, a blank does not. A blank with
/// no duration, and a frame that has given [`MAX_SYMBOLS_PER_FRAME`]
/// tokens, move on one frame, so the loop always ends.
pub fn greedy_tdt<T: Transducer>(
    net: &mut T,
    frames: &[f32],
    count: usize,
    dim: usize,
    vocab: usize,
    durations: &[usize],
    cancel: &AtomicBool,
) -> Result<Vec<Token>, Halt> {
    let blank = vocab - 1;
    let mut state = net.start();
    let (mut prediction, mut next_state) = net.predict(blank, &state)?;
    let mut out = Vec::new();
    let mut t = 0;
    let mut this_frame = 0;
    while t < count {
        if cancel.load(Ordering::Relaxed) {
            return Err(Halt::Cancelled);
        }
        let logits = net.joint(&frames[t * dim..(t + 1) * dim], &prediction)?;
        if logits.len() < vocab + durations.len() {
            return Err(format!(
                "the joint network gave {} logits for {vocab} tokens and {} durations",
                logits.len(),
                durations.len()
            )
            .into());
        }
        let (tokens, lengths) = logits.split_at(vocab);
        let token = argmax(tokens);
        let mut skip = durations[argmax(&lengths[..durations.len()])];
        if token != blank {
            out.push(Token {
                id: token,
                frame: t,
                duration: skip,
                log_prob: log_softmax_at(tokens, token),
            });
            state = next_state;
            (prediction, next_state) = net.predict(token, &state)?;
            this_frame += 1;
        }
        if (token == blank && skip == 0) || this_frame >= MAX_SYMBOLS_PER_FRAME {
            skip = skip.max(1);
        }
        if skip > 0 {
            this_frame = 0;
        }
        t += skip;
    }
    Ok(out)
}

/// The SentencePiece mark that starts a word.
const WORD_START: char = '\u{2581}';

/// Whether a piece is one of the vocabulary's own marks - `<unk>`,
/// `<|nospeech|>`, `<pad>`, a byte - and not text.
fn special(piece: &str) -> bool {
    piece.len() > 2 && piece.starts_with('<') && piece.ends_with('>')
}

/// The words `tokens` spell, timed: pieces joined on [`WORD_START`], each
/// word from its first token's frame to its last token's frame plus that
/// token's duration (one frame at least), and never past the next word's
/// start. A frame is timed at its middle: a token heard in a frame was
/// said somewhere in its 80 ms, and timed at the frame's start every word
/// came up early - by 75 ms against read speech whose every word's time
/// was known. A word's confidence is the geometric mean of its tokens'
/// probabilities. `offset` is added to every time.
pub fn words_of(tokens: &[Token], vocab: &[String], offset: f64) -> Vec<Word> {
    struct Building {
        text: String,
        first: usize,
        last: usize,
        log_prob: f32,
        count: usize,
    }
    let mut built: Vec<Building> = Vec::new();
    for token in tokens {
        let Some(piece) = vocab.get(token.id) else {
            continue;
        };
        if special(piece) {
            continue;
        }
        let starts = piece.starts_with(WORD_START);
        let text = piece.trim_start_matches(WORD_START);
        let end = token.frame + token.duration.max(1);
        match built.last_mut() {
            Some(word) if !starts => {
                word.text.push_str(text);
                word.last = word.last.max(end);
                word.log_prob += token.log_prob;
                word.count += 1;
            }
            _ => built.push(Building {
                text: text.to_owned(),
                first: token.frame,
                last: end,
                log_prob: token.log_prob,
                count: 1,
            }),
        }
    }
    built.retain(|word| !word.text.trim().is_empty());
    let starts: Vec<usize> = built.iter().map(|word| word.first).collect();
    built
        .into_iter()
        .enumerate()
        .map(|(index, word)| {
            let mut last = word.last;
            if let Some(&next) = starts.get(index + 1) {
                last = last.min(next.max(word.first + 1));
            }
            Word {
                start: offset + (word.first as f64 + 0.5) * FRAME_SECONDS,
                end: offset + (last as f64 + 0.5) * FRAME_SECONDS,
                text: word.text.trim().to_owned(),
                confidence: (word.log_prob / word.count as f32).exp().clamp(0.0, 1.0),
                keyword: false,
            }
        })
        .collect()
}

// ── Windows ──────────────────────────────────────────────────────────────

/// The longest stretch the encoder hears at once, in seconds. Its
/// attention spans the whole window, so a window's cost grows faster than
/// its length; thirty seconds is a few sentences of context and a report
/// to the progress bar every few seconds of work.
pub const WINDOW: f64 = 30.0;
/// How far back from a window's end its cut is looked for.
const CUT_SEARCH: f64 = 8.0;

/// Where `pcm` is cut into windows of at most [`WINDOW`] seconds: each cut
/// at the quietest 20 ms in the last [`CUT_SEARCH`] seconds before the
/// window would end. Sample offsets, starting with 0 and ending with the
/// length.
pub fn cuts(pcm: &[f32]) -> Vec<usize> {
    let most = (WINDOW * RATE as f64) as usize;
    let search = (CUT_SEARCH * RATE as f64) as usize;
    let step = RATE / 50;
    let mut out = vec![0];
    let mut at = 0;
    while pcm.len() - at > most {
        let end = at + most;
        let from = end.saturating_sub(search).max(at + step);
        let quietest = (from..end.saturating_sub(step))
            .step_by(step)
            .min_by(|&a, &b| {
                let energy =
                    |start: usize| -> f32 { pcm[start..start + step].iter().map(|s| s * s).sum() };
                energy(a).total_cmp(&energy(b))
            })
            .map_or(end, |start| start + step / 2);
        out.push(quietest);
        at = quietest;
    }
    out.push(pcm.len());
    out
}

// ── The recogniser ───────────────────────────────────────────────────────

/// The three networks and the vocabulary, open.
pub struct Parakeet {
    encoder: concat_infer::Shared,
    nets: Nets,
    vocab: Vec<String>,
    mel: Mel,
}

/// The prediction and joint networks, with the names their inputs go by.
struct Nets {
    decoder: concat_infer::Shared,
    joiner: concat_infer::Shared,
    /// Layers and width of the prediction network's LSTM state.
    layers: usize,
    hidden: usize,
}

fn lock(model: &concat_infer::Shared) -> Result<std::sync::MutexGuard<'_, Model>, String> {
    model
        .lock()
        .map_err(|_| "captions: the model is poisoned".to_owned())
}

impl Transducer for Nets {
    /// The LSTM's two states, `[layers, 1, hidden]` each.
    type State = (Vec<f32>, Vec<f32>);

    fn start(&self) -> Self::State {
        let zeros = vec![0.0; self.layers * self.hidden];
        (zeros.clone(), zeros)
    }

    fn predict(
        &mut self,
        token: usize,
        state: &Self::State,
    ) -> Result<(Vec<f32>, Self::State), String> {
        let shape = [self.layers, 1, self.hidden];
        lock(&self.decoder)?.run(|session| {
            let fail = |error: concat_infer::ort::Error| format!("captions: prediction: {error}");
            // The token, its length, and the LSTM's two states, in the
            // order the graph takes them.
            let outputs = session
                .run(concat_infer::ort::inputs![
                    Tensor::from_array(([1usize, 1], vec![token as i32])).map_err(fail)?,
                    Tensor::from_array(([1usize], vec![1i32])).map_err(fail)?,
                    TensorRef::from_array_view((shape, state.0.as_slice())).map_err(fail)?,
                    TensorRef::from_array_view((shape, state.1.as_slice())).map_err(fail)?,
                ])
                .map_err(fail)?;
            let take = |index: usize| -> Result<Vec<f32>, String> {
                Ok(outputs[index]
                    .try_extract_tensor::<f32>()
                    .map_err(fail)?
                    .1
                    .to_vec())
            };
            // outputs, its length, and the two states.
            Ok((take(0)?, (take(2)?, take(3)?)))
        })
    }

    fn joint(&mut self, frame: &[f32], prediction: &[f32]) -> Result<Vec<f32>, String> {
        lock(&self.joiner)?.run(|session| {
            let fail = |error: concat_infer::ort::Error| format!("captions: joint: {error}");
            let outputs = session
                .run(concat_infer::ort::inputs![
                    TensorRef::from_array_view(([1usize, frame.len(), 1], frame)).map_err(fail)?,
                    TensorRef::from_array_view(([1usize, prediction.len(), 1], prediction))
                        .map_err(fail)?,
                ])
                .map_err(fail)?;
            Ok(outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(fail)?
                .1
                .to_vec())
        })
    }
}

/// What the joint network's duration head means: frames to move on by.
const DURATIONS: [usize; 5] = [0, 1, 2, 3, 4];

impl Parakeet {
    /// Opens the model from its folder, or finds it open from an earlier
    /// run in this process. `loading` is told when the networks are really
    /// being read in, which takes seconds.
    pub fn open(dirs: &AppDirs, loading: &mut dyn FnMut()) -> Result<Parakeet, String> {
        let dir = folder(dirs);
        if !installed(dirs) {
            return Err("the fast captions model is not downloaded - see Settings".into());
        }
        let vocab = read_vocab(&dir.join("tokens.txt"))?;
        let mut told = false;
        let mut once = || {
            if !told {
                told = true;
                loading();
            }
        };
        let encoder = concat_infer::cached(&dir.join("encoder.int8.onnx"), ENCODER, &mut once)?;
        let decoder = concat_infer::cached(&dir.join("decoder.int8.onnx"), STEP, &mut once)?;
        let joiner = concat_infer::cached(&dir.join("joiner.int8.onnx"), STEP, &mut once)?;
        let (layers, hidden) = {
            let model = lock(&encoder)?;
            let metadata = model
                .session()
                .metadata()
                .map_err(|error| format!("captions: the model's metadata: {error}"))?;
            let read = |key: &str, default: usize| {
                metadata
                    .custom(key)
                    .and_then(|value| value.trim().parse().ok())
                    .unwrap_or(default)
            };
            (read("pred_rnn_layers", 2), read("pred_hidden", 640))
        };
        Ok(Parakeet {
            encoder,
            nets: Nets {
                decoder,
                joiner,
                layers,
                hidden,
            },
            vocab,
            mel: Mel::new(),
        })
    }

    /// The encoder's frames for one window: `(frames, count, dim)`.
    fn encode(&mut self, pcm: &[f32]) -> Result<(Vec<f32>, usize, usize), String> {
        let (features, count) = self.mel.features(pcm);
        let (dims, data) = lock(&self.encoder)?.run(|session| {
            let fail = |error: concat_infer::ort::Error| format!("captions: encoder: {error}");
            let outputs = session
                .run(concat_infer::ort::inputs![
                    TensorRef::from_array_view(([1usize, MELS, count], features.as_slice()))
                        .map_err(fail)?,
                    Tensor::from_array(([1usize], vec![count as i64])).map_err(fail)?,
                ])
                .map_err(fail)?;
            let (shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(fail)?;
            let length = outputs[1]
                .try_extract_tensor::<i64>()
                .map(|(_, length)| length.first().copied().unwrap_or(0))
                .unwrap_or(i64::MAX);
            let dims: Vec<usize> = shape.iter().map(|&d| d.max(0) as usize).collect();
            let mut dims = dims;
            if dims.len() == 3 {
                dims[2] = dims[2].min(length.max(0) as usize);
            }
            Ok((dims, data.to_vec()))
        })?;
        let [_, dim, count] = dims[..] else {
            return Err(format!("captions: the encoder answered in shape {dims:?}"));
        };
        // `[1, dim, frames]` to a frame at a time. The stride is the
        // tensor's own frame count, which `count` may be under.
        let stride = data.len() / dim.max(1);
        let mut frames = vec![0.0; dim * count];
        for t in 0..count {
            for d in 0..dim {
                frames[t * dim + d] = data[d * stride + t];
            }
        }
        Ok((frames, count, dim))
    }
}

/// Seconds of silence laid after each window: the last word's frames need
/// something after them for the decoder to move past them.
const TAIL_PAD: f64 = 0.5;

impl Recogniser for Parakeet {
    fn recognise(
        &mut self,
        pcm16k: &[f32],
        _language: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f64),
    ) -> Result<Vec<Word>, Halt> {
        let cuts = cuts(pcm16k);
        let mut words = Vec::new();
        let pad = vec![0.0f32; (TAIL_PAD * RATE as f64) as usize];
        for pair in cuts.windows(2) {
            if cancel.load(Ordering::Relaxed) {
                return Err(Halt::Cancelled);
            }
            let (from, to) = (pair[0], pair[1]);
            let mut window = Vec::with_capacity(to - from + pad.len());
            window.extend_from_slice(&pcm16k[from..to]);
            window.extend_from_slice(&pad);
            let (frames, count, dim) = self.encode(&window)?;
            let tokens = greedy_tdt(
                &mut self.nets,
                &frames,
                count,
                dim,
                self.vocab.len(),
                &DURATIONS,
                cancel,
            )?;
            let offset = from as f64 / RATE as f64;
            let end = to as f64 / RATE as f64;
            words.extend(
                words_of(&tokens, &self.vocab, offset)
                    .into_iter()
                    .map(|mut word| {
                        // Nothing heard in the padding is past the window.
                        word.end = word.end.min(end);
                        word.start = word.start.min(word.end);
                        word
                    }),
            );
            progress(end);
        }
        Ok(words)
    }
}

/// The encoder on DirectML where the runtime has it, and on the CPU
/// elsewhere. CoreML cannot take this graph: its sequence length is free
/// and its matrix products are int8 (`MatMulInteger`), and Apple's
/// compiler refused it ("unbounded dimension", "invalid tensor rank") -
/// measured on an M-series Mac, the attempt cost a second of every open
/// before the CPU took it anyway, where it hears a minute of speech in
/// about a second and a half.
const ENCODER: Options = Options {
    accelerate: cfg!(target_os = "windows"),
    threads: None,
};
/// The prediction and joint networks: one step at a time, on one thread.
const STEP: Options = Options::cpu(1);

/// `tokens.txt`: a piece and its id per line, the blank last.
fn read_vocab(path: &Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let mut vocab: Vec<String> = Vec::new();
    for line in text.lines() {
        let Some((piece, id)) = line.rsplit_once(' ') else {
            continue;
        };
        let Ok(id) = id.trim().parse::<usize>() else {
            continue;
        };
        if vocab.len() <= id {
            vocab.resize(id + 1, String::new());
        }
        vocab[id] = piece.to_owned();
    }
    if vocab.last().is_none_or(|blank| blank != "<blk>") {
        return Err(format!("{} does not end with the blank", path.display()));
    }
    Ok(vocab)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slaney_mels_round_trip_and_bend_at_a_kilohertz() {
        for hz in [0.0, 300.0, 999.0, 1000.0, 4000.0, 8000.0] {
            assert!((mel_to_hz(hz_to_mel(hz)) - hz).abs() < 1e-6, "{hz}");
        }
        assert!((hz_to_mel(1000.0) - 15.0).abs() < 1e-9);
    }

    #[test]
    fn filters_cover_the_band_with_unit_area() {
        let filters = slaney_filters(16_000.0, 512, 128);
        assert_eq!(filters.len(), 128);
        // Every filter has weight somewhere, and they march up the band.
        let mut last = 0;
        for (first, weights) in &filters {
            assert!(weights.iter().any(|&w| w > 0.0));
            assert!(*first >= last);
            last = *first;
        }
        // Slaney's normalisation: the weights times the bin width sum to
        // about one at the top of the band, where filters span many bins.
        let (_, top) = &filters[127];
        let area: f32 = top.iter().sum::<f32>() * 16_000.0 / 512.0;
        assert!((area - 1.0).abs() < 0.1, "{area}");
    }

    #[test]
    fn features_are_normalised_per_filter() {
        let pcm: Vec<f32> = (0..16_000)
            .map(|i| (i as f32 * 0.07).sin() * 0.3 + ((i * 7919) % 13) as f32 * 0.001)
            .collect();
        let (features, frames) = Mel::new().features(&pcm);
        assert_eq!(frames, 101);
        assert_eq!(features.len(), MELS * frames);
        for row in features.chunks(frames) {
            let mean: f32 = row.iter().sum::<f32>() / frames as f32;
            assert!(mean.abs() < 1e-3, "{mean}");
            assert!(row.iter().all(|x| x.is_finite()));
        }
    }

    /// A transducer whose logits are a script: at frame `t`, the joint
    /// network answers token `script[t].0` with duration index
    /// `script[t].1`, whatever the prediction - except that once a frame's
    /// token has been emitted, the next look at the same frame answers
    /// blank, as a real network does when it has said what was there.
    struct Scripted {
        script: Vec<(usize, usize)>,
        vocab: usize,
        /// Predictions made, which tokens moved the network on.
        predicted: Vec<usize>,
        said_at: Option<usize>,
    }

    impl Transducer for Scripted {
        type State = usize;
        fn start(&self) -> usize {
            0
        }
        fn predict(&mut self, token: usize, state: &usize) -> Result<(Vec<f32>, usize), String> {
            self.predicted.push(token);
            Ok((vec![token as f32], state + 1))
        }
        fn joint(&mut self, frame: &[f32], _prediction: &[f32]) -> Result<Vec<f32>, String> {
            let t = frame[0] as usize;
            let (mut token, duration) = self.script[t];
            if self.said_at == Some(t) {
                token = self.vocab - 1;
            } else if token != self.vocab - 1 {
                self.said_at = Some(t);
            }
            let mut logits = vec![0.0; self.vocab + DURATIONS.len()];
            logits[token] = 5.0;
            logits[self.vocab + duration] = 5.0;
            Ok(logits)
        }
    }

    #[test]
    fn greedy_tdt_follows_tokens_and_durations() {
        // Vocabulary of four, blank = 3. Frame 0: token 1, stay (duration
        // 0) - the same frame then answers blank with duration 0, which
        // must move on one. Frame 1: blank, skip two. Frame 3: token 2,
        // move one. Frame 4: blank, move four - past the end.
        let script = vec![(1, 0), (3, 2), (0, 1), (2, 1), (3, 4)];
        let mut net = Scripted {
            script,
            vocab: 4,
            predicted: Vec::new(),
            said_at: None,
        };
        let frames: Vec<f32> = (0..5).map(|t| t as f32).collect();
        let tokens = greedy_tdt(
            &mut net,
            &frames,
            5,
            1,
            4,
            &DURATIONS,
            &AtomicBool::new(false),
        )
        .unwrap();
        let heard: Vec<(usize, usize, usize)> =
            tokens.iter().map(|t| (t.id, t.frame, t.duration)).collect();
        // Frame 2 is skipped over: its token 0 is never heard.
        assert_eq!(heard, [(1, 0, 0), (2, 3, 1)]);
        // The network starts on blank and moves on once per token.
        assert_eq!(net.predicted, [3, 1, 2]);
        assert!(tokens.iter().all(|t| t.log_prob < 0.0 && t.log_prob > -1.0));
    }

    #[test]
    fn greedy_tdt_cannot_loop_on_one_frame() {
        // A network that answers a token with no duration forever.
        struct Stuck;
        impl Transducer for Stuck {
            type State = ();
            fn start(&self) {}
            fn predict(&mut self, _: usize, _: &()) -> Result<(Vec<f32>, ()), String> {
                Ok((vec![0.0], ()))
            }
            fn joint(&mut self, _: &[f32], _: &[f32]) -> Result<Vec<f32>, String> {
                Ok(vec![5.0, 0.0, 5.0, 0.0, 0.0, 0.0, 0.0])
            }
        }
        let tokens = greedy_tdt(
            &mut Stuck,
            &[0.0; 3],
            3,
            1,
            2,
            &DURATIONS,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(tokens.len(), 3 * MAX_SYMBOLS_PER_FRAME);
    }

    #[test]
    fn subwords_join_on_the_word_start_mark() {
        let vocab: Vec<String> = ["<unk>", "▁Hel", "lo", ",", "▁wor", "ld", ".", "▁", "<blk>"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let token = |id, frame, duration| Token {
            id,
            frame,
            duration,
            log_prob: -0.1,
        };
        let tokens = [
            token(1, 2, 1),
            token(2, 3, 1),
            token(3, 4, 0),
            token(0, 5, 1), // <unk>: not text
            token(4, 10, 2),
            token(5, 12, 1),
            token(6, 13, 2),
        ];
        let words = words_of(&tokens, &vocab, 1.0);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Hello,", "world."]);
        assert!((words[0].start - (1.0 + 2.5 * 0.08)).abs() < 1e-9);
        // The comma lasts no frames: the word ends a frame after it began.
        assert!((words[0].end - (1.0 + 5.5 * 0.08)).abs() < 1e-9);
        assert!((words[1].start - (1.0 + 10.5 * 0.08)).abs() < 1e-9);
        assert!((words[1].end - (1.0 + 15.5 * 0.08)).abs() < 1e-9);
        assert!((words[0].confidence - (-0.1f32).exp()).abs() < 1e-6);
    }

    #[test]
    fn a_word_never_ends_after_the_next_begins() {
        let vocab: Vec<String> = ["▁a", "▁b", "<blk>"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let tokens = [
            Token {
                id: 0,
                frame: 0,
                duration: 4,
                log_prob: 0.0,
            },
            Token {
                id: 1,
                frame: 2,
                duration: 1,
                log_prob: 0.0,
            },
        ];
        let words = words_of(&tokens, &vocab, 0.0);
        assert!(words[0].end <= words[1].start);
    }

    #[test]
    fn long_sound_is_cut_at_its_quiet_moments() {
        // 70 s of tone with a silent 100 ms at 25 s and 50 s.
        let mut pcm: Vec<f32> = (0..70 * RATE).map(|i| (i as f32 * 0.05).sin()).collect();
        for gap in [25, 50] {
            for s in &mut pcm[gap * RATE..gap * RATE + RATE / 10] {
                *s = 0.0;
            }
        }
        let cut = cuts(&pcm);
        assert_eq!(cut.first(), Some(&0));
        assert_eq!(cut.last(), Some(&pcm.len()));
        for pair in cut.windows(2) {
            assert!(pair[1] - pair[0] <= (WINDOW * RATE as f64) as usize);
        }
        let near = |cut: usize, second: usize| cut.abs_diff(second * RATE) < RATE / 10;
        assert!(near(cut[1], 25), "{cut:?}");
        assert!(near(cut[2], 50), "{cut:?}");
        assert_eq!(cuts(&pcm[..RATE]), [0, RATE]);
    }

    /// The real model on English speech, when it is installed:
    /// `cargo test -p concat-speech --features parakeet --release --
    /// --ignored parakeet_hears --nocapture`. CONCAT_PARAKEET_CLIP names a
    /// sound file to hear; without it, macOS's own voice says a sentence.
    #[test]
    #[ignore]
    fn parakeet_hears_english() {
        let dirs = AppDirs::locate().expect("app folders");
        if !installed(&dirs) {
            eprintln!("skipped: the model is not installed");
            return;
        }
        let clip = std::env::var("CONCAT_PARAKEET_CLIP").ok();
        let path = clip.clone().unwrap_or_else(|| {
            let path = std::env::temp_dir().join("concat-parakeet-test.aiff");
            let said = std::process::Command::new("say")
                .arg("-o")
                .arg(&path)
                .arg("The quick brown fox jumps over the lazy dog. Captions should be fast.")
                .status()
                .expect("macOS's say");
            assert!(said.success());
            path.to_string_lossy().into_owned()
        });
        let pcm = crate::transcribe::read_16k(&path, 0.0, None, None).expect("decode");
        let started = std::time::Instant::now();
        let mut parakeet = Parakeet::open(&dirs, &mut || {}).expect("open");
        let opened = started.elapsed();
        let started = std::time::Instant::now();
        let words = parakeet
            .recognise(&pcm, None, &AtomicBool::new(false), &mut |_| {})
            .expect("recognise");
        let heard = started.elapsed();
        let text: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        eprintln!(
            "{:.1} s of sound, opened in {:.2} s, heard in {:.2} s on {}: {}",
            pcm.len() as f64 / RATE as f64,
            opened.as_secs_f64(),
            heard.as_secs_f64(),
            lock(&parakeet.encoder).unwrap().provider(),
            text.join(" ")
        );
        for word in words.iter().take(40) {
            eprintln!(
                "  {:6.2} {:6.2} {:.2} {}",
                word.start, word.end, word.confidence, word.text
            );
        }
        if clip.is_none() {
            let lower = text.join(" ").to_lowercase();
            assert!(lower.contains("quick brown fox"), "{lower}");
        }
        assert!(words.windows(2).all(|w| w[0].start <= w[1].start));
    }
}
