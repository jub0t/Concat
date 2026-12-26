// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Decoding on the platform's own video hardware.
//!
//! Every platform the app ships on has a fixed-function video decoder that
//! turns H.264 and HEVC into pictures at a fraction of what the CPU spends,
//! and libavcodec drives each of them through one door: a device context
//! from `av_hwdevice_ctx_create`, handed to the codec before it opens, and
//! a `get_format` callback that picks the device's pixel format when the
//! codec offers it. The frames then come out of the codec in the device's
//! memory, and `av_hwframe_transfer_data` copies each one back into system
//! memory, where the filtergraph in [`crate::decode`] takes over exactly as
//! it does for a software frame.
//!
//! ## What decides
//!
//! A reader's [`DecodeOptions`](crate::DecodeOptions) carries an
//! [`HwPolicy`]. The default, [`HwPolicy::Preference`], follows one
//! process-wide setting, [`set_hardware_decode`], which the window turns on
//! at start and nothing turns off, so every reader the pool, the preview,
//! the export and the thumbnails open follows it without being told. It
//! asks for the device stream by stream, only where the hardware is faster
//! ([`hardware_wins`]): not for 8-bit H.264, which the CPU decodes at twice
//! the chip's rate or better. A reader can insist on software or on a named
//! device instead, which is what the tests do.
//!
//! The device is the platform's own: VideoToolbox on macOS, D3D11VA
//! on Windows, MediaCodec on Android. VAAPI on Linux is never chosen by
//! default and only ever by name, because on an Intel i915 it has hung the
//! GPU for every process on the machine until a reboot (issue #70).
//!
//! MediaCodec goes through a different door. It is no hwaccel: FFmpeg
//! reaches it only through its own decoders, `h264_mediacodec` and the
//! rest, opened by name in place of the built-in one, which hand frames
//! back in memory with no copy to make ([`mediacodec_decoder`]). A phone
//! has few decoder sessions to give, so at most [`MEDIACODEC_READERS`]
//! readers hold one at a time and the rest decode in software.
//!
//! ## What happens when it does not work
//!
//! Everything falls back to software, and nothing a person sees changes but
//! the speed. A codec the device has no decoder for goes straight to
//! software with no message, since that is most codecs and a warning per
//! file would be noise. A device that cannot be created, a codec that will
//! not open with it, or a frame that will not copy back is a real failure,
//! logged once per process, and the reader carries on in software from the
//! frame it was at.
//!
//! ## What this is not, yet
//!
//! The frame is copied back to the CPU. On macOS the decoded picture lives
//! in an IOSurface the GPU could sample directly, and the compositor's wgpu
//! device could take it without the copy; that zero-copy path is the
//! follow-up to this module, and needs the frame to stay a hardware frame
//! all the way to the render.

use std::collections::HashMap;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, Once};
use std::time::Duration;

use ffmpeg_the_third as ffmpeg;
use ffmpeg_the_third::codec::decoder;
use ffmpeg_the_third::format::Pixel;
use ffmpeg_the_third::sys;
use ffmpeg_the_third::util::frame::video::Video;

/// A platform's video decode hardware, as libavcodec names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HwDevice {
    /// Apple's, on macOS.
    VideoToolbox,
    /// Direct3D 11 video acceleration, on Windows.
    D3d11va,
    /// Android's.
    MediaCodec,
    /// The Linux video acceleration API. Never the default; see the module
    /// doc and issue #70.
    Vaapi,
}

impl HwDevice {
    /// Every device, in the order a menu would list them.
    pub const ALL: [HwDevice; 4] = [
        HwDevice::VideoToolbox,
        HwDevice::D3d11va,
        HwDevice::MediaCodec,
        HwDevice::Vaapi,
    ];

    /// The device this binary's platform has, or `None` where there is no
    /// device worth choosing unasked: Linux, whose VAAPI is opt-in only.
    pub fn platform_default() -> Option<Self> {
        if cfg!(target_os = "macos") {
            Some(HwDevice::VideoToolbox)
        } else if cfg!(target_os = "windows") {
            Some(HwDevice::D3d11va)
        } else if cfg!(target_os = "android") {
            Some(HwDevice::MediaCodec)
        } else {
            None
        }
    }

    /// What the device is called on a label.
    pub fn label(self) -> &'static str {
        match self {
            HwDevice::VideoToolbox => "VideoToolbox",
            HwDevice::D3d11va => "Direct3D 11",
            HwDevice::MediaCodec => "MediaCodec",
            HwDevice::Vaapi => "VAAPI",
        }
    }

    /// What libavcodec calls the device: the name `-hwaccel` takes.
    pub fn name(self) -> &'static str {
        match self {
            HwDevice::VideoToolbox => "videotoolbox",
            HwDevice::D3d11va => "d3d11va",
            HwDevice::MediaCodec => "mediacodec",
            HwDevice::Vaapi => "vaapi",
        }
    }

    /// Whether the linked FFmpeg was built with this device at all. A
    /// device that is not here cannot be created, whatever the platform.
    pub fn linked(self) -> bool {
        crate::ffi::init();
        let wanted = self.av_type();
        let mut kind = sys::AVHWDeviceType::NONE;
        loop {
            // SAFETY: iterating a static table; NONE ends it.
            kind = unsafe { sys::av_hwdevice_iterate_types(kind) };
            if kind == sys::AVHWDeviceType::NONE {
                return false;
            }
            if kind == wanted {
                return true;
            }
        }
    }

    fn av_type(self) -> sys::AVHWDeviceType {
        match self {
            HwDevice::VideoToolbox => sys::AVHWDeviceType::VIDEOTOOLBOX,
            HwDevice::D3d11va => sys::AVHWDeviceType::D3D11VA,
            HwDevice::MediaCodec => sys::AVHWDeviceType::MEDIACODEC,
            HwDevice::Vaapi => sys::AVHWDeviceType::VAAPI,
        }
    }
}

/// How a reader chooses between the hardware and the CPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HwPolicy {
    /// Follow the process-wide preference; see [`set_hardware_decode`].
    /// The default, and what every reader the app opens uses.
    #[default]
    Preference,
    /// Software, whatever the preference says.
    Software,
    /// This device, whatever the preference says; software if it fails.
    Device(HwDevice),
}

impl HwPolicy {
    /// The device this policy asks for right now, or `None` for software.
    pub fn device(self) -> Option<HwDevice> {
        match self {
            HwPolicy::Preference => hardware_device(),
            HwPolicy::Software => None,
            HwPolicy::Device(device) => (!decode_switched_off()).then_some(device),
        }
    }

    /// The device this policy asks for a stream of `codec` in `format`:
    /// [`HwPolicy::device`], except that the preference asks only where
    /// the hardware is the faster road; see [`hardware_wins`]. A named
    /// device is asked for whatever the stream.
    ///
    /// `single`: the reader decodes keyframes only, one picture at a time,
    /// where what counts is how soon each comes out and not how many a
    /// second - and the chip wins that for every codec it has. A 4K H.264
    /// keyframe took the CPU 100 to 270 ms on one core, frame threads
    /// being no use to a reader that skips the frames between; the chip
    /// takes a few. `hardware_wins` is a measure of throughput.
    pub fn device_for(
        self,
        codec: ffmpeg::codec::Id,
        format: Pixel,
        single: bool,
    ) -> Option<HwDevice> {
        match self {
            HwPolicy::Preference => hardware_device().filter(|device| {
                (single && *device != HwDevice::MediaCodec) || hardware_wins(*device, codec, format)
            }),
            HwPolicy::Software | HwPolicy::Device(_) => self.device(),
        }
    }
}

/// Whether `device` decodes a stream of `codec` in `format` faster than
/// the CPU does, counting the copy back to memory every hardware frame
/// still pays (see the module's last section).
///
/// Measured on an M5, 4K frames a second, software on every core against
/// VideoToolbox: H.264 114 against 56, 8-bit HEVC 164 against 132, 10-bit
/// HEVC 58 against 117, ProRes 422 78 against 108. H.264 is so cheap in
/// software that the chip, plus the copy, loses by half, and 1080p the same
/// (493 against 144). Everything heavier wins on the hardware, and even at
/// parity the hardware leaves the cores to the rest of the app: 8-bit HEVC
/// took 0.9 of a core on the chip and 6.8 on the CPU. So the chip takes
/// everything but 8-bit H.264; a codec it has no decoder for goes to
/// software regardless, as before.
///
/// A phone's cores are no match for its decoder, and MediaCodec takes
/// everything [`mediacodec_decoder`] has a decoder for.
pub fn hardware_wins(device: HwDevice, codec: ffmpeg::codec::Id, format: Pixel) -> bool {
    hardware_wins_with_vaapi_opt_in(device, codec, format, vaapi_h264_opt_in())
}

fn vaapi_h264_opt_in() -> bool {
    cfg!(target_os = "linux") && std::env::var("CONCAT_VAAPI").as_deref() == Ok("1")
}

fn hardware_wins_with_vaapi_opt_in(
    device: HwDevice,
    codec: ffmpeg::codec::Id,
    format: Pixel,
    vaapi_opt_in: bool,
) -> bool {
    // Only the experimental profile is H.264-only. Preserve the existing
    // policy for an explicitly selected VA-API device on newer hardware.
    if device == HwDevice::Vaapi && vaapi_opt_in {
        return codec == ffmpeg::codec::Id::H264
            && matches!(format, Pixel::YUV420P | Pixel::YUVJ420P);
    }

    if device == HwDevice::MediaCodec {
        return mediacodec_decoder(codec, format).is_some();
    }
    codec != ffmpeg::codec::Id::H264 || deep(format)
}

/// Whether `format` carries more than eight bits a sample.
pub(crate) fn deep(format: Pixel) -> bool {
    // SAFETY: a descriptor points into libavutil's static table, and every
    // pixel format has at least one component.
    format
        .descriptor()
        .is_some_and(|descriptor| unsafe { (*descriptor.as_ptr()).comp[0].depth } > 8)
}

/// The libavcodec decoder that drives MediaCodec for a stream of `codec`
/// in `format`, or `None` where the stream stays in software.
///
/// MediaCodec is not a hwaccel the way the desktop devices are: FFmpeg's
/// own H.264 and HEVC decoders know nothing of it, and a device context
/// handed to them changes nothing. It is a set of separate decoders, one
/// per codec, opened by name, which feed the packets to the phone's chip
/// and, with no output surface, hand back each picture in memory as NV12
/// or planar 4:2:0 with the chip's stride and crop already undone -
/// frames the filtergraph takes as it takes a software decoder's.
///
/// Eight-bit 4:2:0 only. Ten-bit HEVC comes back from the chip as P010,
/// which FFmpeg's wrapper has no mapping for (it fails), or squeezed to
/// eight bits by some vendors (which would quietly lose the HDR the deep
/// path keeps); it stays in software until that is settled on a phone.
/// VP8, MPEG-4 Part 2 and MPEG-2 have wrappers too, but are rare on a
/// phone and cheap in software. AV1 goes to the chip, or to the
/// platform's own software decoder where the chip has none: this FFmpeg
/// has no AV1 decoder of its own.
pub fn mediacodec_decoder(codec: ffmpeg::codec::Id, format: Pixel) -> Option<&'static str> {
    use ffmpeg::codec::Id;
    if !matches!(format, Pixel::YUV420P | Pixel::YUVJ420P) {
        return None;
    }
    match codec {
        Id::H264 => Some("h264_mediacodec"),
        Id::HEVC => Some("hevc_mediacodec"),
        Id::VP9 => Some("vp9_mediacodec"),
        Id::AV1 => Some("av1_mediacodec"),
        _ => None,
    }
}

/// Readers decoding on MediaCodec at once, at most; the rest decode in
/// software.
///
/// A phone has a fixed budget of decoder sessions - a count, and under it
/// a ceiling on pixels a second across all of them, which a mid-range
/// chip spends on two or three 4K streams. Past it, `configure` fails and
/// the reader falls back anyway, but only after the attempt; and every
/// session spent on a reader sitting idle in the pool is one the camera,
/// the export's MediaCodec encoder or another app cannot have. Concat
/// keeps up to eight warm readers plus the filmstrip's and the export's,
/// while what a person watches needs few at once: the clip under the
/// playhead, the next one ready at a cut, and one more for a layer over
/// them or a scrub elsewhere. So three; the fourth reader on decodes on
/// the CPU as before, and a seat comes free when its reader closes or
/// falls back.
pub const MEDIACODEC_READERS: usize = 3;

/// A bounded count of readers holding something scarce.
pub(crate) struct Seats {
    taken: AtomicUsize,
    limit: usize,
}

impl Seats {
    pub(crate) const fn new(limit: usize) -> Self {
        Self {
            taken: AtomicUsize::new(0),
            limit,
        }
    }

    /// A seat, or `None` when all of them are taken. The seat is given
    /// back when it drops.
    pub(crate) fn take(&'static self) -> Option<Seat> {
        self.taken
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |taken| {
                (taken < self.limit).then_some(taken + 1)
            })
            .ok()
            .map(|_| Seat { seats: self })
    }

    /// How many seats are taken right now.
    #[cfg(test)]
    pub(crate) fn taken(&self) -> usize {
        self.taken.load(Ordering::Acquire)
    }
}

/// One taken seat; see [`Seats`].
pub(crate) struct Seat {
    seats: &'static Seats,
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.seats.taken.fetch_sub(1, Ordering::AcqRel);
    }
}

impl std::fmt::Debug for Seat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Seat")
    }
}

/// The readers on MediaCodec; see [`MEDIACODEC_READERS`].
static MEDIACODEC_SEATS: Seats = Seats::new(MEDIACODEC_READERS);

/// A seat on MediaCodec for a reader about to open one of its decoders,
/// or `None` when [`MEDIACODEC_READERS`] already have one - said once a
/// process, since a busy timeline says it all the time.
pub(crate) fn mediacodec_seat() -> Option<Seat> {
    let seat = MEDIACODEC_SEATS.take();
    if seat.is_none() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            log::info!(
                "{MEDIACODEC_READERS} readers already decode on MediaCodec; more decode in software"
            );
        });
    }
    seat
}

/// The frame threads a reader decoding on a hwaccel device runs, at most.
///
/// The chip decodes; a thread only parses the next picture's headers and
/// queues it. On an M5 a 4K 10-bit HEVC file read through VideoToolbox in
/// 1.17 s on one thread and 1.19 s on eight, and 1080p 8-bit HEVC in 1.84 s
/// against 1.86 s. Yet each frame thread is one more picture the device
/// holds for the life of the decoder (see [`surface_bytes`]): eight of
/// them were 200 MB of a Direct3D 11 4K 10-bit reader. Two keeps one
/// picture queued while the last one is copied back.
pub(crate) const DEVICE_FRAME_THREADS: u16 = 2;

/// What a hwaccel decoder on `device` holds on the card from the moment it
/// opens, in bytes: zero where the device's pictures come from a pool that
/// grows as it is used (VideoToolbox's, MediaCodec's).
///
/// Direct3D 11 and VAAPI decode into one array of pictures allocated in
/// full when the codec meets its first frame, sized as FFmpeg 8.1 sizes it
/// (`ff_dxva2_common_frame_params`, `ff_decode_get_hw_frames_ctx`): one
/// work picture, the stream's references - sixteen for H.264 and HEVC,
/// eight for VP9 and AV1, two for the rest - three more work pictures, and
/// one a frame thread. Each is the coded size rounded up to 128 for HEVC
/// and AV1 and to 16 otherwise, in NV12, or P010 for ten bits. A 1080p
/// HEVC reader on eight threads held 28 such pictures, 93 MB; a 4K 10-bit
/// one, 700 MB. Nothing counted them, and a scrub across a timeline of
/// such clips filled a 2 GB card until every draw was refused (#873).
pub(crate) fn surface_bytes(
    device: HwDevice,
    codec: ffmpeg::codec::Id,
    (width, height): (u32, u32),
    deep: bool,
    frame_threads: u16,
) -> u64 {
    use ffmpeg::codec::Id;
    if !matches!(device, HwDevice::D3d11va | HwDevice::Vaapi) {
        return 0;
    }
    let align = if matches!(codec, Id::HEVC | Id::AV1) {
        128
    } else {
        16
    };
    let references = match codec {
        Id::H264 | Id::HEVC => 16,
        Id::VP9 | Id::AV1 => 8,
        _ => 2,
    };
    let threads = if frame_threads > 1 {
        u64::from(frame_threads)
    } else {
        0
    };
    let pictures = 1 + references + 3 + threads;
    let rounded = |side: u32| u64::from(side.div_ceil(align) * align);
    let sample = if deep { 2 } else { 1 };
    // Luma, and chroma at half the height: a sample and a half a pixel.
    let picture = rounded(width) * rounded(height) * sample * 3 / 2;
    pictures * picture
}

/// What the card has for this process at one moment, as the window's
/// graphics device reads it: the driver's budget and what the process
/// uses of it now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardRoom {
    /// What the driver lets this process have of the card's own memory.
    /// It shrinks as other programs take theirs.
    pub budget: u64,
    /// What this process holds of it now, every device it has opened -
    /// the window's, the compositor's, the decoders' - together.
    pub usage: u64,
}

/// What reads [`CardRoom`] when a reader asks for the device; see
/// [`set_card_room`].
type RoomReader = Box<dyn Fn() -> Option<CardRoom> + Send + Sync>;

static CARD_ROOM: std::sync::RwLock<Option<RoomReader>> = std::sync::RwLock::new(None);

/// What every hwaccel decoder open now holds on the card, by
/// [`surface_bytes`].
static CHARGED: AtomicU64 = AtomicU64::new(0);

/// Tells the decoders how to read the card's room, which the window can
/// and this crate cannot: it holds the graphics adapter. Until it is set,
/// or where it reads nothing, readers open on the device as they always
/// have.
pub fn set_card_room(reader: impl Fn() -> Option<CardRoom> + Send + Sync + 'static) {
    if let Ok(mut slot) = CARD_ROOM.write() {
        *slot = Some(Box::new(reader));
    }
}

/// The share of the card's budget the decoders may hold between them: what
/// leaves the rest to the window, the compositor's layers - a fifth, at
/// most - and the effects.
const DECODER_SHARE: (u64, u64) = (3, 8);

/// What the process may hold of the card's budget, all told, once a new
/// decoder has opened: the driver refuses past it, and other programs
/// push the budget down while Concat runs.
const CARD_CEILING: (u64, u64) = (7, 8);

/// Whether a decoder holding `bytes` may open on a card with `room`, while
/// the decoders open now hold `charged`. See [`charge`].
fn fits(room: CardRoom, charged: u64, bytes: u64) -> bool {
    let share = |(over, under): (u64, u64)| room.budget / under * over;
    charged.saturating_add(bytes) <= share(DECODER_SHARE)
        && room.usage.saturating_add(bytes) <= share(CARD_CEILING)
}

/// The card's memory a hwaccel decoder holds, given back when it drops.
pub(crate) struct Charge {
    bytes: u64,
}

impl Drop for Charge {
    fn drop(&mut self) {
        CHARGED.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

impl std::fmt::Debug for Charge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Charge({})", self.bytes)
    }
}

/// The card's memory for a decoder that will hold `bytes` of it, or `None`
/// when that would take the decoders past their share of the card or the
/// process past its ceiling (see [`DECODER_SHARE`], [`CARD_CEILING`]):
/// that reader decodes on the CPU instead, which is slower but never takes
/// the picture down with it. Said once a process. A decoder that holds
/// nothing up front, or a card whose room cannot be read, is let through.
pub(crate) fn charge(bytes: u64) -> Option<Charge> {
    if bytes == 0 {
        return Some(Charge { bytes: 0 });
    }
    let room = CARD_ROOM
        .read()
        .ok()
        .and_then(|reader| reader.as_ref().and_then(|read| read()));
    let Some(room) = room else {
        CHARGED.fetch_add(bytes, Ordering::AcqRel);
        return Some(Charge { bytes });
    };
    let admitted = CHARGED
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |charged| {
            fits(room, charged, bytes).then_some(charged + bytes)
        })
        .ok();
    match admitted {
        Some(_) => Some(Charge { bytes }),
        None => {
            static ONCE: Once = Once::new();
            ONCE.call_once(|| {
                let mb = |bytes: u64| bytes as f64 / (1024.0 * 1024.0);
                log::info!(
                    "hardware: a decoder of {:.0} MB would not fit on the card (budget {:.0} MB, \
                     Concat uses {:.0} MB, decoders hold {:.0} MB); readers past it decode on the CPU",
                    mb(bytes),
                    mb(room.budget),
                    mb(room.usage),
                    mb(CHARGED.load(Ordering::Acquire)),
                );
            });
            None
        }
    }
}

/// How long a MediaCodec decoder has to give its first picture the first
/// time it is tried. A phone's chip gives it in tens of milliseconds and
/// the platform's software decoders in a few hundred; the wait is only
/// ever spent in full on a decoder that is never going to answer.
pub const MEDIACODEC_FIRST_PICTURE: Duration = Duration::from_secs(2);

/// What each MediaCodec decoder did the first time this process tried
/// it: gave a picture, or did not.
///
/// The first try matters because a platform decoder that wedges does not
/// fail, it hangs: FFmpeg's wrapper waits for an input or an output
/// buffer that never comes, in a loop inside `avcodec_send_packet` that
/// nothing outside it can break. The emulator's own goldfish H.264
/// decoder does exactly that with no host GPU, and a reader that met it
/// froze the preview for good. So each decoder is tried once, off to the
/// side with a deadline (see [`MEDIACODEC_FIRST_PICTURE`]), before any
/// reader trusts it.
pub(crate) struct Verdicts {
    said: Mutex<Vec<(&'static str, bool)>>,
}

impl Verdicts {
    pub(crate) const fn new() -> Self {
        Self {
            said: Mutex::new(Vec::new()),
        }
    }

    /// Whether `name` works: what it did when first tried, or, the first
    /// time, what `try_it` finds - once, with every other reader asking
    /// meanwhile waiting for the answer rather than trying it again.
    pub(crate) fn works(&self, name: &'static str, try_it: impl FnOnce() -> bool) -> bool {
        let mut said = self
            .said
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(&(_, works)) = said.iter().find(|(said, _)| *said == name) {
            return works;
        }
        let works = try_it();
        said.push((name, works));
        works
    }

    /// Records what a try found after its deadline had passed: a decoder
    /// that was only slow the first time - a phone just woken, a codec
    /// service starting cold - is trusted from here on. Waits for the
    /// first verdict to be written, so the late one is the one that stays.
    pub(crate) fn amend(&self, name: &'static str, works: bool) {
        let mut said = self
            .said
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match said.iter_mut().find(|(said, _)| *said == name) {
            Some(verdict) => verdict.1 = works,
            None => said.push((name, works)),
        }
    }
}

/// Every MediaCodec decoder's first try; see [`Verdicts`].
static MEDIACODEC_VERDICTS: Verdicts = Verdicts::new();

/// Whether MediaCodec's `name` can be trusted with a reader: what it did
/// the first time `try_it` tried it in this process. A decoder that did
/// not give a picture in time is said once and not tried again, unless
/// that first try answers late; see [`mediacodec_answered`].
pub(crate) fn mediacodec_works(name: &'static str, try_it: impl FnOnce() -> bool) -> bool {
    MEDIACODEC_VERDICTS.works(name, || {
        let works = try_it();
        if !works {
            log::warn!(
                "MediaCodec's {name} gave no picture within {:?}; that codec decodes in software",
                MEDIACODEC_FIRST_PICTURE
            );
        }
        works
    })
}

/// What a first try of `name` found once it finished, deadline or not;
/// see [`Verdicts::amend`].
pub(crate) fn mediacodec_answered(name: &'static str, works: bool) {
    MEDIACODEC_VERDICTS.amend(name, works);
}

/// Writes down, once per decoder, that a reader really is decoding on the
/// platform's decoder through `name`: the chip is said to be in use only
/// once a codec has opened on it.
pub(crate) fn note_wrapped(device: HwDevice, name: &'static str) {
    static SAID: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !said.contains(&name) {
        said.push(name);
        log::info!("video decode on {} through {name}", device.label());
    }
}

/// The process-wide preference: `0` for software, else one past the
/// device's index in [`HwDevice::ALL`]. An atomic rather than a lock
/// because every `Decoder::open` reads it.
static PREFERENCE: AtomicU8 = AtomicU8::new(0);

/// Turns hardware decode on or off for every reader opened from now on
/// that follows the preference, which is all of them unless they say
/// otherwise. On means the platform's own device, so on Linux it means
/// nothing until [`set_hardware_device`] names one. Readers already open
/// keep whatever they opened with.
pub fn set_hardware_decode(on: bool) {
    set_hardware_device(if on {
        HwDevice::platform_default()
    } else {
        None
    });
}

/// Whether the preference is currently for a device.
pub fn hardware_decode() -> bool {
    hardware_device().is_some()
}

/// Names the device readers that follow the preference should use, or
/// `None` for software. The way to opt into VAAPI.
pub fn set_hardware_device(device: Option<HwDevice>) {
    let code = device.map_or(0, |device| {
        HwDevice::ALL
            .iter()
            .position(|candidate| *candidate == device)
            .map_or(0, |index| index as u8 + 1)
    });
    PREFERENCE.store(code, Ordering::Relaxed);
}

/// The device the preference names, or `None` for software - always,
/// where the environment switches hardware decode off (see
/// [`decode_switched_off`]).
pub fn hardware_device() -> Option<HwDevice> {
    if decode_switched_off() {
        return None;
    }
    if vaapi_h264_opt_in() {
        return Some(HwDevice::Vaapi);
    }

    match PREFERENCE.load(Ordering::Relaxed) {
        0 => None,
        code => HwDevice::ALL.get(usize::from(code) - 1).copied(),
    }
}

/// Whether `CONCAT_HARDWARE_DECODE=0` switches hardware decode off for
/// the process: every reader decodes in software, whatever the
/// preference or a reader's own policy asks, and no decode device is
/// created at all. For CI's diagnostic runs, which set it to see whether
/// a failure goes with the decoder on the graphics chip, and for a
/// machine whose driver fails when one is opened; it mirrors
/// `CONCAT_HARDWARE_ENCODE=0`. Read once.
fn decode_switched_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        let off = switched_off_by(std::env::var_os("CONCAT_HARDWARE_DECODE"));
        if off {
            log::warn!("video decode in software alone, as CONCAT_HARDWARE_DECODE=0 asks");
        }
        off
    })
}

/// [`decode_switched_off`] for the variable's value, `None` when unset.
fn switched_off_by(value: Option<std::ffi::OsString>) -> bool {
    value.is_some_and(|value| value.to_string_lossy().trim() == "0")
}

/// One created device context: a reference to libavutil's
/// `AVHWDeviceContext`, shared by every reader on the device.
pub(crate) struct Device {
    kind: HwDevice,
    context: *mut sys::AVBufferRef,
}

// SAFETY: an AVBufferRef's count is atomic and the device context behind
// it is immutable once created; libavcodec itself shares one device across
// its decoding threads. The reference is only ever cloned or dropped here
// and read by the codec.
unsafe impl Send for Device {}
unsafe impl Sync for Device {}

impl Device {
    fn create(kind: HwDevice) -> Result<Self, ffmpeg::Error> {
        let mut context: *mut sys::AVBufferRef = ptr::null_mut();
        // SAFETY: the out-pointer is a valid local; a null device name and
        // no options ask for the platform's default device, which is the
        // only one a laptop has.
        let ret = unsafe {
            sys::av_hwdevice_ctx_create(
                &mut context,
                kind.av_type(),
                ptr::null(),
                ptr::null_mut(),
                0,
            )
        };
        if ret < 0 || context.is_null() {
            return Err(ffmpeg::Error::from(ret));
        }
        Ok(Self { kind, context })
    }

    /// Which device this is.
    pub(crate) fn kind(&self) -> HwDevice {
        self.kind
    }

    /// The pixel format `codec` decodes to on this device, if it can
    /// decode on it at all.
    fn pixel_format(&self, codec: &ffmpeg::Codec) -> Option<Pixel> {
        hardware_format(codec.as_ptr(), self.kind.av_type()).map(Pixel::from)
    }

    /// Hands the codec context this device, before it opens. Returns the
    /// device's pixel format and the decoder to open the context with when
    /// the codec can decode on it, and `None`,
    /// having touched nothing, when it cannot: that codec is a software
    /// one whatever the preference.
    pub(crate) fn attach(
        &self,
        context: &mut ffmpeg::codec::Context,
    ) -> Option<(Pixel, ffmpeg::Codec)> {
        let codec = device_decoder(context.id())?;
        let format = self.pixel_format(&codec)?;
        // SAFETY: the context is not opened yet. The codec takes its own
        // reference to the device and releases it when it closes.
        unsafe {
            let raw = context.as_mut_ptr();
            (*raw).hw_device_ctx = sys::av_buffer_ref(self.context);
            if (*raw).hw_device_ctx.is_null() {
                return None;
            }
            (*raw).get_format = Some(pick_format);
        }
        Some((format, codec))
    }
}

impl Clone for Device {
    fn clone(&self) -> Self {
        // SAFETY: a new reference to a live buffer; null only when out of
        // memory, which is not a case this process survives anyway.
        let context = unsafe { sys::av_buffer_ref(self.context) };
        assert!(!context.is_null(), "out of memory cloning a device context");
        Self {
            kind: self.kind,
            context,
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: our own reference, released once.
        unsafe { sys::av_buffer_unref(&mut self.context) };
    }
}

/// Set once this machine's chip has turned an AV1 stream down.
static NO_AV1: AtomicBool = AtomicBool::new(false);

/// The decoder that drives a desktop device for a stream of `codec`: the
/// one libavcodec opens unasked, except for AV1. That one is dav1d, which
/// knows no device; FFmpeg's own `av1` decoder does nothing but drive one.
/// A 4K AV1 video took dav1d thirteen times the processor time it takes the
/// chip of an M5, and played with half its frames skipped.
///
/// `None` for AV1 once the chip has turned a stream of it down - chips from
/// before about 2020 have no AV1 - so that each reader after does not ask.
fn device_decoder(codec: ffmpeg::codec::Id) -> Option<ffmpeg::Codec> {
    if codec != ffmpeg::codec::Id::AV1 {
        return decoder::find(codec);
    }
    if NO_AV1.load(Ordering::Relaxed) {
        return None;
    }
    decoder::find_by_name("av1")
}

/// Notes that the chip gave not one picture of an AV1 stream; see
/// [`device_decoder`].
pub(crate) fn note_no_av1() {
    if !NO_AV1.swap(true, Ordering::Relaxed) {
        log::info!("the video chip gave no picture of an AV1 stream; AV1 decodes on the CPU");
    }
}

/// The devices created so far, one per kind, and the kinds that could not
/// be: a device that failed once is not tried again, and not logged again.
static DEVICES: Mutex<Option<HashMap<HwDevice, Option<Device>>>> = Mutex::new(None);

/// The process's device of this kind, created on first use, or `None`
/// when the platform has none to give.
pub(crate) fn device(kind: HwDevice) -> Option<Device> {
    if decode_switched_off() {
        return None;
    }
    crate::ffi::init();
    let mut guard = DEVICES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let devices = guard.get_or_insert_with(HashMap::new);
    devices
        .entry(kind)
        .or_insert_with(|| match Device::create(kind) {
            Ok(device) => {
                log::info!("video decode on {}", kind.label());
                Some(device)
            }
            Err(error) => {
                log::warn!(
                    "{} is not available, decoding in software: {error}",
                    kind.label()
                );
                None
            }
        })
        .clone()
}

/// The pixel format `codec` decodes to on a device of type `kind`, from
/// its table of hardware configurations, or `None` when the table has no
/// entry for the device.
fn hardware_format(
    codec: *const sys::AVCodec,
    kind: sys::AVHWDeviceType,
) -> Option<sys::AVPixelFormat> {
    if codec.is_null() {
        return None;
    }
    let mut index = 0;
    loop {
        // SAFETY: the codec is a static libavcodec table entry, and the
        // config table is walked by index until a null ends it.
        let config = unsafe { sys::avcodec_get_hw_config(codec, index) };
        if config.is_null() {
            return None;
        }
        // SAFETY: non-null, and static like the codec.
        let config = unsafe { &*config };
        if config.device_type == kind
            && config.methods & sys::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX.0 as libc::c_int != 0
        {
            return Some(config.pix_fmt);
        }
        index += 1;
    }
}

/// The codec's `get_format`: the device's pixel format when the codec
/// offers it, else what libavcodec would have picked on its own. The
/// codec calls this again, without the device's format, when setting the
/// device up for the stream failed, and that second call is how a stream
/// the hardware refuses ends up decoding in software with no help from us.
unsafe extern "C" fn pick_format(
    context: *mut sys::AVCodecContext,
    formats: *const sys::AVPixelFormat,
) -> sys::AVPixelFormat {
    // SAFETY: libavcodec hands a live context and a NONE-terminated list.
    unsafe {
        let device = (*context).hw_device_ctx;
        let wanted = if device.is_null() {
            None
        } else {
            let kind = (*((*device).data as *const sys::AVHWDeviceContext)).type_;
            hardware_format((*context).codec, kind)
        };
        if let Some(wanted) = wanted {
            let mut cursor = formats;
            while *cursor != sys::AVPixelFormat::NONE {
                if *cursor == wanted {
                    return wanted;
                }
                cursor = cursor.add(1);
            }
        }
        sys::avcodec_default_get_format(context, formats)
    }
}

/// Copies a frame out of the device's memory into a fresh software frame,
/// in whatever format the device hands back (NV12, for the most part), with
/// its timestamp and colour tags intact.
pub(crate) fn download(frame: &Video) -> Result<Video, ffmpeg::Error> {
    let mut copy = Video::empty();
    // SAFETY: both frames are live; the destination is empty, so the
    // transfer allocates it in the device's first software format.
    unsafe {
        let ret = sys::av_hwframe_transfer_data(copy.as_mut_ptr(), frame.as_ptr(), 0);
        if ret < 0 {
            return Err(ffmpeg::Error::from(ret));
        }
        let ret = sys::av_frame_copy_props(copy.as_mut_ptr(), frame.as_ptr());
        if ret < 0 {
            return Err(ffmpeg::Error::from(ret));
        }
    }
    Ok(copy)
}

/// Writes down, once per process, that a reader gave up on the hardware
/// and why. Once, because the reason is the same for every file after the
/// first and the log is a person's, not a profiler's.
pub(crate) fn note_fallback(device: HwDevice, stage: &str, detail: &str) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        log::warn!(
            "{} could not {stage}; decoding in software from here on: {detail}",
            device.label()
        );
    });
}

/// The name libavutil gives a device type.
#[cfg(test)]
fn type_name(kind: HwDevice) -> String {
    // SAFETY: a pointer to a static string, or null for an unknown type.
    let raw = unsafe { sys::av_hwdevice_get_type_name(kind.av_type()) };
    if raw.is_null() {
        return kind.name().to_owned();
    }
    // SAFETY: checked non-null; a NUL-terminated static string.
    unsafe { std::ffi::CStr::from_ptr(raw) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The card's memory a Direct3D 11 reader holds is FFmpeg's own count
    /// of pictures at the rounded coded size: 1080p HEVC on eight frame
    /// threads 28 pictures of 1920x1152 NV12, 4K 10-bit HEVC on the two a
    /// device reader now runs 22 of 3840x2176 P010, a keyframe reader no
    /// thread's picture. A pool that grows as it is used holds nothing up
    /// front.
    #[test]
    fn a_decoder_holds_the_pictures_ffmpeg_allocates_for_it() {
        use ffmpeg::codec::Id;
        let d3d = HwDevice::D3d11va;
        assert_eq!(
            surface_bytes(d3d, Id::HEVC, (1920, 1080), false, 8),
            28 * 1920 * 1152 * 3 / 2
        );
        assert_eq!(
            surface_bytes(d3d, Id::HEVC, (3840, 2160), true, DEVICE_FRAME_THREADS),
            22 * 3840 * 2176 * 2 * 3 / 2
        );
        assert_eq!(
            surface_bytes(d3d, Id::H264, (1920, 1080), false, 0),
            20 * 1920 * 1088 * 3 / 2
        );
        assert_eq!(
            surface_bytes(d3d, Id::VP9, (1280, 720), false, 1),
            12 * 1280 * 720 * 3 / 2
        );
        assert_eq!(
            surface_bytes(HwDevice::VideoToolbox, Id::HEVC, (3840, 2160), true, 8),
            0
        );
        assert_eq!(
            surface_bytes(HwDevice::MediaCodec, Id::HEVC, (3840, 2160), true, 8),
            0
        );
    }

    /// On #873's card - a 1.63 GB budget - the decoders stop at three
    /// eighths of it between them, and none opens that would take the
    /// process past seven eighths: one 4K 10-bit HEVC reader fits, a
    /// second does not, and a card already near full takes none.
    #[test]
    fn decoders_open_on_the_card_only_while_it_has_room() {
        use ffmpeg::codec::Id;
        const MB: u64 = 1024 * 1024;
        let reader = surface_bytes(
            HwDevice::D3d11va,
            Id::HEVC,
            (3840, 2160),
            true,
            DEVICE_FRAME_THREADS,
        );
        let room = CardRoom {
            budget: 1669 * MB,
            usage: 170 * MB,
        };
        assert!(fits(room, 0, reader), "the first fits");
        let held = CardRoom {
            usage: room.usage + reader,
            ..room
        };
        assert!(!fits(held, reader, reader), "the second is past the share");
        let small = surface_bytes(HwDevice::D3d11va, Id::HEVC, (1920, 1080), false, 2);
        assert!(
            fits(held, reader, small),
            "a 1080p one still fits beside it"
        );
        let full = CardRoom {
            usage: 1400 * MB,
            ..room
        };
        assert!(!fits(full, 0, small), "a card near its ceiling takes none");
    }

    /// The CPU keeps 8-bit H.264, which it decodes faster than the chip
    /// can hand frames back; everything heavier goes to the chip, and a
    /// phone sends it everything.
    #[test]
    fn the_hardware_takes_what_it_decodes_faster() {
        use ffmpeg::codec::Id;
        let vt = HwDevice::VideoToolbox;
        assert!(!hardware_wins(vt, Id::H264, Pixel::YUV420P));
        assert!(!hardware_wins(HwDevice::D3d11va, Id::H264, Pixel::YUV420P));
        assert!(hardware_wins(vt, Id::H264, Pixel::YUV420P10LE));
        assert!(hardware_wins(vt, Id::HEVC, Pixel::YUV420P));
        assert!(hardware_wins(vt, Id::HEVC, Pixel::YUV420P10LE));
        assert!(hardware_wins(vt, Id::PRORES, Pixel::YUV422P10LE));
        let phone = HwDevice::MediaCodec;
        assert!(hardware_wins(phone, Id::H264, Pixel::YUV420P));
        assert!(hardware_wins(phone, Id::HEVC, Pixel::YUVJ420P));
        assert!(hardware_wins(phone, Id::AV1, Pixel::YUV420P));
        // Ten bits and 4:2:2 stay on the CPU, and so do codecs it has no
        // decoder for here.
        assert!(!hardware_wins(phone, Id::HEVC, Pixel::YUV420P10LE));
        assert!(!hardware_wins(phone, Id::H264, Pixel::YUV422P));
        assert!(!hardware_wins(phone, Id::PRORES, Pixel::YUV422P10LE));
        assert!(!hardware_wins(phone, Id::MPEG4, Pixel::YUV420P));
    }

    #[test]
    fn vaapi_opt_in_does_not_change_the_existing_decoder_policy() {
        use ffmpeg::codec::Id;
        let va = HwDevice::Vaapi;
        assert!(hardware_wins_with_vaapi_opt_in(
            va,
            Id::H264,
            Pixel::YUV420P,
            true
        ));
        assert!(hardware_wins_with_vaapi_opt_in(
            va,
            Id::H264,
            Pixel::YUVJ420P,
            true
        ));
        assert!(!hardware_wins_with_vaapi_opt_in(
            va,
            Id::H264,
            Pixel::YUV420P10LE,
            true
        ));
        assert!(!hardware_wins_with_vaapi_opt_in(
            va,
            Id::HEVC,
            Pixel::YUV420P,
            true
        ));
        assert!(!hardware_wins_with_vaapi_opt_in(
            va,
            Id::H264,
            Pixel::YUV420P,
            false
        ));
        assert!(hardware_wins_with_vaapi_opt_in(
            va,
            Id::HEVC,
            Pixel::YUV420P,
            false
        ));
        assert!(hardware_wins_with_vaapi_opt_in(
            va,
            Id::H264,
            Pixel::YUV420P10LE,
            false
        ));
        assert!(!hardware_wins_with_vaapi_opt_in(
            HwDevice::VideoToolbox,
            Id::H264,
            Pixel::YUV420P,
            true
        ));
    }

    /// MediaCodec's decoders are opened by name, never found by codec id:
    /// the built-in H.264 decoder has no MediaCodec entry at all, which is
    /// how every phone decoded on its CPU while the log said otherwise.
    #[test]
    fn mediacodec_decoders_are_the_named_wrappers() {
        use ffmpeg::codec::Id;
        assert_eq!(
            mediacodec_decoder(Id::H264, Pixel::YUV420P),
            Some("h264_mediacodec")
        );
        assert_eq!(
            mediacodec_decoder(Id::HEVC, Pixel::YUV420P),
            Some("hevc_mediacodec")
        );
        assert_eq!(mediacodec_decoder(Id::HEVC, Pixel::YUV420P10LE), None);
        crate::ffi::init();
        let h264 = decoder::find(Id::H264).expect("an H.264 decoder");
        assert_eq!(
            hardware_format(h264.as_ptr(), sys::AVHWDeviceType::MEDIACODEC),
            None,
            "the built-in decoder has grown a MediaCodec hwaccel; revisit"
        );
    }

    #[test]
    fn seats_run_out_and_come_back() {
        static SEATS: Seats = Seats::new(2);
        let first = SEATS.take().expect("a seat");
        let second = SEATS.take().expect("a second seat");
        assert!(SEATS.take().is_none(), "two is the limit");
        assert_eq!(SEATS.taken(), 2);
        drop(first);
        assert_eq!(SEATS.taken(), 1);
        let third = SEATS.take().expect("the freed seat");
        assert!(SEATS.take().is_none());
        drop((second, third));
        assert_eq!(SEATS.taken(), 0);
    }

    /// A decoder is tried once; its verdict stands, good or bad, and the
    /// readers asking at the same time wait for it rather than each
    /// trying it again.
    #[test]
    fn a_decoder_is_tried_once_and_the_verdict_stands() {
        static VERDICTS: Verdicts = Verdicts::new();
        let tries = AtomicUsize::new(0);
        let try_it = |answer: bool| {
            let tries = &tries;
            move || {
                tries.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                answer
            }
        };
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| assert!(!VERDICTS.works("wedged", try_it(false))));
            }
        });
        assert_eq!(tries.load(Ordering::SeqCst), 1);
        assert!(VERDICTS.works("fine", try_it(true)));
        assert!(
            VERDICTS.works("fine", try_it(false)),
            "the first verdict stands"
        );
        assert!(!VERDICTS.works("wedged", try_it(true)));
        assert_eq!(tries.load(Ordering::SeqCst), 2);

        // A try that answers after its deadline is believed from then on.
        VERDICTS.amend("wedged", true);
        assert!(VERDICTS.works("wedged", try_it(false)));
        assert_eq!(tries.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn seats_hold_under_contention() {
        static SEATS: Seats = Seats::new(3);
        let peak = std::sync::Arc::new(AtomicUsize::new(0));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let peak = std::sync::Arc::clone(&peak);
                std::thread::spawn(move || {
                    for _ in 0..2000 {
                        if let Some(seat) = SEATS.take() {
                            peak.fetch_max(SEATS.taken(), Ordering::AcqRel);
                            drop(seat);
                        }
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("joins");
        }
        assert!(peak.load(Ordering::Acquire) <= 3);
        assert_eq!(SEATS.taken(), 0);
    }

    #[test]
    fn the_platform_default_is_never_vaapi() {
        assert_ne!(HwDevice::platform_default(), Some(HwDevice::Vaapi));
        if cfg!(target_os = "macos") {
            assert_eq!(HwDevice::platform_default(), Some(HwDevice::VideoToolbox));
        }
    }

    #[test]
    fn the_preference_round_trips() {
        // Other tests in this process read the preference through their
        // own readers, so this one only sets what it found.
        let before = hardware_device();
        set_hardware_device(Some(HwDevice::Vaapi));
        assert_eq!(hardware_device(), Some(HwDevice::Vaapi));
        assert_eq!(HwPolicy::Preference.device(), Some(HwDevice::Vaapi));
        assert_eq!(HwPolicy::Software.device(), None);
        assert_eq!(
            HwPolicy::Device(HwDevice::D3d11va).device(),
            Some(HwDevice::D3d11va)
        );
        set_hardware_device(before);
        assert_eq!(hardware_device(), before);
    }

    /// Only `CONCAT_HARDWARE_DECODE=0` switches hardware decode off.
    #[test]
    fn only_zero_switches_hardware_decode_off() {
        assert!(!switched_off_by(None));
        assert!(!switched_off_by(Some("1".into())));
        assert!(!switched_off_by(Some("".into())));
        assert!(switched_off_by(Some("0".into())));
        assert!(switched_off_by(Some(" 0\n".into())));
    }

    #[test]
    fn the_names_match_libavutil() {
        for device in HwDevice::ALL {
            assert_eq!(type_name(device), device.name(), "{device:?}");
        }
    }

    #[test]
    fn a_device_the_library_lacks_is_not_created() {
        // The linked FFmpeg on a Mac has VideoToolbox and nothing else;
        // asking for a device it lacks is a clean None, once.
        let absent = HwDevice::ALL.into_iter().find(|device| !device.linked());
        if let Some(absent) = absent {
            assert!(device(absent).is_none());
            assert!(device(absent).is_none());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn videotoolbox_decodes_h264_and_not_jpeg() {
        assert!(HwDevice::VideoToolbox.linked());
        let device = device(HwDevice::VideoToolbox).expect("a Mac has VideoToolbox");
        assert_eq!(device.kind(), HwDevice::VideoToolbox);
        let h264 = decoder::find(ffmpeg::codec::Id::H264).expect("an H.264 decoder");
        assert_eq!(device.pixel_format(&h264), Some(Pixel::VIDEOTOOLBOX));
        let jpeg = decoder::find(ffmpeg::codec::Id::MJPEG).expect("a JPEG decoder");
        assert_eq!(device.pixel_format(&jpeg), None);
    }
}
