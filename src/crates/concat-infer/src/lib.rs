// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! One place a model is opened for inference.
//!
//! Every network Concat runs on ONNX Runtime wants the same four things:
//!
//! - **The machine's accelerator ahead of its CPU.** DirectML on Windows,
//!   CoreML on a Mac, NNAPI on Android, and the CPU provider behind each,
//!   which runs whatever the accelerator does not take.
//! - **A fallback that is taken and said.** A provider that will not
//!   register, will not compile the graph, or fails a run is dropped for
//!   the CPU, once, and the log says which and why - so a report shows the
//!   path its run took, and the person gets their result either way.
//! - **Threads sized to the machine**, two hardware threads left to the
//!   window, playback and the decoders (#388).
//! - **A loaded model kept.** Opening a large graph takes seconds; a second
//!   run in the same process finds it open ([`cached`]).
//!
//! The session itself is ONNX Runtime's, handed to the caller in
//! [`Model::run`]: what each model's tensors mean lives beside the model.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub use ort;
use ort::session::Session;

/// Where a model runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    /// Apple's CoreML: the GPU and the Neural Engine.
    CoreMl,
    /// Microsoft's DirectML: any Direct3D 12 GPU.
    DirectMl,
    /// Android's NNAPI.
    Nnapi,
    /// ONNX Runtime's own CPU kernels.
    Cpu,
}

impl std::fmt::Display for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Provider::CoreMl => "CoreML",
            Provider::DirectMl => "DirectML",
            Provider::Nnapi => "NNAPI",
            Provider::Cpu => "CPU",
        })
    }
}

/// How a model wants to be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Options {
    /// Try the platform's accelerator first. Off for a small network run a
    /// step at a time, where a GPU's dispatch costs more than the
    /// arithmetic: a transducer's decoder and joiner, say.
    pub accelerate: bool,
    /// Intra-op threads; `None` is [`threads`].
    pub threads: Option<usize>,
}

impl Options {
    /// The accelerator if there is one, every thread [`threads`] allows.
    pub const ACCELERATED: Options = Options {
        accelerate: true,
        threads: None,
    };

    /// The CPU alone, on `threads`.
    pub const fn cpu(threads: usize) -> Options {
        Options {
            accelerate: false,
            threads: Some(threads),
        }
    }
}

/// Threads a model's work is spread over: every hardware thread but two,
/// which are left to the window, playback and the decoders - on every one
/// of a four-core machine's eight, a run starved them and the preview
/// stuttered (#388). At least one, and no more than sixteen: past that a
/// single run's matrix products stop getting faster.
pub fn threads() -> usize {
    std::thread::available_parallelism()
        .map(|count| count.get().saturating_sub(2).clamp(1, 16))
        .unwrap_or(4)
}

/// The accelerator this build and this runtime can offer, if any. A
/// provider the runtime was not built with is not asked for at all: the
/// Windows bundle links Microsoft's CPU build, and asking that one for
/// DirectML crashed the second session a process opened (#399).
pub fn accelerator() -> Option<Provider> {
    static ANSWER: OnceLock<Option<Provider>> = OnceLock::new();
    *ANSWER.get_or_init(|| {
        if concat_vision::runtime::ready().is_err() {
            return None;
        }
        // Drawing in software keeps every GPU out of a desktop's app, the
        // models' too: the device that hung or killed a launch is the one
        // the accelerator runs on. A phone's safe start means OpenGL ES
        // for the pictures, not this, and keeps its accelerator.
        if !cfg!(target_os = "android")
            && std::env::var("CONCAT_GPU").is_ok_and(|v| v.trim().eq_ignore_ascii_case("software"))
        {
            log::info!("infer: Concat draws in software; models run on the CPU");
            return None;
        }
        let found = platform_accelerator();
        match found {
            Some(provider) => log::info!("infer: the runtime offers {provider}"),
            None => log::info!("infer: no accelerator in this runtime; models run on the CPU"),
        }
        found
    })
}

#[cfg(target_vendor = "apple")]
fn platform_accelerator() -> Option<Provider> {
    use ort::ep::ExecutionProvider;
    ort::ep::CoreML::default()
        .is_available()
        .unwrap_or(false)
        .then_some(Provider::CoreMl)
}

#[cfg(target_os = "windows")]
fn platform_accelerator() -> Option<Provider> {
    use ort::ep::ExecutionProvider;
    ort::ep::DirectML::default()
        .is_available()
        .unwrap_or(false)
        .then_some(Provider::DirectMl)
}

#[cfg(target_os = "android")]
fn platform_accelerator() -> Option<Provider> {
    use ort::ep::ExecutionProvider;
    ort::ep::NNAPI::default()
        .is_available()
        .unwrap_or(false)
        .then_some(Provider::Nnapi)
}

#[cfg(not(any(target_vendor = "apple", target_os = "windows", target_os = "android")))]
fn platform_accelerator() -> Option<Provider> {
    None
}

/// The provider's registration, made to fail loudly so the fallback is
/// ours to take and to log rather than ort's to take quietly.
fn dispatch(provider: Provider) -> Option<ort::ep::ExecutionProviderDispatch> {
    match provider {
        #[cfg(target_vendor = "apple")]
        Provider::CoreMl => {
            use ort::ep::coreml::{ComputeUnits, ModelFormat};
            Some(
                ort::ep::CoreML::default()
                    .with_model_format(ModelFormat::MLProgram)
                    .with_compute_units(ComputeUnits::All)
                    .build()
                    .error_on_failure(),
            )
        }
        #[cfg(target_os = "windows")]
        Provider::DirectMl => Some(ort::ep::DirectML::default().build().error_on_failure()),
        #[cfg(target_os = "android")]
        Provider::Nnapi => Some(ort::ep::NNAPI::default().build().error_on_failure()),
        _ => None,
    }
}

/// A model, open and ready to run.
pub struct Model {
    session: Session,
    provider: Provider,
    path: PathBuf,
    threads: usize,
}

impl Model {
    /// Opens the model at `path`: on the platform's accelerator when
    /// `options` asks for one and the runtime has it, on the CPU when it
    /// does not or when the accelerator will not take the graph - which is
    /// logged, with why.
    pub fn open(path: &Path, options: Options) -> Result<Model, String> {
        concat_vision::runtime::ready()?;
        let threads = options.threads.unwrap_or_else(threads).max(1);
        if options.accelerate
            && let Some(provider) = accelerator()
        {
            match session(path, Some(provider), threads) {
                Ok(session) => {
                    log::info!(
                        "infer: {} on {provider}, {threads} thread(s)",
                        file_name(path)
                    );
                    return Ok(Model {
                        session,
                        provider,
                        path: path.to_owned(),
                        threads,
                    });
                }
                Err(why) => log::warn!(
                    "infer: {} would not open on {provider}, so it runs on the CPU: {why}",
                    file_name(path)
                ),
            }
        }
        let session = session(path, None, threads)?;
        log::info!("infer: {} on the CPU, {threads} thread(s)", file_name(path));
        Ok(Model {
            session,
            provider: Provider::Cpu,
            path: path.to_owned(),
            threads,
        })
    }

    /// Where it runs.
    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// The session, for reading its inputs, outputs and metadata.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Runs `work` on the session. When it fails on an accelerator, the
    /// model is opened again on the CPU, the fallback logged, and `work`
    /// run once more there: a driver that compiles a graph and then fails
    /// it costs the run a second's reload, not its result.
    pub fn run<T>(
        &mut self,
        mut work: impl FnMut(&mut Session) -> Result<T, String>,
    ) -> Result<T, String> {
        match work(&mut self.session) {
            Ok(done) => Ok(done),
            Err(why) if self.provider != Provider::Cpu => {
                log::warn!(
                    "infer: {} failed on {}, so it runs on the CPU from here: {why}",
                    file_name(&self.path),
                    self.provider
                );
                self.session = session(&self.path, None, self.threads)?;
                self.provider = Provider::Cpu;
                work(&mut self.session)
            }
            Err(why) => Err(why),
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn session(path: &Path, provider: Option<Provider>, threads: usize) -> Result<Session, String> {
    let fail = |error: &dyn std::fmt::Display| format!("{}: {error}", file_name(path));
    let mut builder = Session::builder().map_err(|error| fail(&error))?;
    let mut providers: Vec<ort::ep::ExecutionProviderDispatch> = Vec::new();
    if let Some(accelerated) = provider.and_then(dispatch) {
        providers.push(accelerated);
    }
    providers.push(ort::ep::CPU::default().build());
    builder = builder
        .with_execution_providers(providers)
        .map_err(|error| fail(&error))?
        .with_intra_threads(threads)
        .map_err(|error| fail(&error))?
        .with_inter_threads(1)
        .map_err(|error| fail(&error))?;
    builder.commit_from_file(path).map_err(|error| fail(&error))
}

/// A model kept open between runs, shared by whoever asks for it.
pub type Shared = Arc<Mutex<Model>>;

/// Models open in this process, by file and options.
fn open_models() -> &'static Mutex<HashMap<(PathBuf, Options), Shared>> {
    static OPEN: OnceLock<Mutex<HashMap<(PathBuf, Options), Shared>>> = OnceLock::new();
    OPEN.get_or_init(Default::default)
}

/// The model at `path`, opened the first time it is asked for and kept
/// open after: a second run in the same process loads nothing. `loaded`
/// is told when this call is the one that opens it.
pub fn cached(path: &Path, options: Options, loaded: &mut dyn FnMut()) -> Result<Shared, String> {
    let key = (path.to_owned(), options);
    if let Some(model) = open_models()
        .lock()
        .map_err(|_| "infer: the model table is poisoned".to_owned())?
        .get(&key)
    {
        return Ok(Arc::clone(model));
    }
    loaded();
    // Opened outside the lock: a large graph takes seconds, and another
    // model may be wanted meanwhile. Two first asks for one model open it
    // twice and keep one.
    let model = Arc::new(Mutex::new(Model::open(path, options)?));
    let mut table = open_models()
        .lock()
        .map_err(|_| "infer: the model table is poisoned".to_owned())?;
    Ok(Arc::clone(table.entry(key).or_insert(model)))
}

/// Whether the model at `path` is open, under any options.
pub fn is_cached(path: &Path) -> bool {
    open_models()
        .lock()
        .is_ok_and(|table| table.keys().any(|(open, _)| open == path))
}

/// Closes every open model whose file is under `folder` - before the
/// files are deleted, say. A run holding one keeps it until it is done.
pub fn forget(folder: &Path) {
    if let Ok(mut table) = open_models().lock() {
        table.retain(|(path, _), _| !path.starts_with(folder));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_leave_room_and_stay_in_bounds() {
        let threads = threads();
        assert!((1..=16).contains(&threads));
    }

    #[test]
    fn a_missing_model_is_an_error_not_a_panic() {
        let error = Model::open(Path::new("/nonexistent/model.onnx"), Options::cpu(1))
            .err()
            .expect("no such file");
        assert!(error.contains("model.onnx"), "{error}");
    }
}
