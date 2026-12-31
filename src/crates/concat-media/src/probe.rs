// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Asking libavformat what is inside a file.

use std::path::{Path, PathBuf};

use concat_core::frame::Signal;
use concat_core::time::{FrameRate, Rational};
use ffmpeg_the_third as ffmpeg;

use crate::decode::ColorRange;
use crate::error::{Error, Result};
use crate::ffi;

/// What a video stream looks like.
#[derive(Clone, Debug)]
pub struct VideoStream {
    /// Stream index within the file.
    pub index: u32,
    /// Codec short name, for example `h264`.
    pub codec: String,
    /// Displayed width in pixels: the coded width stretched to square
    /// pixels where the stream's are not (HDV, DV), then swapped with the
    /// height when the stream carries a quarter-turn display rotation.
    pub width: u32,
    /// Displayed height in pixels; see [`VideoStream::width`].
    pub height: u32,
    /// Average frame rate, exact.
    pub frame_rate: FrameRate,
    /// The rate one frame can follow another at: the frame rate for a
    /// constant-rate stream. A variable-rate one - a screen recording, a
    /// phone clip - runs at its capture rate while the picture moves and
    /// holds still between, so its average is well under the rate its
    /// frames come at while they come; its cadence is the grid its
    /// timestamps sit on, where that is a rate a camera or a screen records
    /// at. What a reader indexes frames by, so no two land on one slot.
    pub cadence: FrameRate,
    /// The levels the stream says its numbers span, or `None` where it
    /// says nothing - which a player then takes for video range. What a
    /// person compares the picture against when it looks washed out.
    pub color_range: Option<ColorRange>,
    /// What the stream's tags say its picture is: HLG or PQ by its
    /// transfer, a wide SDR by its primaries, SDR where they say nothing.
    pub signal: Signal,
    /// Where the stream's keyframes are, in order, in seconds from the
    /// file's own start (see `ffi::origin`), as the container's index has
    /// them: the pictures a seek can show without decoding any other.
    /// Empty where the container keeps no index - MPEG-TS and MPEG-PS -
    /// and for a stream every frame of which is one. The times are the
    /// index's: the decode timestamp where the container keeps no other,
    /// up to a frame or two before the picture's own on a stream with
    /// B-frames. A scrub reads them to find the nearest picture it can
    /// show at once; see `ReaderPool::frame_nearest`.
    pub keyframes: std::sync::Arc<[Rational]>,
    /// The picture has an alpha channel: a WebM track's alpha layer, or a
    /// pixel format with one - ProRes 4444's, a PNG's, QuickTime
    /// Animation's. A proxy, which has none, would draw its clear parts
    /// opaque over the lanes below.
    pub alpha: bool,
}

/// What an audio stream looks like.
#[derive(Clone, Debug)]
pub struct AudioStream {
    /// Stream index within the file - what a clip names to play this one.
    pub index: u32,
    /// Codec short name, for example `aac`.
    pub codec: String,
    /// Samples per second.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u32,
    /// What the file calls the stream, when it says: the `title` a recorder
    /// writes per track ("Desktop Audio", "Mic/Aux"). Empty when it does not.
    pub title: String,
    /// The stream's language tag, for example `eng`; empty when unstated.
    pub language: String,
}

/// A summary of one media file.
///
/// One video stream is all the editor addresses. Audio streams are listed in
/// full: a screen recording often carries the desktop's sound and the
/// microphone as two streams, and which one a clip plays is the clip's to
/// say. `audio` is the first of them in file order - the one a clip plays
/// unless it names another - and not libavformat's "best", which weighs
/// bitrate and frame counts and on such a recording tends to land on the
/// second track, so the microphone played and the desktop was never heard.
#[derive(Clone, Debug)]
pub struct MediaInfo {
    /// The file this describes.
    pub path: PathBuf,
    /// Container duration, when the container bothers to state one.
    pub duration: Option<Rational>,
    /// First video stream, if any.
    pub video: Option<VideoStream>,
    /// The first audio stream in file order, if any: the default.
    pub audio: Option<AudioStream>,
    /// Every audio stream, in file order. Empty for a file without sound.
    pub audio_streams: Vec<AudioStream>,
}

impl MediaInfo {
    /// The video stream, or [`Error::NoVideoStream`] if the file has none.
    pub fn require_video(&self) -> Result<&VideoStream> {
        self.video.as_ref().ok_or_else(|| Error::NoVideoStream {
            path: self.path.clone(),
        })
    }
}

/// Opens the file and summarises what it found.
pub fn probe(path: impl AsRef<Path>) -> Result<MediaInfo> {
    ffi::init();
    let path = path.as_ref();
    // An SVG is probed as its drawing, and described as itself; see svg.rs.
    let drawn = crate::svg::readable(path)?;
    let input = crate::ffi::open_file(&drawn).map_err(|error| ffi::fail("open", path, error))?;

    let duration = input.duration();
    let duration =
        (duration > 0).then(|| Rational::new(duration, i64::from(ffmpeg::sys::AV_TIME_BASE)));

    let origin = ffi::origin(&input);
    let video = match ffi::picture(&input) {
        Some(stream) => Some(video_stream(&stream, path, origin)?),
        None => None,
    };
    let audio_streams: Vec<AudioStream> = input
        .streams()
        .filter(is_audio)
        .map(|stream| {
            let parameters = stream.parameters();
            let tag = |name: &str| {
                stream
                    .metadata()
                    .get(name)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_default()
            };
            AudioStream {
                index: stream.index() as u32,
                codec: parameters.id().name().to_owned(),
                sample_rate: parameters.sample_rate(),
                channels: parameters.ch_layout().channels(),
                title: tag("title"),
                language: tag("language"),
            }
        })
        .collect();
    let audio = audio_streams.first().cloned();

    Ok(MediaInfo {
        path: path.to_path_buf(),
        duration,
        video,
        audio,
        audio_streams,
    })
}

fn is_audio(stream: &ffmpeg::format::stream::Stream<'_>) -> bool {
    stream.parameters().medium() == ffmpeg::media::Type::Audio
}

/// The audio stream a caller means: `wanted`, when it names an audio stream
/// the file has, else the first audio stream in file order. `None` for a
/// file with no sound at all.
///
/// Every reader of samples picks its stream here - the waveform, playback,
/// the mix, the transcriber - so a clip that names a track hears the same
/// one everywhere, and a clip that names none hears the same default the
/// probe reported as `audio`. A named stream the file no longer has (the
/// file was replaced) degrades to that default rather than to silence.
pub(crate) fn audio_stream_index(
    input: &ffmpeg::format::context::Input,
    wanted: Option<usize>,
) -> Option<usize> {
    if let Some(index) = wanted
        && input.stream(index).as_ref().is_some_and(is_audio)
    {
        return Some(index);
    }
    input.streams().find(is_audio).map(|stream| stream.index())
}

fn video_stream(
    stream: &ffmpeg::format::stream::Stream<'_>,
    path: &Path,
    origin: Rational,
) -> Result<VideoStream> {
    let parameters = stream.parameters();
    let (width, height) = (parameters.width(), parameters.height());
    if width == 0 || height == 0 {
        return Err(Error::Probe {
            path: path.to_path_buf(),
            detail: "video stream has no usable size".to_owned(),
        });
    }
    let (width, height) = ffi::displayed(
        width,
        height,
        ffi::sample_aspect(stream),
        ffi::turn(stream, path).degrees,
    );

    let frame_rate = pick_rate(rational(stream.avg_frame_rate()), rational(stream.rate()))
        .ok_or_else(|| Error::Probe {
            path: path.to_path_buf(),
            detail: "video stream has no usable frame rate".to_owned(),
        })?;
    let cadence = pick_cadence(frame_rate, rational(stream.rate()));

    // SAFETY: the parameters are live for as long as `stream` is, and the
    // range, the transfer and the primaries are plain fields libavformat
    // filled from the container.
    let (range, transfer, primaries) = unsafe {
        let raw = &*parameters.as_ptr();
        (raw.color_range, raw.color_trc, raw.color_primaries)
    };
    let signal = {
        use ffmpeg::color::{Primaries, TransferCharacteristic as Transfer};
        match (Transfer::from(transfer), Primaries::from(primaries)) {
            (Transfer::ARIB_STD_B67, _) => Signal::Hlg,
            (Transfer::SMPTE2084, _) => Signal::Pq,
            (_, Primaries::BT2020) => Signal::SdrWide,
            _ => Signal::Sdr,
        }
    };
    Ok(VideoStream {
        index: stream.index() as u32,
        codec: parameters.id().name().to_owned(),
        width,
        height,
        frame_rate: FrameRate::new(frame_rate),
        cadence: FrameRate::new(cadence),
        color_range: ColorRange::from_ffmpeg(ffmpeg::color::Range::from(range)),
        signal,
        keyframes: keyframes(stream, origin),
        alpha: has_alpha(stream),
    })
}

/// Whether the stream's picture has an alpha channel; see
/// [`VideoStream::alpha`]. A WebM alpha layer is a second plane the
/// stream's own pixel format does not mention, so the track's
/// `alpha_mode` tag says it; any other alpha is in the pixel format.
fn has_alpha(stream: &ffmpeg::format::stream::Stream<'_>) -> bool {
    if stream
        .metadata()
        .get("alpha_mode")
        .is_some_and(|mode| mode.trim() == "1")
    {
        return true;
    }
    // SAFETY: a live stream's codec parameters; for a video stream
    // `format` holds an AVPixelFormat. A descriptor points into
    // libavutil's static table.
    let format = unsafe { (*stream.parameters().as_ptr()).format };
    ffmpeg::format::Pixel::from(ffmpeg::sys::AVPixelFormat(format))
        .descriptor()
        .is_some_and(|descriptor| unsafe {
            (*descriptor.as_ptr()).flags & ffmpeg::sys::AV_PIX_FMT_FLAG_ALPHA as u64 != 0
        })
}

/// The stream's keyframes from its container's index, in order; see
/// [`VideoStream::keyframes`]. An index whose every entry is a keyframe -
/// an intra-only codec, or a container that lists only the keyframes it
/// can seek to and marks them all - says nothing a scrub can use beyond
/// the frame times themselves, and is kept as it is.
fn keyframes(
    stream: &ffmpeg::format::stream::Stream<'_>,
    origin: Rational,
) -> std::sync::Arc<[Rational]> {
    let time_base = stream.time_base();
    // SAFETY: the stream belongs to an input open for this call; the index
    // is libavformat's own array, read by position below the count it
    // reports, and nothing adds to it while the input is not read.
    unsafe {
        let raw = stream.as_ptr().cast_mut();
        let count = ffmpeg::sys::avformat_index_get_entries_count(raw);
        (0..count)
            .filter_map(|at| {
                let entry = ffmpeg::sys::avformat_index_get_entry(raw, at).as_ref()?;
                (entry.flags() & ffmpeg::sys::AVINDEX_KEYFRAME != 0)
                    .then(|| ffi::seconds(entry.timestamp, time_base))
                    .flatten()
                    .map(|at| at - origin)
            })
            .collect()
    }
}

fn rational(value: ffmpeg::Rational) -> Option<Rational> {
    (value.denominator() != 0)
        .then(|| Rational::new(i64::from(value.numerator()), i64::from(value.denominator())))
}

/// The rate a stream's frames are indexed by.
///
/// `avg_frame_rate` is the frame count over the duration, and on a short
/// or oddly-closed file it is off by a fraction - ninety frames over
/// eighty-nine thirtieths is 30.34 - which puts every frame on a boundary
/// a third of a frame early and leaves holes where an index is skipped.
/// `r_frame_rate` is the rate the timestamps are on. So a constant-rate
/// stream, where the two agree within two percent, takes the base rate
/// exactly; a stream with no constant rate takes the average, since its
/// base rate is whatever the timestamps' common denominator happens to
/// be and can be absurd. `avg_frame_rate` is 0/0 for such a stream with
/// no average either, in which case the base rate is the best guess left.
///
/// A rate is usable when it is one a video can have: positive, and with
/// terms the frame arithmetic can count in ([`FrameRate::checked`]). A
/// container can say anything - `1/2147483647` is a rate libavformat will
/// hand out - and a term past the limit overflowed the first frame time
/// computed on it, where the document's own rates are checked at the door.
///
/// An average past those terms is still the pace: a variable-rate screen
/// recording states one like `764460000/12487247` beside a base rate of
/// 90000, the container's clock. Dropping the average for that clock
/// indexed the file at 90000 fps (#394), so a heavy average is rounded
/// onto a rate the arithmetic takes ([`FrameRate::approximated`]) and only
/// counts as missing where nothing near it does. A usable average is never
/// rounded.
fn pick_rate(average: Option<Rational>, guess: Option<Rational>) -> Option<Rational> {
    let usable = |rate: Rational| {
        FrameRate::checked(rate.numerator(), rate.denominator()).map(FrameRate::fps)
    };
    let average = average.and_then(|average| {
        usable(average).or_else(|| FrameRate::approximated(average.as_f64()).map(FrameRate::fps))
    });
    match (average, guess.and_then(usable)) {
        (Some(average), Some(base)) => {
            let (a, b) = (average.as_f64(), base.as_f64());
            let close = ((a - b) / b).abs() <= 0.02;
            Some(if close { base } else { average })
        }
        (Some(average), None) => Some(average),
        (None, base) => base,
    }
}

/// The rate a stream's frames come at while they come; see
/// [`VideoStream::cadence`].
///
/// `rate` is what [`pick_rate`] chose. Where the timestamp grid beside it
/// is faster by more than the two percent `pick_rate` forgives - the
/// stream is variable - and is itself a rate a picture is captured at, no
/// faster than 240 fps, the grid is the cadence: a screen recording at 60
/// whose still stretches bring the average to 23. A grid past that is a
/// clock's denominator - 90000 for #394's recording - and says nothing
/// about the frames, so the rate stands.
fn pick_cadence(rate: Rational, grid: Option<Rational>) -> Rational {
    grid.filter(|grid| FrameRate::checked(grid.numerator(), grid.denominator()).is_some())
        .filter(|grid| grid.as_f64() <= 240.0 && grid.as_f64() > rate.as_f64() * 1.02)
        .unwrap_or(rate)
}

#[cfg(test)]
mod rate_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A variable-rate stream's frames are indexed at the grid they come
    /// on, not its average; a grid that is a clock's denominator, or a
    /// constant stream, keeps the rate.
    #[test]
    fn a_variable_stream_is_paced_by_its_timestamp_grid() {
        let sixty = Rational::from_int(60);
        let average = Rational::new(4620, 179);
        assert_eq!(pick_cadence(average, Some(sixty)), sixty);
        assert_eq!(
            pick_cadence(average, Some(Rational::from_int(90_000))),
            average
        );
        let thirty = Rational::from_int(30);
        assert_eq!(pick_cadence(thirty, Some(thirty)), thirty);
        assert_eq!(pick_cadence(thirty, None), thirty);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/vfr-still-screen.mp4");
        let video = probe(path).expect("probes").video.expect("a picture");
        assert!(video.frame_rate.fps().as_f64() < 10.0, "the average is low");
        assert_eq!(video.cadence, FrameRate::THIRTY);
    }

    #[test]
    fn falls_back_when_avg_frame_rate_is_zero() {
        let zero = Some(Rational::ZERO);
        let pal = Some(Rational::from_int(25));
        assert_eq!(pick_rate(zero, pal), pal);
        assert_eq!(pick_rate(None, pal), pal);
        assert_eq!(
            pick_rate(Some(Rational::new(30000, 1001)), pal),
            Some(Rational::new(30000, 1001))
        );
    }

    /// A short constant-rate file whose average is skewed by its length
    /// takes the base rate exactly; a stream whose average is nothing
    /// like its base rate is variable, and keeps the average.
    #[test]
    fn a_constant_rate_stream_takes_its_base_rate_exactly() {
        let skewed = Some(Rational::new(2700, 89));
        let thirty = Some(Rational::from_int(30));
        assert_eq!(pick_rate(skewed, thirty), thirty);
        let ntsc = Some(Rational::new(30000, 1001));
        assert_eq!(pick_rate(Some(Rational::new(29970, 1000)), ntsc), ntsc);
        // Variable: the base rate is the timestamps' denominator, not a rate.
        let variable = Some(Rational::new(24, 1));
        assert_eq!(
            pick_rate(variable, Some(Rational::from_int(1000))),
            variable
        );
    }

    #[test]
    fn no_usable_rate_is_none() {
        assert_eq!(pick_rate(Some(Rational::ZERO), Some(Rational::ZERO)), None);
        assert_eq!(pick_rate(None, None), None);
    }

    /// A rate whose terms the frame arithmetic cannot count in is not a
    /// rate: the other one is taken, and with neither usable the stream
    /// has no rate rather than a panic waiting in its first frame time.
    #[test]
    fn a_rate_past_the_frame_arithmetic_is_not_usable() {
        let absurd = Some(Rational::new(1, i64::from(i32::MAX)));
        let thirty = Some(Rational::from_int(30));
        assert!(FrameRate::checked(1, i64::from(i32::MAX)).is_none());
        assert_eq!(pick_rate(absurd, thirty), thirty);
        assert_eq!(pick_rate(thirty, absurd), thirty);
        assert_eq!(pick_rate(absurd, absurd), None);
        let negative = Some(Rational::new(-25, 1));
        assert_eq!(pick_rate(negative, thirty), thirty);
    }

    #[test]
    fn a_missing_file_is_an_error_not_a_panic() {
        assert!(probe("does-not-exist.mp4").is_err());
    }

    /// The probe reads what a file's tags say its picture is: HLG, PQ, or
    /// SDR where it is BT.709 - the fact a timeline turns HDR by.
    #[test]
    fn the_probe_reads_a_files_hdr_tags() {
        use crate::encode::{EncodeOptions, Encoder, FrameSink, RateMode, VideoCodec};
        use concat_core::frame::Frame;
        let dir = std::env::temp_dir().join(format!("concat-probe-hdr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let options = EncodeOptions {
            codec: VideoCodec::Hevc,
            preset: "ultrafast".to_owned(),
            crf: 28,
            rate_mode: RateMode::Vbr,
            bitrate_kbps: 0,
            ten_bit: false,
            color_range: crate::ColorRange::Limited,
            hardware: false,
            threads: 0,
            software_only: false,
        };
        let rate = FrameRate::from_int(25);
        for (name, hdr, want) in [
            ("sdr.mp4", None, Signal::Sdr),
            ("hlg.mp4", Some(false), Signal::Hlg),
            ("pq.mp4", Some(true), Signal::Pq),
        ] {
            let path = dir.join(name);
            let encoder = match hdr {
                None => Encoder::create(&path, 64, 64, rate, &options),
                Some(pq) => Encoder::create_mislabelled_hdr(&path, 64, 64, rate, &options, pq),
            };
            let mut encoder = match encoder {
                Ok(encoder) => encoder,
                Err(error) if hdr.is_some() && VideoCodec::Hevc.ten_bit_only_on_hardware() => {
                    eprintln!("{name}: no ten-bit HEVC encoder opens here ({error}); skipped");
                    continue;
                }
                Err(error) => panic!("{name} encodes: {error}"),
            };
            for _ in 0..3 {
                encoder.write_frame(&Frame::black(64, 64)).expect("writes");
            }
            encoder.finish().expect("finishes");
            let info = probe(&path).expect("probes");
            assert_eq!(info.video.expect("a picture").signal, want, "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An MP3 with its album art in the ID3 tag: one APIC frame holding a
    /// JPEG, then silent MPEG-1 Layer III frames (128 kb/s, 44.1 kHz; a
    /// frame of zeros after its header is a frame of silence). Written by
    /// hand so no MP3 encoder is needed, which an LGPL FFmpeg lacks.
    fn covered_mp3(path: &Path) {
        use concat_core::frame::Frame;
        let cover = crate::encode::jpeg(&Frame::black(64, 64), 2).expect("a jpeg");
        let mut apic = vec![0u8]; // ISO-8859-1
        apic.extend_from_slice(b"image/jpeg\0");
        apic.push(3); // front cover
        apic.push(0); // no description
        apic.extend_from_slice(&cover);
        let mut frame = b"APIC".to_vec();
        frame.extend_from_slice(&(apic.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0, 0]);
        frame.extend_from_slice(&apic);
        let size = frame.len() as u32;
        let synchsafe = [
            (size >> 21) as u8 & 0x7f,
            (size >> 14) as u8 & 0x7f,
            (size >> 7) as u8 & 0x7f,
            size as u8 & 0x7f,
        ];
        let mut bytes = b"ID3\x03\x00\x00".to_vec();
        bytes.extend_from_slice(&synchsafe);
        bytes.extend_from_slice(&frame);
        for _ in 0..100 {
            let mut silent = vec![0u8; 417];
            silent[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
            bytes.extend_from_slice(&silent);
        }
        std::fs::write(path, bytes).expect("writes the mp3");
    }

    /// A song's album art is a picture in the file, but not the clip's
    /// picture: the probe reports the sound and no video, so the song goes
    /// on the timeline as sound and its cover is never drawn (#730).
    #[test]
    fn an_audio_files_cover_art_is_not_its_picture() {
        let dir = std::env::temp_dir().join(format!("concat-probe-cover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let path = dir.join("song.mp3");
        covered_mp3(&path);

        {
            use ffmpeg::format::stream::Disposition;
            let input = ffmpeg::format::input(&path).expect("opens");
            assert!(
                input
                    .streams()
                    .any(|stream| stream.disposition().contains(Disposition::ATTACHED_PIC)),
                "the fixture carries its cover as an attached picture"
            );
        }
        let info = probe(&path).expect("probes");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(info.audio.is_some(), "the song is heard");
        assert!(info.video.is_none(), "the cover is not the clip's picture");
    }

    /// A project can say its footage is at a web address: nobody is asked
    /// for it, on this machine or another.
    #[test]
    fn an_address_in_place_of_a_file_is_never_asked() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        server.set_nonblocking(true).expect("does not wait");
        let at = server.local_addr().expect("an address");
        for path in [
            format!("http://{at}/clip.mp4"),
            format!("tcp://{at}"),
            format!("concat:http://{at}/a.ts|http://{at}/b.ts"),
        ] {
            assert!(probe(&path).is_err(), "{path}");
        }
        let scratch = std::env::temp_dir().join(format!("concat-list-{}.m3u8", std::process::id()));
        std::fs::write(
            &scratch,
            format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\nhttp://{at}/a.ts\n#EXT-X-ENDLIST\n"
            ),
        )
        .expect("a playlist");
        let _ = probe(&scratch);
        let _ = std::fs::remove_file(&scratch);
        assert!(server.accept().is_err(), "nothing connected");
    }
}
