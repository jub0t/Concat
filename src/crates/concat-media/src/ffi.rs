// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! The small things every linked-FFmpeg module needs: one-time
//! initialisation, error conversion, timestamp arithmetic and the display
//! rotation a stream carries.

use std::ffi::CStr;
use std::path::Path;
use std::sync::Once;

use concat_core::time::Rational;
use ffmpeg_the_third as ffmpeg;
use libc::{c_char, c_int, c_void};

use crate::error::Error;

/// Names the channels of a decoded frame whose file did not. A WAV
/// without a channel mask decodes as "2 channels" in no order, and every
/// filter that works on named channels - each equaliser, high-pass and
/// low-pass - passes channels it cannot name through untouched, so a
/// telephone or an underwater on such a file did nothing at all. FFmpeg's
/// own command line guesses the usual layout for the count; so does this.
pub fn name_channels(frame: &mut ffmpeg::util::frame::audio::Audio) {
    use ffmpeg::util::channel_layout::{ChannelLayout, ChannelOrder};
    let layout = frame.ch_layout();
    if layout.order() == ChannelOrder::Unspecified && layout.channels() > 0 {
        let named = ChannelLayout::default_for_channels(layout.channels());
        if named.order() != ChannelOrder::Unspecified {
            frame.set_ch_layout(named);
        }
    }
}

/// Opens a media file, and only a file. FFmpeg takes an address where a
/// path goes - `http://`, `concat:`, a playlist that names either - and
/// the paths here come out of projects other people made, which must not
/// have this machine ask some server for something the moment one is
/// opened.
pub(crate) fn open_file(
    path: impl AsRef<std::ffi::OsStr>,
) -> std::result::Result<ffmpeg::format::context::Input, ffmpeg::Error> {
    let mut only = ffmpeg::Dictionary::new();
    only.set("protocol_whitelist", "file");
    ffmpeg::format::input_with_dictionary(path, only)
}

/// Makes sure the libraries are initialised and quiet. Cheap after the
/// first call; every entry point calls it.
pub fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = ffmpeg::init();
        // Warnings and up are formatted; where they go is `relay`'s
        // business, and by default that is nowhere a person sees.
        ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Warning);
        // SAFETY: `relay` has the signature av_log_set_callback wants and
        // is `extern "C"`; it stays valid for the life of the process.
        unsafe { ffmpeg::sys::av_log_set_callback(Some(relay)) };
    });
}

/// The `va_list` a log callback is handed, spelt as the bindings spell it
/// in a parameter. On x86_64's System V ABI - Linux, and Intel Macs - C's
/// `va_list` is an array of one `__va_list_tag`, and an array in a
/// parameter position decays to a pointer, so there bindgen's `va_list`
/// alias (the array) and the callback's parameter (the pointer) are two
/// types, and `relay` must be declared with the second to be the callback
/// at all. Everywhere else the alias is the parameter's type too.
#[cfg(all(target_arch = "x86_64", not(target_os = "windows")))]
type VaList = *mut ffmpeg::sys::__va_list_tag;
#[cfg(not(all(target_arch = "x86_64", not(target_os = "windows"))))]
type VaList = ffmpeg::sys::va_list;

/// FFmpeg's log, through the `log` facade instead of standard error.
///
/// Left to itself FFmpeg prints on stderr, which a packaged GUI build has
/// wired to nowhere and a terminal run has wired to the person's screen:
/// a seek into long-GOP H.264 prints "mmco: unref short failure" once per
/// reference frame it cannot find, at FFmpeg's *error* level, twenty lines
/// for a scrub, about a picture that then decodes fine. Those are not
/// errors anyone acts on; the failures that matter come back through
/// `Result`s and are described precisely there. So a panic or a fatal
/// line is an error, and everything else is debug - off the console and
/// out of the file by default, and in the file the one time somebody
/// raises the level to read what FFmpeg saw.
unsafe extern "C" fn relay(
    context: *mut c_void,
    level: c_int,
    format: *const c_char,
    args: VaList,
) {
    // The level set in `init` is applied by FFmpeg's *default* callback,
    // not before the callback is called: a callback of our own is handed
    // every message there is, the per-packet debug and trace lines of a
    // decoder included, thousands a second under a scrub. They are
    // dropped here before anything is formatted, as the default drops
    // them - the first version of this relay formatted them all, and
    // scrubbing crawled.
    // SAFETY: reads a global integer.
    if level > unsafe { ffmpeg::sys::av_log_get_level() } {
        return;
    }
    let mut line = [0 as c_char; 1024];
    let mut print_prefix: c_int = 1;
    // SAFETY: the buffer is ours and its length is passed with it; the
    // context, format and arguments are what FFmpeg handed this callback
    // for exactly this call, and the formatter consumes the va_list once.
    let written = unsafe {
        ffmpeg::sys::av_log_format_line2(
            context,
            level,
            format,
            args,
            line.as_mut_ptr(),
            line.len() as c_int,
            &mut print_prefix,
        )
    };
    if written <= 0 {
        return;
    }
    line[line.len() - 1] = 0;
    // SAFETY: NUL-terminated by the formatter, and by the line above if the
    // message was longer than the buffer.
    let text = unsafe { CStr::from_ptr(line.as_ptr()) }.to_string_lossy();
    let text = text.trim_end();
    if text.is_empty() {
        return;
    }
    if level <= ffmpeg::sys::AV_LOG_ERROR {
        remember(text);
    }
    if level <= ffmpeg::sys::AV_LOG_FATAL {
        log::error!(target: "ffmpeg", "{text}");
    } else {
        log::debug!(target: "ffmpeg", "{text}");
    }
}

/// How many of FFmpeg's error lines an operation's failure carries: the
/// last few, which are the ones that say why.
const SAID_LINES: usize = 4;

thread_local! {
    /// FFmpeg's error lines on this thread since the operation now running
    /// began (see [`begin`]). Thread-local because the operations it serves
    /// - parsing and configuring a filter graph, opening a codec - run on
    /// the thread that asked for them, and `relay` is called on the thread
    /// that logs; a line logged by one of FFmpeg's own worker threads, as
    /// a frame-threaded decoder's are while it decodes, is not kept.
    static SAID: std::cell::RefCell<std::collections::VecDeque<String>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// Keeps one of FFmpeg's error lines for the failure it may explain.
fn remember(text: &str) {
    let _ = SAID.try_with(|said| {
        if let Ok(mut said) = said.try_borrow_mut() {
            if said.len() == SAID_LINES {
                said.pop_front();
            }
            said.push_back(text.to_owned());
        }
    });
}

/// The start of an operation in which FFmpeg reads text - a filter graph
/// built and configured, a codec opened with its options - and whose
/// failure should carry FFmpeg's own words ([`fail_said`]). Numbers are
/// made to read as FFmpeg expects first ([`keep_c_numbers`]).
pub(crate) fn begin() {
    init();
    keep_c_numbers();
    let _ = SAID.try_with(|said| {
        if let Ok(mut said) = said.try_borrow_mut() {
            said.clear();
        }
    });
}

/// [`fail`] with what FFmpeg said since the operation [`begin`]: its error
/// code alone is "Invalid argument", and the line before it is the one
/// that names the option it could not read.
pub(crate) fn fail_said(operation: &'static str, path: &Path, error: ffmpeg::Error) -> Error {
    let lines = SAID
        .try_with(|said| {
            said.try_borrow_mut()
                .map(|mut said| said.drain(..).collect::<Vec<_>>().join("; "))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    Error::Ffi {
        operation,
        path: path.to_path_buf(),
        detail: if lines.is_empty() {
            error.to_string()
        } else {
            format!("{error} · {lines}")
        },
    }
}

/// `struct lconv` as far as its first field, which is all that is read of
/// it. The `libc` crate has no `localeconv` for Windows; the UCRT exports
/// it, and the field order is the C standard's everywhere.
#[cfg(windows)]
#[repr(C)]
struct Lconv {
    decimal_point: *mut c_char,
}

#[cfg(windows)]
unsafe extern "C" {
    fn localeconv() -> *mut Lconv;
}

#[cfg(unix)]
use libc::localeconv;

/// Puts the C runtime's number format back to C's when something loaded
/// into the process has switched it, and says whether it had to.
///
/// FFmpeg reads every fractional value in a filter graph or an option -
/// `atempo=1.500000`, `volume=0.5` - with the C runtime's `strtod`, which
/// reads the decimal point the current `LC_NUMERIC` names. Under one that
/// writes decimals with a comma, every such value is refused and the graph
/// fails with "Invalid argument": a clip at any speed but 1x decoded to
/// nothing (#762). Concat never sets the locale itself; this undoes it
/// whoever did. One `localeconv` read when nothing is wrong. On Windows
/// the program and FFmpeg's DLLs share the UCRT's one locale, so setting
/// it here sets it for them. Android's C library takes the same calls and
/// has no locale but C's, so there it never acts.
pub(crate) fn keep_c_numbers() -> bool {
    #[cfg(any(unix, windows))]
    {
        use std::sync::Mutex;

        /// Serializes global `localeconv`/`setlocale` calls across worker threads.
        static LOCALE_LOCK: Mutex<()> = Mutex::new(());

        #[cfg(all(unix, not(target_os = "android")))]
        {
            use std::sync::OnceLock;

            struct LocaleHandle(libc::locale_t);
            // SAFETY: a `locale_t` created with `newlocale` for `"C"` is immutable
            // and safe to install on any thread via `uselocale`.
            unsafe impl Send for LocaleHandle {}
            unsafe impl Sync for LocaleHandle {}

            static C_NUMERIC_LOCALE: OnceLock<Option<LocaleHandle>> = OnceLock::new();
            let c_locale = C_NUMERIC_LOCALE
                .get_or_init(|| {
                    // SAFETY: valid constant category mask and NUL-terminated locale name.
                    let loc = unsafe {
                        libc::newlocale(libc::LC_NUMERIC_MASK, c"C".as_ptr(), std::ptr::null_mut())
                    };
                    if loc.is_null() {
                        None
                    } else {
                        Some(LocaleHandle(loc))
                    }
                })
                .as_ref()
                .map(|h| h.0);

            if let Some(c_locale) = c_locale {
                // SAFETY: querying the calling thread's current locale is thread-local
                // and lock-free.
                let current = unsafe { libc::uselocale(std::ptr::null_mut()) };
                if current == c_locale {
                    return false;
                }
                let _guard = LOCALE_LOCK
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                // Check the global/current decimal point under the lock before
                // installing the thread-local C locale so we still report repairs.
                let point = unsafe {
                    let conv = localeconv();
                    if !conv.is_null() && !(*conv).decimal_point.is_null() {
                        Some(CStr::from_ptr((*conv).decimal_point).to_bytes().to_vec())
                    } else {
                        None
                    }
                };
                // SAFETY: `c_locale` lives for the entire process.
                unsafe {
                    libc::uselocale(c_locale);
                }
                if let Some(point) = point
                    && point != b"."
                {
                    let found = String::from_utf8_lossy(&point).into_owned();
                    let set = unsafe { libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr()) };
                    if set.is_null() {
                        log::warn!(
                            target: "ffmpeg",
                            "this process's number format had been switched to {found:?} for \
                             decimals by something loaded into Concat, and could not be set back: \
                             FFmpeg will refuse every fractional value"
                        );
                    } else {
                        log::warn!(
                            target: "ffmpeg",
                            "this process's number format had been switched to {found:?} for \
                             decimals by something loaded into Concat; set back, since FFmpeg \
                             would refuse every fractional value"
                        );
                    }
                    return true;
                }
                return false;
            }
        }

        let _guard = LOCALE_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // SAFETY: serialized by `LOCALE_LOCK`; `localeconv` returns the C runtime's
        // own struct, valid until the next locale call; the point is copied out at
        // once and the struct not touched again.
        let point = unsafe {
            let conv = localeconv();
            if conv.is_null() || (*conv).decimal_point.is_null() {
                return false;
            }
            CStr::from_ptr((*conv).decimal_point).to_bytes().to_vec()
        };
        if point == b"." {
            return false;
        }
        let found = String::from_utf8_lossy(&point).into_owned();
        // SAFETY: a constant, NUL-terminated locale name for one category.
        let set = unsafe { libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr()) };
        if set.is_null() {
            log::warn!(
                target: "ffmpeg",
                "this process's number format had been switched to {found:?} for decimals by \
                 something loaded into Concat, and could not be set back: FFmpeg will refuse \
                 every fractional value"
            );
        } else {
            log::warn!(
                target: "ffmpeg",
                "this process's number format had been switched to {found:?} for decimals by \
                 something loaded into Concat; set back, since FFmpeg would refuse every \
                 fractional value"
            );
        }
        true
    }
    // No C locale to speak of on any other target.
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// The version of FFmpeg this binary is linked against.
///
/// The first thing worth checking when something behaves oddly: it proves
/// which library actually loaded, which is not always the one you expect on a
/// machine with several FFmpeg installs.
pub fn linked_version() -> String {
    // SAFETY: av_version_info returns a pointer to a static NUL-terminated
    // string compiled into the library. Valid for the process lifetime.
    let raw = unsafe { ffmpeg::sys::av_version_info() };
    if raw.is_null() {
        return "unknown".to_owned();
    }
    // SAFETY: checked non-null; contract is a NUL-terminated C string.
    unsafe { CStr::from_ptr(raw) }
        .to_string_lossy()
        .into_owned()
}

/// Wraps a libav error with the operation and the file it happened to.
pub(crate) fn fail(operation: &'static str, path: &Path, error: ffmpeg::Error) -> Error {
    Error::Ffi {
        operation,
        path: path.to_path_buf(),
        detail: error.to_string(),
    }
}

/// `AVERROR(EAGAIN)`: the codec or filter wants more input before it can
/// produce output.
pub(crate) fn is_again(error: &ffmpeg::Error) -> bool {
    matches!(error, ffmpeg::Error::Other { errno } if *errno == libc::EAGAIN)
}

/// Converts a stream timestamp into seconds, exactly.
///
/// `time_base` is a rational, the timestamp is an integer count of those
/// ticks, and `concat-core` speaks rationals - so the value survives with no
/// rounding anywhere along the way. `None` when the container's numbers
/// cannot form a representable value - a degenerate time base, or a product
/// that overflows. Both come straight from an arbitrary file, so they must
/// degrade to "position unknown" rather than panic the process.
pub(crate) fn seconds(ticks: i64, time_base: ffmpeg::Rational) -> Option<Rational> {
    if time_base.denominator() == 0 {
        return None;
    }
    Rational::checked_new(
        i128::from(ticks) * i128::from(time_base.numerator()),
        i128::from(time_base.denominator()),
    )
}

/// Where a stream's timestamps start, in seconds, or `None` where it does
/// not say. Zero for a stream that starts at or before zero.
fn start_of(stream: &ffmpeg::format::stream::Stream<'_>) -> Option<Rational> {
    let ticks = stream.start_time();
    if ticks == ffmpeg::sys::AV_NOPTS_VALUE {
        return None;
    }
    if ticks <= 0 {
        return Some(Rational::ZERO);
    }
    seconds(ticks, stream.time_base())
}

/// Where a file's picture and sound are measured from, in seconds: where
/// its picture starts, or for a file with none, its sound. Taken off every
/// timestamp read and put back on every seek, by every reader of the file.
///
/// 1.4 s for MPEG-TS by default and the MTS files cameras write, which
/// read as 1.4 s into the picture unless it is taken off (audit 2026-09-23,
/// #9). One origin for the whole file, not each stream its own: the
/// streams of a file seldom start together - a camera's MTS sound 5 ms
/// before its picture, an FLV's 23 ms, a clip cut with `-c copy` whose
/// picture waits half a second for its first keyframe - and measuring each
/// from its own first frame slid the picture against the sound by exactly
/// that gap, in the preview and the export alike (#457). The picture's
/// start rather than the earliest: its frames then sit on the timeline's
/// grid as they always did, and the sound carries the gap - cut where it
/// starts first, put in after silence where it starts later. A cover
/// picture is no part of the timeline, and a stream that does not say
/// where it starts says nothing.
pub(crate) fn origin(input: &ffmpeg::format::context::Input) -> Rational {
    let picture = picture(input).and_then(|stream| start_of(&stream));
    picture
        .or_else(|| {
            input
                .streams()
                .filter(|stream| stream.parameters().medium() == ffmpeg::media::Type::Audio)
                .filter_map(|stream| start_of(&stream))
                .min()
        })
        .unwrap_or(Rational::ZERO)
}

/// The file's picture: its best video stream, unless that is a cover.
///
/// A song's album art, an MP3's ID3 picture or an M4A's `covr`, reaches
/// FFmpeg as a video stream of one frame marked as an attached picture.
/// It is the file's artwork, not footage: read as the picture, it made the
/// song a video clip whose frame was its cover, drawn in the preview and
/// the export alike (#730).
pub(crate) fn picture<'a>(
    input: &'a ffmpeg::format::context::Input,
) -> Option<ffmpeg::format::stream::Stream<'a>> {
    use ffmpeg::format::stream::Disposition;
    input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .filter(|stream| !stream.disposition().contains(Disposition::ATTACHED_PIC))
}

/// Seconds in `AV_TIME_BASE` units, which is what container-level seeks take.
pub(crate) fn av_ticks(seconds: Rational) -> i64 {
    let scaled = seconds * Rational::from_int(i64::from(ffmpeg::sys::AV_TIME_BASE));
    scaled.floor()
}

/// Seeks a file's sound to `at` seconds on the file's clock: the packet of
/// stream `stream` at or before it, on the sound's own timestamps, never
/// one after it. The reader cuts exactly at `at`, so a landing short of it
/// costs a little decoding and a landing past it is sound the cut can never
/// reach.
///
/// The wrapper's `seek` cannot ask this. It seeks by the file's default
/// stream - the picture, in a file with both - and for the first packet
/// past the target; a demuxer without an index, MPEG-TS and MPEG-PS,
/// then finds the packet on the picture's timestamps and hands the sound
/// interleaved after it. On a Program Stream that is a frame or two of
/// sound past the cut, which the reader padded as silence: every trimmed
/// .mpg began its sound late (audit 2026-10-24, E-M2). Asking on the
/// sound's own stream, and backwards, lands on the packet the cut itself
/// will keep.
///
/// Matroska is the exception. Its index, the Cues, lists only the
/// picture's keyframes in a file with both - what FFmpeg, OBS and mkvmerge
/// all write - so a seek asked on the sound finds no index of its own and
/// libavformat falls back to reading the file from the top until it
/// reaches the cut: every packet of a 20-minute recording to reach minute
/// 18, 0.19 s on a warm cache where the index takes 0.02 s, and seconds to
/// minutes off a cold disk. A Matroska file is sought on its picture's
/// index instead, a second short of the cut so the keyframe it lands on
/// comes before every sample the cut keeps: the demuxer hands its blocks
/// in time order across the streams, and its sound is never a second
/// behind its picture. The cut decodes a keyframe interval of sound it
/// throws away, a matter of milliseconds.
///
/// A file whose sound cannot be sought at all - a raw stream with no
/// timestamps - is read from the top instead, so the cut still comes out
/// right at the cost of decoding what comes before it; only when even the
/// top cannot be sought does the error reach the caller.
pub(crate) fn seek_audio(
    input: &mut ffmpeg::format::context::Input,
    stream: usize,
    at: f64,
) -> Result<(), ffmpeg::Error> {
    let time_base = input
        .stream(stream)
        .map(|stream| stream.time_base())
        .ok_or(ffmpeg::Error::StreamNotFound)?;
    // A cover picture is one frame with no index to speak of; a file with
    // only that is sought on its sound like any other.
    let pictured = input.streams().any(|other| {
        other.index() != stream
            && other.parameters().medium() == ffmpeg::media::Type::Video
            && !other
                .disposition()
                .contains(ffmpeg::format::stream::Disposition::ATTACHED_PIC)
    });
    if pictured && input.format().name().contains("matroska") {
        let ticks = ((at - 1.0).max(0.0) * f64::from(ffmpeg::sys::AV_TIME_BASE)) as i64;
        if input.seek(ticks, ..=ticks).is_ok() {
            return Ok(());
        }
    }
    // SAFETY: the input is open for the reader's lifetime, so its format
    // pointer is valid; the stream index was found in that same input, and
    // `AVSEEK_FLAG_BACKWARD` is a plain integer.
    let done = unsafe {
        ffmpeg::sys::av_seek_frame(
            input.as_mut_ptr(),
            stream as libc::c_int,
            (at * f64::from(time_base.denominator()) / f64::from(time_base.numerator())) as i64,
            ffmpeg::sys::AVSEEK_FLAG_BACKWARD,
        )
    };
    if done >= 0 {
        return Ok(());
    }
    // The wrapper's fallback: the top of the file, which every demuxer that
    // can seek at all can reach, and which no index is needed to find.
    input.seek(0, ..=0).map_err(|_| ffmpeg::Error::from(done))
}

/// Tells the demuxer that only stream `keep` will be read, so it hands no
/// packet of any other. A sound reader reads past every packet of the
/// picture to reach its own, and for most containers that is nearly all of
/// the file's bytes: a demuxer told the picture is unwanted skips them -
/// an MP4 or MOV seeks past each picture sample unread, and the rest at
/// least never copy them into packets.
///
/// Called after the seek, not before it: a demuxer without an index seeks
/// by reading packets of the stream it seeks on, and finds none of one it
/// was told to drop.
pub(crate) fn read_only(input: &mut ffmpeg::format::context::Input, keep: usize) {
    // SAFETY: the input is open, so its stream array holds `nb_streams`
    // valid stream pointers; `discard` is a plain field the demuxer reads
    // on each packet.
    unsafe {
        let context = input.as_mut_ptr();
        for index in 0..(*context).nb_streams as usize {
            let stream = *(*context).streams.add(index);
            (*stream).discard = if index == keep {
                ffmpeg::Discard::Default.into()
            } else {
                ffmpeg::Discard::All.into()
            };
        }
    }
}

/// The rotation a stream asks players to apply before showing its frames,
/// in whole degrees clockwise, normalised to `0..360`.
///
/// Phones record portrait video sideways and store a display matrix saying
/// so; older files carry a `rotate` metadata tag instead. Both are read here
/// so the decoder can turn the picture the way every player does, and the
/// probe can report the dimensions as displayed.
pub(crate) fn rotation(stream: &ffmpeg::format::stream::Stream<'_>) -> i64 {
    // The display matrix moved from the stream to its codec parameters in
    // FFmpeg 7.0, which is the oldest this crate builds against; the wrapper
    // has no accessor for that field yet, so it is read directly.
    // SAFETY: the stream pointer is valid for the stream's lifetime, and
    // `coded_side_data` is an array of `nb_coded_side_data` entries owned by
    // the codec parameters; a display matrix entry holds nine `i32`s.
    let from_matrix = unsafe {
        let parameters = (*stream.as_ptr()).codecpar;
        let count = (*parameters).nb_coded_side_data;
        let entries = (*parameters).coded_side_data;
        let mut found = None;
        for index in 0..count {
            let entry = entries.offset(index as isize);
            if (*entry).type_ == ffmpeg::sys::AVPacketSideDataType::DISPLAYMATRIX
                && (*entry).size >= 9 * 4
            {
                // Players rotate by the negative of what the matrix encodes;
                // `get_rotation` in ffmpeg's own tools does exactly this.
                let angle = -ffmpeg::sys::av_display_rotation_get((*entry).data as *const i32);
                found = Some(angle);
                break;
            }
        }
        found
    };
    let degrees = from_matrix.or_else(|| {
        stream
            .metadata()
            .get("rotate")
            .and_then(|value| value.parse::<f64>().ok())
    });
    degrees.map_or(0, |angle| (angle.round() as i64).rem_euclid(360))
}

/// The filters that turn a decoded frame the way its rotation asks - the
/// same three shapes ffmpeg's autorotate inserts - or nothing at all.
pub(crate) fn rotation_filters(degrees: i64) -> Option<&'static str> {
    match degrees {
        90 => Some("transpose=clock"),
        180 => Some("hflip,vflip"),
        270 => Some("transpose=cclock"),
        _ => None,
    }
}

/// The shape of one coded pixel, width over height, when it is not square.
///
/// HDV and the 1440-wide AVCHD modes code a 1920 by 1080 picture 1440
/// across with pixels a third wider than tall; DV codes 16:9 into 720 by
/// 480. A player stretches the picture back; a decoder hands it over
/// squeezed. The container's word wins over the codec's, as in
/// `av_guess_sample_aspect_ratio`. `None` for square pixels, for a stream
/// that says nothing, and for a shape no camera writes - past four to one
/// either way, which is a broken tag rather than a picture.
pub(crate) fn sample_aspect(stream: &ffmpeg::format::stream::Stream<'_>) -> Option<Rational> {
    let usable = |aspect: ffmpeg::sys::AVRational| {
        (aspect.num > 0 && aspect.den > 0)
            .then(|| Rational::new(i64::from(aspect.num), i64::from(aspect.den)))
            .filter(|aspect| (0.25..=4.0).contains(&aspect.as_f64()))
    };
    // SAFETY: the stream and its codec parameters are valid for the
    // stream's lifetime; both fields are plain rationals.
    let (container, codec) = unsafe {
        let raw = stream.as_ptr();
        (
            (*raw).sample_aspect_ratio,
            (*(*raw).codecpar).sample_aspect_ratio,
        )
    };
    usable(container)
        .or_else(|| usable(codec))
        .filter(|aspect| (aspect.as_f64() - 1.0).abs() > 0.001)
}

/// The displayed size of a picture coded at `width` by `height` with pixels
/// of the shape `aspect` (square for `None`) and the given rotation: the
/// width stretched to square pixels, kept even, as players do; then a
/// quarter turn swaps the two.
pub(crate) fn displayed(
    width: u32,
    height: u32,
    aspect: Option<Rational>,
    degrees: i64,
) -> (u32, u32) {
    let width = match aspect {
        Some(aspect) => ((f64::from(width) * aspect.as_f64() / 2.0).round() as u32 * 2).max(2),
        None => width,
    };
    if degrees.rem_euclid(180) == 90 {
        (height, width)
    } else {
        (width, height)
    }
}

/// The platform's own AAC decoder, where FFmpeg wraps one: Apple's
/// AudioToolbox and Android's MediaCodec, whose makers license AAC. Windows
/// and Linux have none in FFmpeg, and decode on FFmpeg's.
const PLATFORM_AAC: Option<&str> = if cfg!(target_os = "macos") {
    Some("aac_at")
} else if cfg!(target_os = "android") {
    Some("aac_mediacodec")
} else {
    None
};

/// Opens the audio decoder for `stream`: for AAC the platform's own (see
/// [`PLATFORM_AAC`]), and FFmpeg's where there is none or it will not open.
/// Apple's trims an encoder's priming and ends where FFmpeg's does, to the
/// sample.
pub(crate) fn audio_decoder(
    stream: &ffmpeg::format::stream::Stream,
) -> std::result::Result<ffmpeg::codec::decoder::Audio, ffmpeg::Error> {
    begin();
    if stream.parameters().id() == ffmpeg::codec::Id::AAC
        && let Some(name) = PLATFORM_AAC
        && let Some(codec) = ffmpeg::codec::decoder::find_by_name(name)
    {
        let mut context = ffmpeg::codec::Context::from_parameters(stream.parameters())?;
        // MediaCodec counts in microseconds, and converts each packet's
        // stamp from the stream's clock and back when told it.
        // SAFETY: the context is not opened yet; a plain rational.
        unsafe {
            (*context.as_mut_ptr()).pkt_timebase = stream.time_base().into();
        }
        match context
            .decoder()
            .open_as(codec)
            .and_then(|opened| opened.audio())
        {
            Ok(decoder) => return Ok(decoder),
            Err(error) => {
                log::warn!("{name} would not open: {error}; FFmpeg's AAC decoder instead")
            }
        }
    }
    ffmpeg::codec::Context::from_parameters(stream.parameters())?
        .decoder()
        .audio()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_against_something() {
        init();
        assert!(!linked_version().is_empty());
    }

    #[test]
    fn a_quarter_turn_swaps_the_dimensions_and_a_half_turn_does_not() {
        assert_eq!(displayed(1920, 1080, None, 90), (1080, 1920));
        assert_eq!(displayed(1920, 1080, None, 270), (1080, 1920));
        assert_eq!(displayed(1920, 1080, None, 180), (1920, 1080));
        assert_eq!(displayed(1920, 1080, None, 0), (1920, 1080));
    }

    /// Wide pixels are stretched to square ones, as a player shows them:
    /// HDV's 1440 to 1920, widescreen DV's 720 to 854 (853.3, kept even),
    /// and the stretch comes before a quarter turn.
    #[test]
    fn a_picture_of_wide_pixels_is_shown_at_its_true_width() {
        let hdv = Some(Rational::new(4, 3));
        assert_eq!(displayed(1440, 1080, hdv, 0), (1920, 1080));
        assert_eq!(displayed(1440, 1080, hdv, 90), (1080, 1920));
        assert_eq!(
            displayed(720, 480, Some(Rational::new(32, 27)), 0),
            (854, 480)
        );
        assert_eq!(
            displayed(720, 480, Some(Rational::new(8, 9)), 0),
            (640, 480)
        );
    }

    #[test]
    fn rotation_filters_match_autorotate() {
        assert_eq!(rotation_filters(0), None);
        assert_eq!(rotation_filters(90), Some("transpose=clock"));
        assert_eq!(rotation_filters(180), Some("hflip,vflip"));
        assert_eq!(rotation_filters(270), Some("transpose=cclock"));
    }

    #[test]
    fn timestamps_convert_exactly() {
        let tb = ffmpeg::Rational::new(1, 30000);
        assert_eq!(seconds(1001, tb), Some(Rational::new(1001, 30000)));
        assert_eq!(seconds(5, ffmpeg::Rational::new(1, 0)), None);
        assert_eq!(av_ticks(Rational::new(3, 2)), 1_500_000);
    }

    #[test]
    fn keep_c_numbers_is_safe_across_concurrent_threads() {
        use std::sync::{Arc, Barrier};

        const THREADS: usize = 8;
        const ITERS: usize = 500;
        let barrier = Arc::new(Barrier::new(THREADS));
        let mut handles = Vec::with_capacity(THREADS);
        for _ in 0..THREADS {
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..ITERS {
                    let _ = keep_c_numbers();
                }
            }));
        }
        for handle in handles {
            handle.join().expect("thread completed cleanly");
        }
    }
}
