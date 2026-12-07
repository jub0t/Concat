# Building and launching Concat on Windows

Windows is one of Concat's shipping targets - `build-app.yml` builds, stages and
packages it, and `ci.yml` runs its tests there - so the way from a clean machine
to a running window has to be walked and written down while it is fresh. This
page is that record: what it takes to take one real Windows 11 machine from
nothing to a running editor, in the order it was done, with what went wrong on
the way, and what is still unverified. Every version and timing below is what
those runs produced on 2026-12-06, not what the build is expected to take.

The build itself is the one `.github/workflows/build-app.yml` runs on a Windows
runner, at the profile `src/README.md` recommends for trying changes (`quick`),
not the shipping `app` profile. The installers come from that workflow's `app`
job, described in "CI: the Windows matrix in `build-app.yml`".

```
cargo check --profile quick -p concat
cargo build --profile quick -p concat
src\target\quick\concat.exe
```

Two boundaries up front:

- Everything below was measured on a *development* build (`--profile quick`),
  which does not copy FFmpeg's DLLs beside the program. A packaged bundle does;
  see "FFmpeg's DLLs come from PATH".
- The machine has no ONNX model, so nothing on this page transcribes speech.
  The material is FFmpeg's own test pattern carrying a Chinese read-aloud, and
  an edited project made of it - a trim, a Chinese title, a real
  effect - has been exported and measured (see "An export of an edited
  project"). What is still unproven is listed under "Not verified".

## Sources and provenance

This page is one document merged from two records of the same machine, written
in parallel on 2026-12-06 by two sessions. Neither is a draft of the other: they
cover different ground, and where they measured the same thing both
measurements are reproduced below, each attributed to the record it came from.

| Record | Who wrote it | What it contributed |
| --- | --- | --- |
| A | The session that ran the build and the launches, in the checkout | The structure and voice of this page; the environment script and the PATH-precedence comment in it; rustup's truncated component downloads and the cache-seeding repair; the stale `CARGO_HOME\bin` shims and the rollback that followed; the `cc-rs` flake in `concat-stretch`; `--smoke` and the four launch checks with their log lines; the `0xC0000135` launch failure; Windows PowerShell 5.1's missing `ArgumentList` and `Kill(bool)` |
| B | The session that read the same day's logs and trees, without re-running anything | The toolchain and dependency tables with URLs and sha256 digests; the five helper scripts kept outside the repository; the measured product with its size in bytes and its log with timestamps; how ONNX Runtime resolves at load time and the three-call ABI probe; the FFmpeg-on-PATH failure and the `build-env.ps1` precedence bug behind it; the further pits; `build-app.yml`'s Windows matrix, step by step; how the record was produced; the unverified list |

Every measurement in both records was taken in one checkout, on the machine
tabulated below, by the run described in "How this page was produced". Record A
was written in that checkout; record B was written from its logs and trees
without repeating any of the runs. So this is a merge, not a revision: both
numbers survive wherever they differ, each labelled with the record it came
from, and neither was averaged, summed or preferred for being newer.

### Where the two records diverge

| What | Record A | Record B |
| --- | --- | --- |
| Visual Studio | Community 2026 18.4 (Insiders) | 2026 18.3.11505.172, at `D:\Programs\VisualStudio` |
| FFmpeg DLLs | six named by `dumpbin /dependents`: `avcodec-62`, `avformat-62`, `avutil-60`, `avfilter-11`, `swscale-9`, `swresample-6` | seven: `avutil-60`, `avcodec-62`, `avformat-62`, `avfilter-11`, `swscale-9`, `swresample-6` and their siblings |
| Start-up to first frame | `start done in 1.02 s · the window is up` | `12:30:30.388 INFO start done in 1.49 s · the window is up` |
| Window lifetime | alive after 40 s, then killed by hand | alive 16.9 s, then closed with `CloseMainWindow` |
| Effect pipelines | `104 pipelines ready in 1.07 s` | 104 ready in 1.75 s |
| rustup | 1.28.2 at the start, self-updated to 1.29.3 on the way | 1.29.3 (edbc831ce 2026-11-02) |
| Product | `concat.exe` 226.5 MB | 237 464 064 bytes (226.46 MB) — the same file |
| `check` / `build` | `4m 02s` / `1m 12s` | `4m 02s` / `1m 12s` — the same two runs |

The timing and product rows agree, so those numbers appear once in the body. The
start-up, lifetime and pipeline rows describe two different launches of that one
binary, and both stay. Where a *count* differs — FFmpeg's DLLs — the body states
both and then acts on the stricter reading.

One note on what is *not* in the table: `cargo check` (4m 02s), `cargo build`
(1m 12s) and the product (226.5 MB = 237 464 064 bytes) were judged to be the
**same two runs** seen from both records — both sessions shared the one checkout
`D:\code\concat` and the one target directory, so there was only ever one check
and one build on the day. They are therefore not a divergence and are listed
apart from it; a reader who counts rows should not read their absence as an
omission.

## The machine

| | |
|---|---|
| Windows | 11 Pro 25H2, 10.0.26200 (build 26200.9711) |
| CPU | AMD Ryzen 5 9600X, 6 cores / 12 threads, SSE4.2 · AVX · AVX2 · FMA · BMI2 · F16C · AVX-512F |
| Memory | 31.10 GB (31.1 GB as record A rounded it) |
| GPU | NVIDIA GeForce RTX 5060 Ti, Direct3D 12, driver 32.0.16.1088 |
| Visual Studio | 2026, Insiders channel, at `D:\Programs\VisualStudio` (18.4 and 18.3.11505.172 both recorded, see above) |
| MSVC toolsets | 14.50.35717 (used) and 14.44.35207 (also installed) |
| Windows SDK | 10.0.26100.0 |
| CMake | 4.2.1 at `C:\Program Files\CMake\bin\cmake.exe`, which knows the `Visual Studio 18 2026` generator |
| rustup | 1.29.3 (edbc831ce 2026-11-02) |
| `RUSTUP_HOME` | `D:\DevCache\rust\rustup` |
| `CARGO_HOME` | `D:\DevCache\rust\cargo` |
| Toolchain | 1.95.0, pinned by `src/rust-toolchain.toml`: `rustc 1.95.0 (59807616e 2026-04-14)`, `cargo 1.95.0 (f2d3ce0bd 2026-03-21)` |
| Components | `rustc`, `rust-std`, `cargo`, `rustfmt`, `clippy` (x86_64-pc-windows-msvc) |
| Profile | `quick` (`src/Cargo.toml`: opt-level 1, LTO off, 16 codegen units, incremental) |
| Build tree | `D:\code\concat`; dependencies unpacked in `D:\concat-deps`, outside the repository |

Every path below is what that machine had: the checkout at `D:\code\concat`,
the dependencies unpacked in `D:\concat-deps` outside it, and the toolchain
caches under `D:\DevCache`. They are left as they were read - a record that
renames the paths it measured stops being a record - and only the account's own
folders appear as `%LOCALAPPDATA%` and `%USERPROFILE%`, which is the same path
with the name left out.

The pinned toolchain is selected by the directory, not by the shell: `rustc
--version` at the repository root answers with whatever the default toolchain is
(1.90.0 here), while the same command under `src\` answers 1.95.0. Check it the
way the build sees it:

```powershell
cd D:\code\concat\src
rustc --version                      # rustc 1.95.0 (59807616e 2026-04-14)
rustup show active-toolchain         # 1.95.0-x86_64-pc-windows-msvc (overridden by ...\src\rust-toolchain.toml)
rustup component list --installed --toolchain 1.95.0
```

## What the build needs, and where it came from

`src/README.md` names the requirements: the FFmpeg 7+ development libraries,
cmake and a C++ toolchain for whisper.cpp, and Skia, which Slint fetches
prebuilt at build time. `build-app.yml` adds the rest for Windows: LLVM for
bindgen (libclang) and ONNX Runtime, plus the Vulkan SDK for the `variants`
whisper build — which a `quick` build does not turn on, so no Vulkan SDK was
installed here.

The three that are downloaded come from `scripts/ci/deps.lock`, which is the
single source of truth: CI and this machine read the same file, and each file is
pinned to one URL and the sha256 of its bytes. They were fetched with that
digest checked — the digests below were re-checked against the files on disk and
match — and unpacked under `D:\concat-deps`, outside the repository, which the
build does not need to touch.

| What | Version | Source and sha256 | Unpacked to | Variables |
| --- | --- | --- | --- | --- |
| `llvm-win64` | LLVM 21.1.0 | `https://github.com/llvm/llvm-project/releases/download/llvmorg-21.1.0/LLVM-21.1.0-win64.exe`, `e751be8019b7500b100456c915b4b3c339d8d88b81b3aad49796d39f700e7ef3` | `D:\concat-deps\llvm` (silent install: `LLVM-21.1.0-win64.exe /S /D=D:\concat-deps\llvm`) | `LIBCLANG_PATH=D:\concat-deps\llvm\bin`; the same folder on `PATH` |
| `ffmpeg-win64` | FFmpeg n8.1.3-9-g29e619e767 (BtbN, LGPL shared, autobuild 2026-09-30) | `https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-09-30-13-08/ffmpeg-n8.1.3-9-g29e619e767-win64-lgpl-shared-8.1.zip`, `3e47bda1607740550141e37c0e49d1e5182b34699f15adfd137ee266d346811a` | `D:\concat-deps\ffmpeg` (`include`, `lib`, and the DLLs in `bin`) | `FFMPEG_DIR=D:\concat-deps\ffmpeg`; `D:\concat-deps\ffmpeg\bin` on `PATH` |
| `onnxruntime-nuget` | ONNX Runtime 1.28.0 (`microsoft.ml.onnxruntime`), `win-x64` | `https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.28.0/microsoft.ml.onnxruntime.1.28.0.nupkg`, `769d1d3ea8ab6cd69f737c9dd4d4462aa4ad0ccfa106eaf506efc40d7bead5db` | `D:\concat-deps\onnxruntime-win-x64-1.28.0` (`lib`, `include`) | `ORT_LIB_LOCATION=...\lib`, `ORT_PREFER_DYNAMIC_LINK=1`, `ORT_DIR=D:\concat-deps\onnxruntime-win-x64-1.28.0` |

ONNX Runtime is unpacked the way `scripts/ci/onnxruntime.sh` lays it out: only
`runtimes/win-x64/native/*` and `build/native/include/*` out of the NuGet
package, as `lib` and `include`. That `onnxruntime.lib` + `include` +
`onnxruntime.dll` layout is what `ort-sys` reads when `ORT_LIB_LOCATION` is set.

Skia is not on that list: `skia-bindings` downloads its own prebuilt archive
(`skia-binaries-...-x86_64-pc-windows-msvc-d3d-ganesh-gl-jpegd-jpege-pdf.tar.gz`)
into the build script's cache. `SKIA_BINARIES_URL` is not needed on this
machine; it exists for a mirror.

`vulkan-sdk-win64` (LunarG 1.4.309.0) is in `deps.lock` for CI only: CI builds
whisper's Vulkan backend (`matrix.ggml: variants`, `GGML_VULKAN=ON`). With no
Vulkan SDK installed here, this development build has no Vulkan backend and
nothing exercised `ggml-vulkan.dll`.

The repository's own toolchain comes from `src/rust-toolchain.toml` (1.95.0,
with `rustfmt` and `clippy`). Nothing else has to be installed first: the
Windows SDK and MSVC are part of Visual Studio, and the rest is Cargo.

## The environment

Everything the build reads, in one place. Save it as a script and dot-source it
in the shell that runs cargo; the variables are the ones `build-app.yml` sets,
plus two this machine's build needed and the workflow gets elsewhere
(`CARGO_BUILD_JOBS`, and CMake's folder on `PATH`). The ordering matters only in
that the FFmpeg and LLVM folders come before anything else on the path.

```powershell
$root = 'D:\concat-deps'

# MSVC's own environment: cl, link, the Windows SDK's headers and libraries,
# and the include paths cmake's Visual Studio generator needs. Taken from
# vcvars64.bat, which is where a Visual Studio installation keeps them.
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vcvars = & $vswhere -latest -products * -find 'VC\Auxiliary\Build\vcvars64.bat' | Select-Object -First 1
foreach ($line in (& cmd.exe /c "`"$vcvars`" >nul 2>&1 && set")) {
    if ($line -match '^([^=]+)=(.*)$') { Set-Item -Path "env:$($matches[1])" -Value $matches[2] }
}

$env:FFMPEG_DIR = "$root\ffmpeg"                      # headers and import libraries for concat-media
$env:LIBCLANG_PATH = "$root\llvm\bin"                # bindgen, for whisper-rs-sys
$ort = "$root\onnxruntime-win-x64-1.28.0"
$env:ORT_LIB_LOCATION = "$ort\lib"
$env:ORT_PREFER_DYNAMIC_LINK = '1'
$env:ORT_DIR = $ort

# Four folders ahead of everything vcvars set. `@(...) -join ';' + ';' +
# $env:PATH` is NOT the way to write this: `+` binds tighter than `-join`,
# so the inherited path becomes the separator and the result is one
# enormous entry no DLL answers to. Join once, at the end.
$env:PATH = (@(
    "$root\llvm\bin",
    "$root\ffmpeg\bin",
    "$ort\lib",
    'C:\Program Files\CMake\bin'
) + ($env:PATH -split ';' | Where-Object { $_ })) -join ';'

$env:CARGO_BUILD_JOBS = '8'                          # twelve threads; ten rustc processes push this box into swap
```

Then, in `src\`:

```
cargo check --profile quick -p concat
cargo build --profile quick -p concat
```

### The helper scripts that wrap this

Record B carried the same environment as five scripts in `D:\concat-deps` — the
PowerShell counterparts of `scripts/ci/fetch.sh` plus the Windows steps of
`build-app.yml`. They are not committed, but they are the reason the versions
above cannot drift from CI's: `fetch-deps.ps1` parses
`D:\code\concat\scripts\ci\deps.lock` out of the checkout.

| Script | What it does |
| --- | --- |
| `fetch-deps.ps1` | Parses `deps.lock`, downloads `llvm-win64`, `ffmpeg-win64` and `onnxruntime-nuget` with `curl.exe`, verifies each sha256, and refuses a mismatch. Re-running is a no-op for files already correct. |
| `setup-deps.ps1` | Installs LLVM silently into `D:\concat-deps\llvm`, unpacks the FFmpeg zip to `D:\concat-deps\ffmpeg`, and lays ONNX Runtime out as `...\onnxruntime-win-x64-1.28.0\{lib,include}` from the `.nupkg`. Idempotent. |
| `build-env.ps1` | Dot-sourced, not run. Loads MSVC's environment by running `vcvars64.bat` (found through `vswhere`) and importing every variable it sets, then sets `FFMPEG_DIR`, `LIBCLANG_PATH`, the three `ORT_*` variables, prepends LLVM/FFmpeg/ORT/CMake to `PATH`, and sets `CARGO_BUILD_JOBS=8`. Prints what it found. |
| `cargo-run.ps1` | `cargo-run.ps1 check [-Package concat]` or `build`. Dot-sources `build-env.ps1`, runs the cargo command through a generated `.cmd` with `cd /d D:\code\concat\src`, redirects both streams to `D:\concat-deps\<step>-<package>.log`, follows that log to the console, and exits with cargo's own code. `check` adds `--jobs 8`. |
| `smoke.ps1` | Starts `target\quick\concat.exe`, waits for the "window is up" line in the newest log, reports the loaded modules and their paths, the window title, lifetime and how it closed, then confirms no `concat` process is left. `-Mode asleft` reproduces the broken-PATH failure, `-Mode fixed` repairs `PATH` first, `-Mode ffmpeg-only` puts only FFmpeg's `bin` on `PATH`. |

## What it measured

| Step | Result |
| --- | --- |
| `cargo check --profile quick -p concat` (with `--jobs 8` in B's run) | `Finished quick profile [optimized] target(s) in 4m 02s`, no errors (`D:\concat-deps\check-concat.log` in B's run), to a `target\` that already held the dependencies |
| `cargo build --profile quick -p concat` (with `--jobs 8` in B's run) | `Finished quick profile [optimized] target(s) in 1m 12s` (`D:\concat-deps\build-concat.log` in B's run) |
| `src\target\quick\concat.exe` | 226.5 MB, 237 464 064 bytes, 2026-12-06 20:28:03; an unoptimised window crate (`quick` builds `concat` itself at `opt-level = 0`) |
| `src\target\` | 17.4 GB after both |

A fully cold build was not timed: the first `check` attempt died in a native
build script after three minutes (see "A `cc-rs` flake in `concat-stretch`") and
the second run reused everything it had already compiled. So the cold-start
cost here is unmeasured: the numbers below are a warm tree.

The build covered the whole dependency chain `concat` pulls in - `concat-host`,
`concat-speech`, `concat-infer`, `concat-media`, `concat-render`,
`concat-server`, `concat-mcp`, `concat-api` - with warnings only (Slint's
deprecated `viewport-height` and one unused component; see "Slint warnings are
normal noise").

### The window

The **criterion is a log line, not process liveness** — a GUI process can stay
alive with a dead window, and it can exit instantly with no output at all. Two
launches of the same `quick` binary are the ones whose log carries that line:

```
12:30:30.388 INFO  start      done in 1.49 s · the window is up  [concat, main]
```

Record A's launch reported the same fact with less of the line:
`start done in 1.02 s · the window is up`, `smoke ok`.

Record B's launch, `-Mode ffmpeg-only`, is the one with the details:

- a `Concat` window with pid 37280, title `Concat`, alive 16.9 s, closed with
  `CloseMainWindow`, no leftover process, empty stdout and stderr;
- 110 modules loaded; `onnxruntime.dll` from
  `D:\code\concat\src\target\quick\onnxruntime.dll`, `avcodec-62.dll` from
  `D:\concat-deps\ffmpeg\bin\avcodec-62.dll`;
- the log ended `run ended cleanly after 17.0 s`.

Log file: `%LOCALAPPDATA%\app.concat.editor\logs\concat-20261206-123028.log`.
Its first lines name the build and the machine, which is why the version can be
quoted rather than assumed:

```
12:30:28.899 INFO  build      Concat 0.2.13 · windows-x86_64 · commit local · optimised build  [concat_host::logs, main]
12:30:28.899 INFO  system     Windows 11 Pro 25H2 (build 26200.9711)  [concat_host::logs, main]
12:30:28.899 INFO  cpu        AMD Ryzen 5 9600X 6-Core Processor · 12 threads · has sse4.2 avx avx2 fma bmi2 f16c avx512f  [concat_host::logs, main]
```

The log also shows the GPU path (`Direct3D 12`, 15.67 GB local budget), the job
pool (11 of 12 cores), the effect pipelines (104 ready in 1.75 s) and the export
capability probe (`can write H.264, HEVC, AV1, ProRes 4444, VP9 alpha`), so a
start-up on Windows exercises the renderer, the media stack and the effect
registry, not just Slint.

Two more runs framed it: with `PATH` exactly as the broken `build-env.ps1` left
it, the process died before any log line (see "FFmpeg's DLLs come from PATH"),
and with both FFmpeg and ORT on `PATH` the window came up in 2.24 s.

## Checking that it runs

Record A's run checks, all from the environment above, with
`ffmpeg\bin` on the path (without it the program never reaches `main`; the
failure is in "FFmpeg's DLLs come from PATH"):

```
concat.exe --version      -> concat 0.2.13                                       exit 0
concat.exe --smoke        -> start done in 1.02 s, the window is up; smoke ok     exit 0
concat.exe                -> alive after 40 s, main window title "Concat"        (killed)
concat.exe --whisper-cpu  -> whisper runs on AMD Ryzen 5 9600X 6-Core Processor  exit 0
concat.exe --schema       -> the API contract as JSON                            exit 0
concat.exe --smoke-export <clip> -> a 2 s film written, 64720 bytes              exit 0
```

`--smoke` is the one that answers "does the window come up": it runs the
start-up through the first frame and then leaves, so it can be judged by an exit
code. The log it wrote (`%LOCALAPPDATA%\app.concat.editor\logs\concat-*.log`)
says what it did:

```
INFO  gpu     NVIDIA GeForce RTX 5060 Ti · discrete · Direct3D 12 · driver 32.0.16.1088
INFO  start   done in 1.02 s · the window is up
INFO  smoke   ok
INFO  log     run ended cleanly after 1.02 s
```

Started with no arguments, the window stayed up: after 40 s the process was
still there, answering (`Responding: True`), with the title `Concat`, 406 MB
and 75 threads; its log recorded `the window drew and ran 3.00 s more` and
`104 pipelines ready in 1.07 s`. Killing it is recorded by the next run as
`did not end cleanly` - that line is the kill, not a crash.

Expect one warning in every run: `fontdb: Failed to load a font face 0 from
'C:\WINDOWS\Fonts\mstmc.ttf' cause malformed font`. It comes from a font
Windows ships; nothing in the window is drawn with it and it does not fail
the run.

`--smoke-export` goes past start-up to a finished file: it makes a project of
the fixture clip (`src/crates/concat-media/fixtures/picture-starts-late.mov`),
takes it through the Export sheet's own messages and writes the result. Run on
this machine with that clip, it exited 0 in 7.2 s and ended `run ended
cleanly`, having said:

```
INFO  export  1920x1080 24.000 fps · h264 · 8000 kbps · 1 clips
INFO  export  encoding with h264_nvenc (hardware)
INFO  export  drawing on NVIDIA GeForce RTX 5060 Ti (DiscreteGpu, Dx12)
INFO  export  done in 1.72 s · 48 frames at 27.9 fps
INFO  smoke   export finished in 2.6 s · .../Untitled project.mp4 · 64720 bytes
```

`ffprobe` on what it wrote agrees: h264 1920x1080, 48 frames, 2.000 s, aac
1.920 s. So the whole chain runs here - software h264 decode, D3D12
compositing on the card, NVENC for the encode and Media Foundation's AAC
(`aac_mf`) for the sound. The file landed in
`%USERPROFILE%\OneDrive\Desktop\Concat\Untitled project\`, which is where a
new project defaults to on this machine: the desktop is redirected into
OneDrive, and the app asks Windows for the known folder instead of assuming
`%USERPROFILE%\Desktop`.

### An export of an edited project

This covers one gap the page would otherwise leave open: the export of a
timeline that has been *edited*. It writes no fixture and needs no model. A
driver script kept outside the repository - it is a few hundred lines of
PowerShell and would be a second repository's worth of review on its own - did
this in about 16 s: build a
20 s carrier with FFmpeg's `testsrc2` at 640x360, 30 fps and a 20.000 s, 16 kHz
mono read-aloud as its sound, encoded with `libopenh264` because this machine's
LGPL FFmpeg build has no `libx264`; make a project at the same frame and place
the clip; then make three edits to the timeline through the API
(`concat-cli api`, JSON-RPC on stdin), which is what a reader can repeat by
hand:

- `edit.apply` `trimClip` on the clip's tail, `-2` s, so 20.000 s becomes 18.000 s;
- `edit.apply` `addTextClip` from 0 s for 18 s: a Chinese title, 编辑导出实测,
  white with a black stroke, 0.16 of the frame high;
- `edit.apply` `updateClip`, `videoEffects` = `concat.vignette` with
  `strength: 100` - an id taken from `catalogue.list`, which names 47 packages of
  kind `effect`, and one of its knobs pushed to its end stop so the change cannot
  be invisible.

That one timeline is then exported three times, from the same project, with the
effect taken off and then the title taken off, so each pair of files differs in
exactly one thing: **full** (title + effect), **titled** (title only) and
**plain** (the control the criterion asks for). `export.run` is waited on until
`export.done`; the full export is what gets measured.

| | |
| --- | --- |
| The full export | 4 059 465 bytes, 18.000 s, 540 frames, 640x360, h264 Main, `yuv420p`, aac 48 kHz stereo, 1 804 206 bps |
| sha256 | `2dbf075d3f2530d1cd01055f5fcbf8882b2e1c47ebfbad8eaa5418ccd2317a19` |
| Its length against the project | the document's own timeline is 18.000 s (the furthest clip end), ffprobe says 18.000000 s, one frame is 0.0333 s |
| The same export, twice in one run | byte for byte identical: same 4 059 465 bytes, same sha256 |
| The same run, repeated into another folder | the carrier and the export carry the same sha256 as the first run, so the chain from FFmpeg's filter to NVENC repeats exactly |
| The log's account of it | `export done in 1.55 s · 540 frames at 347.9 fps · sound mixed alongside the picture in 174 ms`, `encoding with h264_nvenc (hardware)`, `drawing on NVIDIA GeForce RTX 5060 Ti (DiscreteGpu, Dx12)`, `decoding alongside: h264 in software` |
| When the tool that reads a hash is missing | `Get-FileHash` is a cmdlet from a module, and in a bare child shell (`powershell -NoProfile -File`, modules not loaded) it is simply not there: the very number every criterion rests on would fail with a `CommandNotFoundException`. The hashes therefore come from .NET's `System.Security.Cryptography.SHA256`, and preflight hashes the three bytes `abc` first and stops the run if the answer is not `ba7816bf…20015ad`. A hash that cannot be taken is a FAIL on the step that needed it, carrying the reason on its own line, never a step that disappears and leaves a `stated=PASS` behind it that does not say what it skipped. That failure was reproduced once, on purpose, so its path could be read. |

The edit itself is measured rather than taken on the export's word. Two
independent things have to agree, and they do:

- **Where `clips.bounds` says the title's ink is.** The API answers for the text
  clip with 0.3031 x 0.1167 of the frame, both offsets 0, which is a block of
  194x42 px at 223,159 with its centre at (320.0, 180.0) - a centred title.
- **Where the exported pixels actually changed.** Frames are pulled out of the
  three exports at 2 s, 9 s and 16 s and compared pixel by pixel. Between the
  titled and the plain export - which differ by the title alone - the predicted
  rectangle differs by 45.7 a channel of 255 inside it and 0.27 outside it, and
  0.04 % to 0.19 % of the pixels outside it change at all (two encodes of one
  picture disagree in a handful of pixels; that is the codec). The ink's own
  box, taken from the changed pixels, is 224,164 **192x36** - one pixel to the
  right of the prediction, five below it, and 6 px shorter, which is glyph ink
  inside the block the painter reported.
- **That the effect changed the picture.** Between the full and the titled
  export - which differ by the effect alone - 68.8 % to 69.0 % of the pixels
  change and the frame differs by 47.6 a channel. The vignette at `strength:
  100` is visible in the frame: the corners are darkened almost to black.
- **The control.** Full against plain differs by 45.7 a channel inside the
  title's rectangle and 47.6 outside it, with 70.7 % of the frame changed: the
  two edits together, which is the difference a reader can check against the
  pictures in `D:\concat-deps\export-run-<stamp>\frame-*.png`.

To reproduce it, take the calls above (`project.new`, `edit.apply` three
times, `export.run` and wait for `export.done`) against a project of that
carrier, with the environment above and `ffmpeg\bin` on `PATH`. The driver is
not part of this repository: reproducing these numbers means writing those
five calls. The driver adds
the bookkeeping a measurement needs and that a person repeating this can skip:
one `[STEP]` line a step (material, project, edit, bounds, export, verify,
evidence), a `[RESULT] stated=PASS skipped=0` line at the end, and exit codes
that tell "everything passed" (0) from "one step failed" (1) and "nothing failed
but something could not be measured" (2). It refuses a `PATH` without
`D:\concat-deps\ffmpeg\bin`, naming `0xC0000135` and the repair, and every file it
writes lands under a folder outside the repository.

## How ONNX Runtime resolves

`dumpbin /nologo /dependents concat.exe` lists `onnxruntime.dll` among the
**load-time imports**, beside the FFmpeg DLLs and the MSVC runtime. It is not
`dlopen`ed at first inference: the loader needs it before `main` runs.

Measured facts:

- The DLL that loads is the one **beside the executable**:
  `D:\code\concat\src\target\quick\onnxruntime.dll`. `ort-sys`'s `copy-dylibs`
  put it there as a **symbolic link** (size 0 by nature in PowerShell, not a
  truncated file) to
  `D:\concat-deps\onnxruntime-win-x64-1.28.0\lib\onnxruntime.dll` (15 809 848
  bytes). `onnxruntime_providers_shared.dll` is the same story, in
  `target\quick\` and in `target\quick\deps\`.
- Putting `ORT_LIB_LOCATION\lib` on `PATH` changes nothing: the exe-adjacent
  copy wins.
- Version: **1.28.0**. Provenance: the local `ORT_LIB_LOCATION` layout, **not**
  an `ort-sys` self-download. `%LOCALAPPDATA%\ort.pyke.io\dfbin` was never
  created on this machine, and attempts to build with the `ORT_*` variables
  removed never got past `Compiling ort-sys v2.0.0-rc.13` (see "The `ort-sys`
  self-download path"). The version is the same either way: `ort-sys`'s own
  `dist.tsv` names 1.28.0, which is what `deps.lock` pins and what
  `build-app.yml`'s `ORT_VERSION` says.
- `concat-infer`'s own tests reach it: `cargo test --profile quick -p
  concat-infer` → `2 passed` (`a_missing_model_is_an_error_not_a_panic` goes
  through `Session::builder()`).
- A throwaway crate outside the repository (`D:\concat-deps\ort-probe`, `ort =
  "=2.0.0-rc.13"`, same features, `ORT_LIB_LOCATION` +
  `ORT_PREFER_DYNAMIC_LINK=1`) made real calls: `ort::init().commit()` → true,
  `Session::builder()` → ok, `commit_from_memory` of non-model bytes →
  `Failed to load model because protobuf parsing failed.` That sentence is ONNX
  Runtime 1.28.0's own parser, so `OrtCreateEnv`,
  `OrtCreateSessionOptions` and `OrtCreateSession` all executed against this
  DLL. A stub or a wrong runtime cannot produce it.

This answers the question the ONNX export work needs: **a missing model does not
stop the program, but the runtime the program needs at load time is not
downloaded — it must be present where the linker and the loader expect it**
(`ORT_LIB_LOCATION` at build time; beside `concat.exe` at run time, either the
`copy-dylibs` link in a development build or the copy `Stage (Windows)` makes in
a bundle).

The limit of what a start-up proves: the window coming up in 1.49 s (`12:30:30.388`)
shows only that the window, the graphics stack and the load-time imports are
healthy. On its own it does **not** establish ABI compatibility between
`ort-sys` 2.0.0-rc.13 and ONNX Runtime 1.28.0 — the probe above raises that from
"the DLL loaded" to "three real calls succeeded", but no session was ever
created from a valid model and `Run()` was never called, because there is no
`.onnx` model on this machine. Real inference has to wait until the ONNX weights
are exported and a model exists to load.

## FFmpeg's DLLs come from PATH

The FFmpeg DLLs are **not** copied beside `concat.exe` by a development build;
the loader finds them only through `PATH`. A packaged bundle is different:
`Stage (Windows)` in `build-app.yml` copies `$env:FFMPEG_DIR\bin\*.dll` and
`$env:ORT_DIR\lib\*.dll` into the stage folder, and the smoke test then runs it
with `PATH` cut down to Windows' own folders.

How many there are depends on what you count, and both counts are real:

- `dumpbin /dependents` names six load-time imports of `concat.exe`:
  `avcodec-62`, `avformat-62`, `avutil-60`, `avfilter-11`, `swscale-9`,
  `swresample-6`;
- the shared build and the staged bundle carry **seven** — those six and their
  sibling.

Either way the action is the same and stricter than both counts: put the whole
`D:\concat-deps\ffmpeg\bin` on the path, and do not cherry-pick names.

The failure mode when `PATH` is wrong is abrupt and quiet:

- the process exits immediately, stdout 0 bytes, stderr 0 bytes, **no log file
  at all** (the log is opened after the DLLs load);
- exit code `-1073741515` = `0xC0000135` `STATUS_DLL_NOT_FOUND`.

That is what `build-env.ps1` produced with its original `PATH` line. The bug is
a PowerShell operator-precedence one, worth recognising anywhere:

```powershell
# wrong: -join binds looser than +, so this joins the four entries onto the
# inherited PATH, using ';' as the SEPARATOR, and yields one glued entry like
# [...\vcpkgD:\concat-deps\ffmpeg\bin]
$env:PATH = @("$root\llvm\bin", "$root\ffmpeg\bin", "$ort\lib", 'C:\Program Files\CMake\bin') -join ';' + ';' + $env:PATH

# right, and what build-env.ps1 carries now:
$env:PATH = (@("$root\llvm\bin", "$root\ffmpeg\bin", "$ort\lib", 'C:\Program Files\CMake\bin') + ($env:PATH -split ';' | Where-Object { $_ })) -join ';'
```

Verify instead of trusting: `$env:PATH -split ';' | Select-Object -First 8`
must show four separate entries. `smoke.ps1` prints the count of matching
entries ("ffmpeg on PATH : 1", "ort on PATH : 1") for exactly this reason.

Note the asymmetry that made this look like an ONNX problem: `onnxruntime.dll`
keeps working with ORT's folder off `PATH` (it is beside the exe, see "How ONNX
Runtime resolves"), so `-Mode ffmpeg-only` still starts. Only FFmpeg's absence
is fatal.

The packaged bundle is a different matter again: `scripts/ci/smoke-windows.ps1`
fails a bundle that imports a DLL it does not ship, and it is the right check
for an installer, not for a development build.

## What went wrong, and what fixed it

### rustup's component downloads truncate

`rustup toolchain install 1.95.0` failed with

```
error: component download failed for rust-std-x86_64-pc-windows-msvc:
  could not rename downloaded file from '...\downloads\<sha>.partial' to '...\downloads\<sha>':
  系统找不到指定的文件。 (os error 2)
```

leaving a 0-byte `.partial` and a truncated one behind, and it did this
repeatedly. Two causes were identified on this machine, and both are worth
checking:

1. The downloads themselves truncate. curl, with `--retry`, fetches the same
   files from `static.rust-lang.org` without trouble, so the fix is to fill
   rustup's cache by hand.
2. **Two rustup processes syncing one toolchain at once** produce the same
   `could not rename … (os error 2)`. One at a time.

rustup keys each file in `<RUSTUP_HOME>\downloads` by the sha256 of its bytes,
which makes the cache repair exact:

1. Download `https://static.rust-lang.org/dist/channel-rust-1.95.0.toml`.
2. For `rustc`, `cargo`, `rust-std`, `clippy-preview` and `rustfmt-preview`
   (the names are the manifest's, not rustup's) take `xz_url` and `xz_hash`
   from `[pkg.<name>.target.x86_64-pc-windows-msvc]`.
3. `curl -fL --retry 8 -o <RUSTUP_HOME>\downloads\<xz_hash> <xz_url>`, and
   check the digest of what arrived.

The install then unzips from the cache and downloads nothing.

### A truncated toolchain, caused by shims rustup did not write

This machine had a `cargo-clippy.exe`, `clippy-driver.exe`, `rustfmt.exe`,
`cargo-fmt.exe`, `rust-analyzer.exe` and friends in `CARGO_HOME\bin` from
before: copies of an older rustup, not files rustup manages. With
`src/rust-toolchain.toml` asking for `rustfmt` and `clippy`, every cargo run
in `src\` made rustup try to install them, hit

```
error: failed to install component: 'clippy-preview-x86_64-pc-windows-msvc',
  detected conflict: 'bin\clippy-driver.exe'
```

and roll back - which left the toolchain a manifest short, and the next
build died on

```
error[E0463]: can't find crate for `std`
note: the `x86_64-pc-windows-msvc` target may not be installed
```

The same symptom arrives from the other direction: a
`toolchains\1.95.0-x86_64-pc-windows-msvc` that holds only `bin\`, where
`rustup component list --installed` says "missing manifest in toolchain … this
may happen if the toolchain installation was interrupted" and every build dies
with the same `E0463`. The cure, in the order that worked:

1. Let rustup own those names: move the stale files out of `CARGO_HOME\bin`.
2. `rustup toolchain install 1.95.0 --force --profile minimal` restores
   `rustc`/`rust-std`. Putting `--profile default` on top of that claimed
   "unchanged - (error reading rustc version)".
3. `rustup component add rustc rust-std cargo` can still fail with
   `detected conflict: 'bin\cargo.exe'` and roll back — another stale shim.
4. The endgame that always works: `rustup toolchain uninstall 1.95.0`, delete
   the leftover directory, `rustup toolchain install 1.95.0 --profile default`
   → the full profile in 519.6 s.

Either repair path ends the same way, and both are cheap to check before
blaming the code: `rustup component list --installed --toolchain 1.95.0` should
name `cargo`, `rustc`, `rust-std`, `clippy` and `rustfmt`, and
`rustup run 1.95.0 rustc -V` should answer.

### A `cc-rs` flake in `concat-stretch`

The first `check` failed like this, once:

```
error: failed to run custom build command for `concat-stretch`
  error occurred in cc-rs: command did not execute successfully (status code exit code: 2):
    "...\cl.exe" ... "-c" "third_party\bungee\src\Window.cpp"
```

with no compiler diagnostic at all. The same command run by hand compiled
the file with an exit code of 0, and the next `cargo check` built the whole
crate without complaint. The toolset here is a preview (MSVC 14.50.35717
from VS 2026 Insiders), so treat this as the compiler having a bad moment
rather than a configuration problem: run it again before looking for a cause.
Nothing points at the toolchain, so do not "fix" it blind.
`cc` also emits `warning C4530` (use of `iostream` without `/EHsc`) for the
same file; it is a warning, and Bungee's own CMake does not pass `/EHsc`
either.

### A cargo build waits on another one's file lock

Two cargo builds on one target directory wait on each other:
`Blocking waiting for file lock on artifact directory` — a **file lock wait**
between processes, not a jobserver token deadlock. Two sessions on one checkout
is enough. One `cargo` at a time per `CARGO_TARGET_DIR`.

### No `cl.exe` and no `link.exe` by default

A stock PowerShell has neither; dot `build-env.ps1` (or run `vcvars64.bat`)
first, and note that `cmake`'s Visual Studio generator reads the same
environment.

### `2>&1 | Tee-Object` turns cargo's first stderr line into `NativeCommandError`

`cargo … 2>&1 | Tee-Object` stops the script, because cargo writes its progress
to stderr. `cargo-run.ps1` avoids it by letting `cmd.exe` redirect to a log and
following the file; a direct run wants `cmd /c "cargo … > log 2>&1"`.

### Slint warnings are normal noise

The deprecated `viewport-height` property and "Component is neither used nor
exported" both appear in a green build, on Windows as everywhere else. The build
recorded here is green with both.

### `build.rs` embeds absolute source paths

A crate's build script can write `include_bytes!("D:\\code\\concat\\…")` into
`$OUT_DIR`. That compiles fine, but a `target/` directory restored somewhere
else can only be reused if the source path matches — relevant to CI's
`rust-cache` and to copying a target tree between machines.

### Windows PowerShell 5.1 has no `ArgumentList` and no `Kill(bool)`

Scripts that start the program: on this machine `powershell.exe` is 5.1
(.NET Framework), where `ProcessStartInfo.ArgumentList` and
`Process.Kill($true)` do not exist - they are .NET Core's, so PowerShell 7's.
Build the argument string and use `Start-Process -PassThru` (or `Kill()`),
and read the exit code from cmd's `%errorlevel%`: `Start-Process -PassThru`
leaves `ExitCode` empty unless the process object is refreshed after it has
exited.

### The `ort-sys` self-download path

With the `ORT_*` variables unset, both attempts stopped at
`Compiling ort-sys v2.0.0-rc.13` — one exit 1 after 4m 00s, one exit 1 after
11m 18s with the build-script child at 0 % CPU and no output, and no
`%LOCALAPPDATA%\ort.pyke.io\dfbin` was ever created. Unexplained, and CI never
takes that path: give `ORT_LIB_LOCATION` the local layout instead (see "What the
build needs, and where it came from").

## CI: the Windows matrix in `build-app.yml`

The workflow's Windows row, as it stands - nothing here is a proposal to
change it:

```yaml
- platform: windows
  arch: x86_64
  os: windows-2022
  target: x86_64-pc-windows-msvc
  ffmpeg: win64
  ort: win-x64
  llvm: win64
  vc: x64
  inno: x64compatible
  wix: x64
  ggml: variants
```

What the Windows steps do, in order (all present):

| Step | What it guarantees |
| --- | --- |
| `FFmpeg development libraries and LLVM (Windows)` | Fetches `llvm-win64` and `ffmpeg-win64` through `scripts/ci/fetch.sh` (deps.lock digests), installs LLVM to `C:\llvm`, sets `FFMPEG_DIR`, `LIBCLANG_PATH`, and puts both `bin` folders on `GITHUB_PATH`. |
| `Vulkan SDK (Windows)` | LunarG 1.4.309.0 into `C:\VulkanSDK`, `VULKAN_SDK` set — whisper's Vulkan backend, x86_64 only. |
| `ONNX Runtime (Windows)` | `scripts/ci/onnxruntime.sh win-x64` at `ORT_VERSION` 1.28.0; asserts `lib\onnxruntime.lib` and `lib\onnxruntime.dll`; sets `ORT_LIB_LOCATION`, `ORT_PREFER_DYNAMIC_LINK=1`, `ORT_DIR` and puts `lib` on `GITHUB_PATH`. |
| `A short path to target (Windows)` | `subst T: src\target`, `CARGO_TARGET_DIR=T:\` — MSBuild's paths for ggml's Vulkan shader generator otherwise pass 260 characters. |
| `Build` | `cargo build --profile app -p concat --target x86_64-pc-windows-msvc`; `concat` and everything it depends on are compiled and linked into the bundle. |
| `Stage (Windows)` | Copies `concat.exe`, FFmpeg's `bin\*.dll`, ORT's `lib\*.dll`, whisper's `bin\` (whisper, `ggml*.dll`, the per-generation CPU modules, `ggml-vulkan.dll`), LICENSE/NOTICES, and every Visual C++ runtime DLL the folder's PEs import (found with `dumpbin`, two passes). |
| `Sign (Windows)` | Authenticode for everything unsigned when the signing secrets exist; an unsigned build says so. |
| `Smoke test (Windows)` | `scripts/ci/smoke-windows.ps1`: every import must be in the folder or Windows' own; `--version`, `--smoke` and `--smoke-export` exit 0 with `PATH` cut to Windows' folders. |
| `Smoke test on an emulated Ivy Bridge` | `--version` under Intel SDE posing as an Ivy Bridge (AVX, no AVX2), then `--whisper-cpu` as a Sandy Bridge — the AVX-baseline promise (#313). |
| `Instruction-set scan (Windows x86_64)` | `scripts/ci/isa-scan.sh` over the binaries. |
| `Installers (Windows)` | Inno Setup (`Concat-*-setup.exe`) and WiX 6.0.2 (`Concat-*.msi`). |
| `Forget the certificate` | Removes the imported certificate from the user store, whatever happened before. |

The tests, separately, are in `ci.yml`'s `desktop` job, whose matrix pairs
`macos-15` (`Compiles`) with `windows-2022` (`Tests`: `cargo nextest run
--workspace` in two build steps), adds `windows-2025` (`Sound`, the media tests
on Windows 11's codecs) and a second `macos-15` row (`Corpus`, the harness on
Metal). `--workspace` puts every crate's unit tests on Windows there.

Two targets are the shipping requirement: macOS is checked, Windows is built,
run and packaged. **None of it ran from this machine** — GitHub Actions was not
reachable — so the "both targets green" half of the acceptance is a plan, not a
measurement. Run it with `Build app` (workflow_dispatch,
`ref: <branch>`) and read the `windows-x86_64`, `macos-arm64` and
`macos-x86_64` jobs.

## Reproducing this

1. Install Visual Studio with the C++ workload (MSVC + Windows SDK) and CMake.
2. `rustup toolchain install 1.95.0 --profile minimal --component rustfmt --component clippy`,
   seeding rustup's download cache first if the component downloads truncate,
   and moving any stale shims out of `CARGO_HOME\bin` before that if a
   component install reports a conflict.
3. Fetch LLVM, FFmpeg and ONNX Runtime from `scripts/ci/deps.lock`, checking
   each against its digest (`scripts/ci/fetch.sh NAME OUT` does both, under
   Git's bash), and unpack them as in the table above. On Windows the PowerShell
   pair `fetch-deps.ps1` + `setup-deps.ps1` does the same and refuses a digest
   mismatch:

   ```powershell
   # once per machine
   powershell -NoProfile -ExecutionPolicy Bypass -File D:\concat-deps\fetch-deps.ps1
   powershell -NoProfile -ExecutionPolicy Bypass -File D:\concat-deps\setup-deps.ps1
   ```

4. Dot-source the environment script above (or `D:\concat-deps\build-env.ps1`,
   which is the same script).
5. In `src\`: `cargo check --profile quick -p concat`, then
   `cargo build --profile quick -p concat`. `cargo-run.ps1` is the recommended
   path for a long build because it keeps the log and returns cargo's exit code;
   run one cargo at a time either way.

   ```powershell
   . D:\concat-deps\build-env.ps1
   powershell -NoProfile -ExecutionPolicy Bypass -File D:\concat-deps\cargo-run.ps1 check -Package concat
   powershell -NoProfile -ExecutionPolicy Bypass -File D:\concat-deps\cargo-run.ps1 build -Package concat
   ```

6. `src\target\quick\concat.exe --smoke` should exit 0 with `the window is
   up` in its log; `src\target\quick\concat.exe` should put the editor on
   screen.

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File D:\concat-deps\smoke.ps1 -Mode ffmpeg-only
   ```

7. An edited timeline can be exported through the API and measured three ways
   without any footage or model: build a carrier with FFmpeg, `edit.apply` a
   trim, a title and an effect, then `export.run`. See "An export of an edited
   project".

## How this page was produced

Two sessions produced the two records on the same day, and they are worth
keeping apart when this is re-run:

- **The measurements** (the 4m 02s `check`, the 1m 12s `build`, the launch
  smokes, the ONNX Runtime probe) were taken in one checkout, by a session that
  drove the build, the launches and the probe by hand and wrote its raw record
  into the dependency folder outside the repository - the build logs, the app
  log, and the notes behind every number here.
- **The second record's document** was written from those logs and trees
  without repeating a single run; no build was run for it.
- **The first record's document** was written in the checkout itself.

The distinction matters because only the second path is reproducible from the
repository: the first one's scripts and logs live in the dependency folder,
which is not committed.

## Not verified

Stated plainly, so nobody reads more into the results above than they say:

- **CI itself.** No GitHub Actions run was started or observed here
  (`ci.yml`'s `desktop` job, or `build-app.yml`'s `app` job). "Both targets
  green" is unproven until CI runs them.
- **The window's own editing controls.** A project was opened, cut, given a
  title and an effect, and exported on this machine (see "An export of an
  edited project"), but every one of those went in as an API command through
  `concat-cli api`. Nothing was clicked: the trim handle, the title tool and the
  inspector's sliders were not exercised, so what stays unproven is the UI's own
  path to the same document commands, not the commands or the export.
- **Chinese speech, heard.** The material is a Chinese read-aloud, but no
  ONNX/whisper model is on this machine, so no word of it was transcribed; the
  title in the export was typed into the timeline, not heard from the sound.
- **A usable ONNX session.** ORT's API was called (`OrtCreateEnv`,
  `OrtCreateSessionOptions`, `OrtCreateSession`) and answered with its own
  protobuf error, but no session was created from a valid model and `Run()` was
  never called.
- **The `ort-sys` self-download path** (`ORT_*` unset): both attempts stopped at
  `Compiling ort-sys v2.0.0-rc.13`, one exit 1 after 4m 00s, one exit 1 after
  11m 18s with the build-script child at 0 % CPU and no output, and no
  `%LOCALAPPDATA%\ort.pyke.io\dfbin` was ever created. Unexplained; CI never
  takes that path.
- **`--profile app`, the shipping build here.** Fat LTO, `panic = "abort"`,
  stripped: a different binary and a much longer build. Only `quick` was built
  on this machine; the Inno/WiX installers, signing and the staged-bundle smoke
  ran nowhere.
- **An export driven by the window's Export sheet on an edited timeline.**
  `concat.exe --smoke-export <clip>` was run and wrote a correct file (see
  "Checking that it runs"), but that is one fixture clip with no text and no
  effect in it. The edited timeline was exported through `export.run` by the
  driver script kept outside the repository and measured three ways (see "An
  export of an edited project"); what no run here did is press Export in the
  window with that timeline on screen.
- **`cargo test` widely, and the whisper transcription and Chatterbox/Kokoro
  models**, which are downloaded at first use rather than built. The one
  exception measured is `cargo test --profile quick -p concat-infer` → `2
  passed`.
- **Windows 11 25H2 only.** Nothing was run on Windows 10 or 11 23H2, nor on
  x86_64 hardware older than this CPU (the AVX baseline is CI's SDE job).
- **The Vulkan backend and the `variants` whisper build** (per-CPU-generation
  ggml backend DLLs, `GGML_BACKEND_DL`, `GGML_CPU_ALL_VARIANTS`, `GGML_VULKAN`
  and the Vulkan SDK). With no Vulkan SDK here the development build has no
  `ggml-vulkan.dll`, and the whisper in it is the published static one; only CI
  builds and checks the variants.
- **Packaging generally**: the `.exe`/`.msi` bundles, their DLL staging and the
  smoke test over a bundle.
- **Anything requiring the network** from this machine: model mirrors and the
  Chinese speech models were not fetched.

Two gaps this page named have closed since. `concat.exe --smoke-export <clip>`
with `src/crates/concat-media/fixtures/picture-starts-late.mov`, the file
`scripts/ci/smoke-windows.ps1` runs in step 3b, ran, exited 0 and wrote a
2.000 s, 48-frame H.264 film (see "Checking that it runs"). And the export of an
*edited* project - a 2 s trim, a Chinese title and a real effect package on the
timeline - was made and measured three ways, the edit itself checked against
`clips.bounds` and against the exported pixels (see "An export of an edited
project"). The export path the editor actually drives is now the one measured;
what is left is the window's own hands on it, and a speech model on the machine
for the sound that is already here.
