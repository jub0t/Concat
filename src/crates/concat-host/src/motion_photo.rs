// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Motion Photo detection and MP4 payload extraction.
//!
//! Android cameras (Samsung Galaxy, Google Pixel, and others) store Motion
//! Photos as a still image (`.jpg` or `.heic`) with an MP4 video stream
//! appended to the tail:
//!
//! - **XMP `Container:Directory`** (`Item:Semantic="MotionPhoto"`,
//!   `Item:Length`, optional `Item:Padding`) and legacy **`GCamera:MicroVideoOffset`**
//!   in JPEG APP1 XMP or HEIC metadata.
//! - **Legacy Samsung** `MotionPhoto_Data` marker right before the MP4 boxes,
//!   with or without a trailing `SEFT`/`SEFH` footer.
//! - **HEIC trailing MP4**: a second `ftyp` box immediately following the
//!   primary HEIC top-level boxes.
//!
//! Nothing here alters generic [`crate::media::probe`]; callers decide
//! whether a detected Motion Photo is imported as its embedded video or as
//! the still image.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Image extensions that can carry an appended Motion Photo MP4 stream.
const CANDIDATE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "heic", "heif"];

/// Maximum number of bytes scanned for JPEG APP1 XMP headers before image scan.
const MAX_JPEG_HEADER_SCAN: u64 = 8 * 1024 * 1024;

/// Maximum size of a single XMP metadata packet read into memory.
const MAX_XMP_BYTES: usize = 4 * 1024 * 1024;

/// Maximum file size streamed when scanning for a legacy `MotionPhoto_Data` marker.
const MAX_MARKER_SCAN_BYTES: u64 = 256 * 1024 * 1024;

/// Legacy Samsung byte marker immediately preceding the embedded MP4 payload.
const SAMSUNG_MARKER: &[u8] = b"MotionPhoto_Data";

/// Standard Adobe XMP namespace prefix inside a JPEG APP1 segment.
const JPEG_XMP_PREFIX: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// Maximum number of top-level ISO-BMFF boxes walked when validating a file or payload.
const MAX_BMFF_BOXES: usize = 512;

/// HEIF still-image major brands that must not be mistaken for an embedded MP4.
const HEIF_BRANDS: &[[u8; 4]] = &[*b"heic", *b"heix", *b"mif1", *b"msf1", *b"avif", *b"avis"];

/// How an embedded Motion Photo stream was located.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MotionPhotoSource {
    /// Legacy Samsung `MotionPhoto_Data` marker.
    SamsungMarker,
    /// XMP `GCamera:MicroVideoOffset` length-from-end offset.
    MicroVideo,
    /// XMP `Container:Directory` `Item:Semantic="MotionPhoto"` entry.
    ContainerDirectory,
    /// Trailing MP4 boxes appended after a primary HEIC/HEIF container.
    HeicTrailing,
}

/// An embedded MP4 stream verified inside a still image container.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MotionPhoto {
    /// Byte offset from the start of the container file where the MP4 starts.
    pub video_offset: u64,
    /// Exact byte length of the valid ISO-BMFF MP4 payload.
    pub video_length: u64,
    /// Which metadata or container signal located the stream.
    pub source: MotionPhotoSource,
}

/// Whether `path` has an image extension that can hold a Motion Photo stream.
pub fn is_candidate(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    CANDIDATE_EXTENSIONS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

/// Probes `path` for an embedded Motion Photo MP4 stream.
///
/// Missing, unsupported, or malformed metadata returns `Ok(None)` so ordinary
/// still images continue through normal import untouched.
pub fn detect(path: &Path) -> Result<Option<MotionPhoto>, String> {
    if !is_candidate(path) {
        return Ok(None);
    }

    let mut file = File::open(path).map_err(|error| {
        format!(
            "could not open {} for Motion Photo check: {error}",
            path.display()
        )
    })?;
    let file_len = file
        .metadata()
        .map_err(|error| format!("could not read {} size: {error}", path.display()))?
        .len();
    if file_len < 32 {
        return Ok(None);
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "jpg" | "jpeg" => detect_jpeg(&mut file, file_len),
        "heic" | "heif" => detect_heic(&mut file, file_len),
        _ => Ok(None),
    }
}

/// Extracts the embedded MP4 stream of `motion` from `source` into
/// `<project>/media/motion-photos/<stem>-<hash>.mp4`.
///
/// Reuses an existing extracted file when its name and byte length already
/// match; otherwise writes atomically through a `.part` file.
pub fn extract(source: &Path, motion: &MotionPhoto, project: &Path) -> Result<PathBuf, String> {
    if motion.video_length == 0 {
        return Err("Motion Photo video payload is empty".to_owned());
    }

    let mut input = File::open(source)
        .map_err(|error| format!("could not open {}: {error}", source.display()))?;
    let file_len = input
        .metadata()
        .map_err(|error| format!("could not stat {}: {error}", source.display()))?
        .len();
    let end = motion
        .video_offset
        .checked_add(motion.video_length)
        .ok_or_else(|| "Motion Photo byte range overflows".to_owned())?;
    if end > file_len {
        return Err(format!(
            "Motion Photo payload ({}..{end}) extends past {} ({file_len} bytes)",
            motion.video_offset,
            source.display()
        ));
    }

    // Re-verify the ISO-BMFF header before copying so stale metadata never writes garbage.
    if validate_mp4_at(&mut input, motion.video_offset, end)?.is_none() {
        return Err(format!(
            "Motion Photo stream in {} is not a valid MP4 container",
            source.display()
        ));
    }

    let digest = hash_range(&mut input, motion.video_offset, motion.video_length)?;
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_stem)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "motion-photo".to_owned());
    let dir = project.join("media").join("motion-photos");
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("could not create {}: {error}", dir.display()))?;

    let dest = dir.join(format!("{stem}-{digest}.mp4"));
    if let Ok(meta) = std::fs::metadata(&dest)
        && meta.is_file()
        && meta.len() == motion.video_length
    {
        return Ok(dest);
    }

    let part = dir.join(format!(".{stem}-{digest}.{}.part", std::process::id()));
    let copy_result = copy_range(&mut input, motion.video_offset, motion.video_length, &part);
    if let Err(error) = copy_result {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }

    if let Err(error) = std::fs::rename(&part, &dest) {
        let _ = std::fs::remove_file(&part);
        return Err(format!("could not finalize {}: {error}", dest.display()));
    }

    Ok(dest)
}

/// Detects and, if present, extracts the Motion Photo video stream under `project`.
pub fn extract_if_detected(source: &Path, project: &Path) -> Result<Option<PathBuf>, String> {
    let Some(motion) = detect(source)? else {
        return Ok(None);
    };
    extract(source, &motion, project).map(Some)
}

fn detect_jpeg(file: &mut File, file_len: u64) -> Result<Option<MotionPhoto>, String> {
    let mut magic = [0u8; 2];
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek failed: {e}"))?;
    if file.read_exact(&mut magic).is_ok()
        && magic == [0xFF, 0xD8]
        && let Some(found) = scan_jpeg_xmp(file, file_len)?
    {
        return Ok(Some(found));
    }
    scan_samsung_marker(file, file_len)
}

fn scan_jpeg_xmp(file: &mut File, file_len: u64) -> Result<Option<MotionPhoto>, String> {
    let mut pos: u64 = 2;
    let limit = file_len.min(MAX_JPEG_HEADER_SCAN);

    while pos + 2 <= limit {
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("seek failed: {e}"))?;
        let mut marker = [0u8; 2];
        if file.read_exact(&mut marker).is_err() {
            break;
        }
        // Skip fill bytes before markers.
        if marker[0] != 0xFF {
            break;
        }
        while marker[1] == 0xFF {
            pos += 1;
            if pos + 2 > limit {
                return Ok(None);
            }
            let mut next = [0u8; 1];
            if file.read_exact(&mut next).is_err() {
                return Ok(None);
            }
            marker[1] = next[0];
        }

        let code = marker[1];
        // EOI, SOS, or escaped zero byte ends JPEG header segments.
        if code == 0xD9 || code == 0xDA || code == 0x00 {
            break;
        }
        // Standalone markers carry no 2-byte length.
        if matches!(code, 0x01 | 0xD0..=0xD7) {
            pos += 2;
            continue;
        }

        if pos + 4 > file_len {
            break;
        }
        let mut len_bytes = [0u8; 2];
        if file.read_exact(&mut len_bytes).is_err() {
            break;
        }
        let seg_len = u16::from_be_bytes(len_bytes) as u64;
        if seg_len < 2 {
            break;
        }
        let payload_start = pos + 4;
        let payload_len = seg_len - 2;
        let Some(next_pos) = pos.checked_add(2 + seg_len) else {
            break;
        };
        if next_pos > file_len {
            break;
        }

        if code == 0xE1
            && payload_len as usize <= MAX_XMP_BYTES
            && payload_len >= JPEG_XMP_PREFIX.len() as u64
        {
            let mut buf = vec![0u8; payload_len as usize];
            file.seek(SeekFrom::Start(payload_start))
                .map_err(|e| format!("seek failed: {e}"))?;
            if file.read_exact(&mut buf).is_ok()
                && buf.starts_with(JPEG_XMP_PREFIX)
                && let Ok(xml) = std::str::from_utf8(&buf[JPEG_XMP_PREFIX.len()..])
                && let Some(found) = match_xmp_candidate(file, file_len, xml)?
            {
                return Ok(Some(found));
            }
        }

        pos = next_pos;
    }

    Ok(None)
}

fn detect_heic(file: &mut File, file_len: u64) -> Result<Option<MotionPhoto>, String> {
    let Some((first_type, first_end)) = read_bmff_box_at(file, 0, file_len)? else {
        return Ok(None);
    };
    if &first_type != b"ftyp" {
        return scan_samsung_marker(file, file_len);
    }

    let mut pos = first_end;
    let mut boxes_seen = 1usize;
    let mut trailing_mp4_offset: Option<u64> = None;

    while pos + 8 <= file_len && boxes_seen < MAX_BMFF_BOXES {
        let Some((box_type, box_end)) = read_bmff_box_at(file, pos, file_len)? else {
            break;
        };
        boxes_seen += 1;

        if &box_type == b"ftyp" {
            trailing_mp4_offset = Some(pos);
            break;
        }

        // Inspect metadata / UUID boxes directly for uncompressed XMP packets.
        if (&box_type == b"meta" || &box_type == b"uuid")
            && (box_end - pos) as usize <= MAX_XMP_BYTES
        {
            let len = (box_end - pos) as usize;
            let mut buf = vec![0u8; len];
            file.seek(SeekFrom::Start(pos))
                .map_err(|e| format!("seek failed: {e}"))?;
            if file.read_exact(&mut buf).is_ok()
                && let Some(found) = scan_buffer_for_xmp(file, file_len, &buf)?
            {
                return Ok(Some(found));
            }
        }

        pos = box_end;
    }

    if let Some(offset) = trailing_mp4_offset
        && let Some(mp4_len) = validate_mp4_at(file, offset, file_len)?
    {
        return Ok(Some(MotionPhoto {
            video_offset: offset,
            video_length: mp4_len,
            source: MotionPhotoSource::HeicTrailing,
        }));
    }

    scan_samsung_marker(file, file_len)
}

fn scan_buffer_for_xmp(
    file: &mut File,
    file_len: u64,
    buf: &[u8],
) -> Result<Option<MotionPhoto>, String> {
    let start_tag = b"<x:xmpmeta";
    let end_tag = b"</x:xmpmeta>";
    let Some(start) = find_bytes(buf, start_tag) else {
        return Ok(None);
    };
    let rest = &buf[start..];
    let slice = match find_bytes(rest, end_tag) {
        Some(end) => &rest[..end + end_tag.len()],
        None => rest,
    };
    let Ok(xml) = std::str::from_utf8(slice) else {
        return Ok(None);
    };
    match_xmp_candidate(file, file_len, xml)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct XmpCandidate {
    length_from_end: u64,
    padding: u64,
    source: MotionPhotoSource,
}

fn match_xmp_candidate(
    file: &mut File,
    file_len: u64,
    xml: &str,
) -> Result<Option<MotionPhoto>, String> {
    for candidate in parse_xmp_candidates(xml) {
        for pad in [0u64, candidate.padding] {
            if pad != 0 && candidate.padding == 0 {
                continue;
            }
            let Some(tail) = candidate.length_from_end.checked_add(pad) else {
                continue;
            };
            let Some(offset) = file_len.checked_sub(tail) else {
                continue;
            };
            if let Some(mp4_len) = validate_mp4_at(file, offset, file_len)? {
                return Ok(Some(MotionPhoto {
                    video_offset: offset,
                    video_length: mp4_len,
                    source: candidate.source,
                }));
            }
        }
    }
    Ok(None)
}

fn parse_xmp_candidates(xml: &str) -> Vec<XmpCandidate> {
    let mut out = Vec::new();

    // 1. Modern Container:Directory MotionPhoto items (Pixel + modern Samsung).
    let has_motion_flag = read_xmp_value(xml, "GCamera:MotionPhoto").is_some_and(is_truthy_flag)
        || read_xmp_value(xml, "Camera:MotionPhoto").is_some_and(is_truthy_flag);
    let container_items = parse_container_items(xml);
    for (semantic, mime, length, padding) in container_items {
        let is_motion = semantic
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("MotionPhoto"));
        let is_video_mime = mime
            .as_deref()
            .is_some_and(|m| m.to_ascii_lowercase().starts_with("video/"));
        if (is_motion || (has_motion_flag && is_video_mime)) && length > 0 {
            out.push(XmpCandidate {
                length_from_end: length,
                padding,
                source: MotionPhotoSource::ContainerDirectory,
            });
        }
    }

    // 2. Legacy Google Pixel MicroVideoOffset.
    let micro_flag = read_xmp_value(xml, "GCamera:MicroVideo");
    if micro_flag.is_none_or(is_truthy_flag)
        && let Some(offset_str) = read_xmp_value(xml, "GCamera:MicroVideoOffset")
        && let Ok(length) = offset_str.trim().parse::<u64>()
        && length > 0
    {
        out.push(XmpCandidate {
            length_from_end: length,
            padding: 0,
            source: MotionPhotoSource::MicroVideo,
        });
    }

    out
}

fn is_truthy_flag(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
}

/// Parses `<Container:Item ...>` / `<rdf:li ...>` elements in XMP `Container:Directory`.
fn parse_container_items(xml: &str) -> Vec<(Option<String>, Option<String>, u64, u64)> {
    let mut items = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = xml[cursor..].find('<') {
        let tag_start = cursor + rel_start;
        let Some(rel_end) = xml[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_end;
        let tag = &xml[tag_start..=tag_end];
        cursor = tag_end + 1;

        if tag.starts_with("</") || tag.starts_with("<?") || tag.starts_with("<!") {
            continue;
        }

        // Case A: self-contained attributes on `<rdf:li ...>` or `<Container:Item ...>`.
        let semantic = read_xml_attr(tag, "Item:Semantic");
        let mime = read_xml_attr(tag, "Item:Mime");
        let length = read_xml_attr(tag, "Item:Length").and_then(|s| s.trim().parse::<u64>().ok());
        let padding = read_xml_attr(tag, "Item:Padding")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if let Some(len) = length {
            items.push((semantic, mime, len, padding));
            continue;
        }

        // Case B: `<rdf:li>` wrapping child `<Container:Item>` or `<Item:*>` elements.
        if (tag.starts_with("<rdf:li") || tag.starts_with("<Container:Item"))
            && !tag.ends_with("/>")
        {
            let close_tag = if tag.starts_with("<rdf:li") {
                "</rdf:li>"
            } else {
                "</Container:Item>"
            };
            if let Some(rel_close) = xml[cursor..].find(close_tag) {
                let body = &xml[cursor..cursor + rel_close];
                let semantic = read_xmp_value(body, "Item:Semantic").map(str::to_owned);
                let mime = read_xmp_value(body, "Item:Mime").map(str::to_owned);
                let length =
                    read_xmp_value(body, "Item:Length").and_then(|s| s.trim().parse::<u64>().ok());
                let padding = read_xmp_value(body, "Item:Padding")
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                if let Some(len) = length {
                    items.push((semantic, mime, len, padding));
                }
            }
        }
    }
    items
}

fn read_xmp_value<'a>(xml: &'a str, key: &str) -> Option<&'a str> {
    if let Some(attr) = read_xml_attr_borrowed(xml, key) {
        return Some(attr);
    }
    let open = format!("<{key}>");
    let close = format!("</{key}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(&xml[start..start + end])
}

fn read_xml_attr(tag: &str, attr: &str) -> Option<String> {
    read_xml_attr_borrowed(tag, attr).map(str::to_owned)
}

fn read_xml_attr_borrowed<'a>(text: &'a str, attr: &str) -> Option<&'a str> {
    let mut search_from = 0usize;
    while let Some(rel) = text[search_from..].find(attr) {
        let idx = search_from + rel;
        let before_ok = idx == 0
            || text.as_bytes()[idx - 1].is_ascii_whitespace()
            || text.as_bytes()[idx - 1] == b'<';
        let after = idx + attr.len();
        search_from = after;
        if !before_ok {
            continue;
        }
        let rest = text[after..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let quote = rest.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        let inner = &rest[1..];
        let end = inner.find(quote as char)?;
        return Some(&inner[..end]);
    }
    None
}

fn scan_samsung_marker(file: &mut File, file_len: u64) -> Result<Option<MotionPhoto>, String> {
    let scan_limit = file_len.min(MAX_MARKER_SCAN_BYTES);
    let mut offset: u64 = 0;
    const CHUNK: usize = 256 * 1024;
    let overlap = SAMSUNG_MARKER.len() - 1;
    let mut buf = vec![0u8; CHUNK + overlap];
    let mut carry = 0usize;

    while offset < scan_limit {
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("seek failed: {e}"))?;
        let to_read = (scan_limit - offset).min(CHUNK as u64) as usize;
        file.read_exact(&mut buf[carry..carry + to_read])
            .map_err(|e| format!("read failed: {e}"))?;
        let total = carry + to_read;
        let window = &buf[..total];
        let base_pos = offset.saturating_sub(carry as u64);

        let mut local_start = 0usize;
        while let Some(rel) = find_bytes(&window[local_start..], SAMSUNG_MARKER) {
            let match_pos = local_start + rel;
            let candidate_offset = base_pos + match_pos as u64 + SAMSUNG_MARKER.len() as u64;
            if let Some(mp4_len) = validate_mp4_at(file, candidate_offset, file_len)? {
                return Ok(Some(MotionPhoto {
                    video_offset: candidate_offset,
                    video_length: mp4_len,
                    source: MotionPhotoSource::SamsungMarker,
                }));
            }
            local_start = match_pos + 1;
        }

        offset += to_read as u64;
        if offset >= scan_limit {
            break;
        }
        carry = overlap.min(total);
        buf.copy_within(total - carry..total, 0);
    }

    Ok(None)
}

fn validate_mp4_at(file: &mut File, offset: u64, file_len: u64) -> Result<Option<u64>, String> {
    if offset == 0 || offset.saturating_add(16) > file_len {
        return Ok(None);
    }
    let Some((first_type, first_end)) = read_bmff_box_at(file, offset, file_len)? else {
        return Ok(None);
    };
    if &first_type != b"ftyp" {
        return Ok(None);
    }
    let ftyp_size = first_end - offset;
    if !(16..=4096).contains(&ftyp_size) {
        return Ok(None);
    }

    let mut brand = [0u8; 4];
    file.seek(SeekFrom::Start(offset + 8))
        .map_err(|e| format!("seek failed: {e}"))?;
    if file.read_exact(&mut brand).is_err() {
        return Ok(None);
    }
    if !brand.iter().all(|b| (0x20..=0x7E).contains(b)) || HEIF_BRANDS.contains(&brand) {
        return Ok(None);
    }

    let mut pos = first_end;
    let mut last_good_end = first_end;
    let mut boxes = 1usize;
    let mut saw_moov = false;
    let mut saw_mdat = false;

    while pos + 8 <= file_len && boxes < MAX_BMFF_BOXES {
        let Some((box_type, box_end)) = read_bmff_box_at(file, pos, file_len)? else {
            break;
        };
        if !is_plausible_box_type(&box_type) {
            break;
        }
        if &box_type == b"moov" {
            saw_moov = true;
        } else if &box_type == b"mdat" {
            saw_mdat = true;
        }
        last_good_end = box_end;
        pos = box_end;
        boxes += 1;
    }

    if boxes >= 2 && (saw_moov || saw_mdat) && last_good_end > offset + 16 {
        Ok(Some(last_good_end - offset))
    } else {
        Ok(None)
    }
}

fn read_bmff_box_at(
    file: &mut File,
    offset: u64,
    file_len: u64,
) -> Result<Option<([u8; 4], u64)>, String> {
    if offset + 8 > file_len {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek failed: {e}"))?;
    let mut hdr = [0u8; 8];
    if file.read_exact(&mut hdr).is_err() {
        return Ok(None);
    }
    let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];
    let box_size = match size32 {
        0 => file_len - offset,
        1 => {
            if offset + 16 > file_len {
                return Ok(None);
            }
            let mut ext = [0u8; 8];
            if file.read_exact(&mut ext).is_err() {
                return Ok(None);
            }
            let size64 = u64::from_be_bytes(ext);
            if size64 < 16 {
                return Ok(None);
            }
            size64
        }
        n if n < 8 => return Ok(None),
        n => u64::from(n),
    };
    let Some(end) = offset.checked_add(box_size) else {
        return Ok(None);
    };
    if end > file_len {
        return Ok(None);
    }
    Ok(Some((box_type, end)))
}

fn is_plausible_box_type(box_type: &[u8; 4]) -> bool {
    box_type
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'_' | b'-'))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn hash_range(file: &mut File, offset: u64, len: u64) -> Result<String, String> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek failed: {e}"))?;
    let mut hasher = Sha256::new();
    let mut remaining = len;
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let read = file
            .read(&mut buf[..want])
            .map_err(|e| format!("read failed: {e}"))?;
        if read == 0 {
            return Err("unexpected end of file while hashing Motion Photo".to_owned());
        }
        hasher.update(&buf[..read]);
        remaining -= read as u64;
    }
    let digest = hasher.finalize();
    Ok(digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn copy_range(file: &mut File, offset: u64, len: u64, dest: &Path) -> Result<(), String> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek failed: {e}"))?;
    let mut out =
        File::create(dest).map_err(|e| format!("could not create {}: {e}", dest.display()))?;
    let mut remaining = len;
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let read = file
            .read(&mut buf[..want])
            .map_err(|e| format!("read failed: {e}"))?;
        if read == 0 {
            return Err("unexpected end of file while extracting Motion Photo".to_owned());
        }
        out.write_all(&buf[..read])
            .map_err(|e| format!("could not write {}: {e}", dest.display()))?;
        remaining -= read as u64;
    }
    out.flush()
        .map_err(|e| format!("could not flush {}: {e}", dest.display()))?;
    Ok(())
}

fn sanitize_stem(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').chars().take(48).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_core::frame::Frame;
    use concat_core::time::FrameRate;
    use concat_media::{EncodeOptions, Encoder, FrameSink};

    fn tiny_mp4_bytes(dir: &Path, name: &str) -> Vec<u8> {
        let mp4 = dir.join(name);
        let mut encoder =
            Encoder::create(&mp4, 32, 24, FrameRate::THIRTY, &EncodeOptions::default())
                .expect("encodes mp4");
        let mut frame = Frame::black(32, 24);
        frame.fill([20, 140, 220, 255]);
        for _ in 0..6 {
            encoder.write_frame(&frame).expect("writes frame");
        }
        encoder.finish().expect("finishes mp4");
        std::fs::read(&mp4).expect("reads mp4")
    }

    fn minimal_jpeg_with_app1(xmp: Option<&str>) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        if let Some(xml) = xmp {
            let mut payload = Vec::from(JPEG_XMP_PREFIX);
            payload.extend_from_slice(xml.as_bytes());
            let seg_len = u16::try_from(payload.len() + 2).expect("xmp fits in APP1");
            out.push(0xFF);
            out.push(0xE1);
            out.extend_from_slice(&seg_len.to_be_bytes());
            out.extend_from_slice(&payload);
        }
        // Minimal SOS + EOI bytes representing still image payload.
        out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x04, 0x00, 0x00, 0x12, 0x34, 0xFF, 0xD9]);
        out
    }

    fn bmff_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let len = u32::try_from(8 + payload.len()).expect("box fits");
        let mut out = Vec::with_capacity(len as usize);
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn detects_and_extracts_samsung_marker_with_seft_trailer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mp4 = tiny_mp4_bytes(dir.path(), "source.mp4");
        let mut bytes = minimal_jpeg_with_app1(None);
        bytes.extend_from_slice(SAMSUNG_MARKER);
        let expected_offset = bytes.len() as u64;
        bytes.extend_from_slice(&mp4);
        // Trailing SEFT metadata after the MP4 must not corrupt extracted MP4 length.
        bytes.extend_from_slice(b"\x01\x00\x00\x00SEFT_TRAILER");

        let jpg = dir.path().join("IMG_001.jpg");
        std::fs::write(&jpg, &bytes).expect("writes jpg");

        let detected = detect(&jpg)
            .expect("detect succeeds")
            .expect("motion photo detected");
        assert_eq!(detected.source, MotionPhotoSource::SamsungMarker);
        assert_eq!(detected.video_offset, expected_offset);
        assert_eq!(detected.video_length, mp4.len() as u64);

        let project = dir.path().join("project");
        let extracted = extract(&jpg, &detected, &project).expect("extracts");
        assert!(extracted.starts_with(project.join("media").join("motion-photos")));
        assert_eq!(std::fs::read(&extracted).expect("reads extracted"), mp4);

        let summary = crate::media::probe(&extracted.to_string_lossy()).expect("probes mp4");
        assert_eq!(summary.kind, crate::media::FileKind::Video);

        // Re-extracting identical payload reuses the same managed file.
        let again = extract(&jpg, &detected, &project).expect("reuses");
        assert_eq!(again, extracted);
    }

    #[test]
    fn detects_xmp_micro_video_offset() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mp4 = tiny_mp4_bytes(dir.path(), "mv.mp4");
        let xmp = format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description GCamera:MicroVideo="1" GCamera:MicroVideoOffset="{}"/></rdf:RDF></x:xmpmeta>"#,
            mp4.len()
        );
        let mut bytes = minimal_jpeg_with_app1(Some(&xmp));
        let expected_offset = bytes.len() as u64;
        bytes.extend_from_slice(&mp4);

        let jpg = dir.path().join("PXL_100.jpg");
        std::fs::write(&jpg, &bytes).expect("writes");

        let detected = detect(&jpg).expect("detect").expect("found");
        assert_eq!(detected.source, MotionPhotoSource::MicroVideo);
        assert_eq!(detected.video_offset, expected_offset);
        assert_eq!(detected.video_length, mp4.len() as u64);
    }

    #[test]
    fn detects_xmp_container_directory_in_jpeg_and_heic() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mp4 = tiny_mp4_bytes(dir.path(), "cd.mp4");
        let xmp = format!(
            r#"<x:xmpmeta><rdf:RDF><rdf:Description GCamera:MotionPhoto="1"><Container:Directory><rdf:Seq><rdf:li><Container:Item Item:Semantic="Primary" Item:Mime="image/heic"/></rdf:li><rdf:li><Container:Item Item:Semantic="MotionPhoto" Item:Mime="video/mp4" Item:Length="{}"/></rdf:li></rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>"#,
            mp4.len()
        );

        let mut jpg_bytes = minimal_jpeg_with_app1(Some(&xmp));
        jpg_bytes.extend_from_slice(&mp4);
        let jpg = dir.path().join("PXL_200.jpeg");
        std::fs::write(&jpg, &jpg_bytes).expect("writes jpg");
        let detected_jpg = detect(&jpg).expect("detect jpg").expect("found jpg");
        assert_eq!(detected_jpg.source, MotionPhotoSource::ContainerDirectory);
        assert_eq!(detected_jpg.video_length, mp4.len() as u64);

        let mut heic_bytes = Vec::new();
        heic_bytes.extend_from_slice(&bmff_box(b"ftyp", b"heic\x00\x00\x00\x00heicmif1"));
        heic_bytes.extend_from_slice(&bmff_box(b"meta", xmp.as_bytes()));
        heic_bytes.extend_from_slice(&bmff_box(b"mdat", b"still-hevc-payload"));
        let heic_offset = heic_bytes.len() as u64;
        heic_bytes.extend_from_slice(&mp4);

        let heic = dir.path().join("S25_300.heic");
        std::fs::write(&heic, &heic_bytes).expect("writes heic");
        let detected_heic = detect(&heic).expect("detect heic").expect("found heic");
        assert_eq!(detected_heic.source, MotionPhotoSource::ContainerDirectory);
        assert_eq!(detected_heic.video_offset, heic_offset);
        assert_eq!(detected_heic.video_length, mp4.len() as u64);
    }

    #[test]
    fn detects_heic_trailing_mp4_without_xmp() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mp4 = tiny_mp4_bytes(dir.path(), "tail.mp4");
        let mut heic_bytes = Vec::new();
        heic_bytes.extend_from_slice(&bmff_box(b"ftyp", b"heic\x00\x00\x00\x00heicmif1"));
        heic_bytes.extend_from_slice(&bmff_box(b"mdat", b"still-hevc-payload"));
        let offset = heic_bytes.len() as u64;
        heic_bytes.extend_from_slice(&mp4);

        let heic = dir.path().join("trailing.heic");
        std::fs::write(&heic, &heic_bytes).expect("writes");
        let detected = detect(&heic).expect("detect").expect("found");
        assert_eq!(detected.source, MotionPhotoSource::HeicTrailing);
        assert_eq!(detected.video_offset, offset);
        assert_eq!(detected.video_length, mp4.len() as u64);
    }

    #[test]
    fn rejects_false_positives_and_invalid_offsets() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Plain still JPEG without any MP4 payload.
        let plain = dir.path().join("plain.jpg");
        std::fs::write(&plain, minimal_jpeg_with_app1(None)).expect("writes plain");
        assert_eq!(detect(&plain).expect("plain"), None);

        // Bogus ftyp lookalike inside JPEG bytes without valid MP4 boxes.
        let mut fake_ftyp = minimal_jpeg_with_app1(None);
        fake_ftyp.extend_from_slice(SAMSUNG_MARKER);
        fake_ftyp.extend_from_slice(&20u32.to_be_bytes());
        fake_ftyp.extend_from_slice(b"ftypmp42\x00\x00\x00\x00mp42");
        let lookalike = dir.path().join("lookalike.jpg");
        std::fs::write(&lookalike, &fake_ftyp).expect("writes lookalike");
        assert_eq!(detect(&lookalike).expect("lookalike"), None);

        // XMP offset past EOF must return None, never error.
        let bad_xmp = r#"<x:xmpmeta><rdf:RDF><rdf:Description GCamera:MicroVideo="1" GCamera:MicroVideoOffset="999999999"/></rdf:RDF></x:xmpmeta>"#;
        let bad = dir.path().join("bad-offset.jpg");
        std::fs::write(&bad, minimal_jpeg_with_app1(Some(bad_xmp))).expect("writes bad");
        assert_eq!(detect(&bad).expect("bad offset"), None);

        // Non-image extension is skipped immediately.
        let mp4_path = dir.path().join("clip.mp4");
        std::fs::write(&mp4_path, b"0000ftypmp42").expect("writes mp4");
        assert_eq!(detect(&mp4_path).expect("non candidate"), None);
    }
}
