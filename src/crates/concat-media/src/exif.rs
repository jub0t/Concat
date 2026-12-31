// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Which way up a photo is, which a JPEG says in its EXIF.
//!
//! A phone writes its sensor's rows as they come and notes in EXIF how the
//! picture is to be turned. FFmpeg passes that note on with the decoded
//! frame, not with the stream, so nothing knew of it when a file was opened
//! and its size worked out, and a portrait photo came in on its side
//! (#1161). It is read here from the file's own header: the segments before
//! the picture, a few kilobytes, and nothing decoded.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// How a stored picture is brought upright: mirrored left to right first,
/// where it is, and then turned.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(crate) struct Turn {
    /// Whether the picture is stored as its mirror image.
    pub mirrored: bool,
    /// Whole degrees clockwise, in `0..360`.
    pub degrees: i64,
}

impl Turn {
    /// The turn EXIF's `Orientation` value asks for; none for the upright
    /// 1 and for a value the standard does not have.
    fn of(orientation: u16) -> Self {
        let (mirrored, degrees) = match orientation {
            2 => (true, 0),
            3 => (false, 180),
            4 => (true, 180),
            5 => (true, 270),
            6 => (false, 90),
            7 => (true, 90),
            8 => (false, 270),
            _ => (false, 0),
        };
        Self { mirrored, degrees }
    }
}

/// The turn the JPEG at `path` asks for. None for a file that is not a
/// JPEG, says nothing, or cannot be read: it is then shown as stored.
pub(crate) fn turn(path: &Path) -> Turn {
    File::open(path)
        .ok()
        .and_then(|file| orientation(&mut BufReader::new(file)))
        .map_or_else(Turn::default, Turn::of)
}

/// The `Orientation` in a JPEG's EXIF segment.
fn orientation(jpeg: &mut (impl Read + Seek)) -> Option<u16> {
    let mut start = [0; 2];
    jpeg.read_exact(&mut start).ok()?;
    if start != [0xFF, 0xD8] {
        return None;
    }
    loop {
        let mut head = [0; 4];
        jpeg.read_exact(&mut head).ok()?;
        let [0xFF, marker, high, low] = head else {
            return None;
        };
        // The scan, or the end: the header is over.
        if matches!(marker, 0xDA | 0xD9) {
            return None;
        }
        // The length counts its own two bytes.
        let length = u16::from_be_bytes([high, low]).checked_sub(2)?;
        if marker != 0xE1 {
            jpeg.seek(SeekFrom::Current(i64::from(length))).ok()?;
            continue;
        }
        // An APP1 is EXIF or XMP; the one that is not EXIF is passed over.
        let mut segment = vec![0; usize::from(length)];
        jpeg.read_exact(&mut segment).ok()?;
        if let Some(tiff) = segment.strip_prefix(b"Exif\0\0") {
            return tiff_orientation(tiff);
        }
    }
}

/// The `Orientation` in the first directory of the TIFF block EXIF is.
fn tiff_orientation(tiff: &[u8]) -> Option<u16> {
    const ORIENTATION: u16 = 0x0112;
    const SHORT: u16 = 3;
    let big = match tiff.get(..4)? {
        b"MM\0*" => true,
        b"II*\0" => false,
        _ => return None,
    };
    let short = |at: usize| {
        let bytes = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if big {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    };
    let bytes = tiff.get(4..8)?.try_into().ok()?;
    let directory = usize::try_from(if big {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
    .ok()?;
    let entries = directory.checked_add(2)?;
    (0..usize::from(short(directory)?))
        .map_while(|index| entries.checked_add(index * 12))
        .find(|&entry| short(entry) == Some(ORIENTATION))
        .filter(|&entry| short(entry + 2) == Some(SHORT))
        .and_then(|entry| short(entry + 8))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `jpeg` with an EXIF segment naming `orientation`, in either byte
    /// order, after an XMP segment as some cameras write one.
    pub(crate) fn tagged(jpeg: &[u8], orientation: u16, big: bool) -> Vec<u8> {
        let short = |value: u16| {
            if big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            }
        };
        let long = |value: u32| {
            if big {
                value.to_be_bytes()
            } else {
                value.to_le_bytes()
            }
        };
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend(if big { b"MM" } else { b"II" });
        exif.extend(short(42));
        exif.extend(long(8));
        exif.extend(short(2));
        // ImageWidth, for an entry that is not the one looked for.
        for (tag, value) in [(0x0100, 64), (0x0112, orientation)] {
            exif.extend(short(tag));
            exif.extend(short(3));
            exif.extend(long(1));
            exif.extend(short(value));
            exif.extend([0, 0]);
        }
        exif.extend(long(0));

        let mut out = jpeg[..2].to_vec();
        for segment in [&b"http://ns.adobe.com/xap/1.0/\0<x/>"[..], &exif] {
            out.extend([0xFF, 0xE1]);
            out.extend((segment.len() as u16 + 2).to_be_bytes());
            out.extend(segment);
        }
        out.extend(&jpeg[2..]);
        out
    }

    fn read(bytes: &[u8]) -> Option<u16> {
        orientation(&mut std::io::Cursor::new(bytes))
    }

    const BARE: [u8; 4] = [0xFF, 0xD8, 0xFF, 0xD9];

    #[test]
    fn the_orientation_is_read_in_either_byte_order() {
        for big in [true, false] {
            for orientation in 1..=8 {
                assert_eq!(read(&tagged(&BARE, orientation, big)), Some(orientation));
            }
        }
    }

    #[test]
    fn a_file_that_says_nothing_or_is_cut_short_has_none() {
        assert_eq!(read(&BARE), None);
        assert_eq!(read(b"\x89PNG\r\n\x1a\n"), None);
        // Cut anywhere before the orientation's own two bytes: no panic,
        // and no answer.
        let whole = tagged(&BARE, 6, true);
        for end in 0..whole.len() - 2 {
            assert_eq!(read(&whole[..end]), None, "cut at {end}");
        }
        assert_eq!(Turn::of(0), Turn::default());
        assert_eq!(Turn::of(9), Turn::default());
    }

    #[test]
    fn a_directory_past_the_block_is_none() {
        assert_eq!(tiff_orientation(b"MM\0*\xFF\xFF\xFF\xFF"), None);
        assert_eq!(tiff_orientation(b"II*\0\x08\0\0\0\xFF\xFF"), None);
    }
}
