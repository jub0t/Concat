// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! SubRip subtitles: the `.srt` files every Concat reads and writes - the
//! desktop's Captions panel and the phone's, through the API's
//! `captions.import`.
//!
//! A file is a list of blocks parted by blank lines. Each block is a
//! counter, a timing line - `00:01:02,345 --> 00:01:04,000`, hours,
//! minutes, seconds and milliseconds - and the words, one or more lines.
//! Reading is lenient, as players are: a missing counter, a full stop for
//! the comma, a byte-order mark, Windows line ends and whatever follows
//! the end time on its line are all taken. A block with no timing line is
//! passed over. The formatting players draw rather than show - `<i>`,
//! `<b>`, `<u>`, `<s>`, `<font ...>` and `{\an8}`-style override blocks -
//! is taken out of the words, so it never lands on screen as letters.
//!
//! A file's bytes are UTF-8 by far most often, but older subtitles are in
//! the Windows code page of Western Europe and some Windows tools write
//! UTF-16; [`decode`] reads all three.
//!
//! Times are kept in ticks; a millisecond is a whole number of them, so a
//! file read and written again keeps every time it had.

use concat_doc::{TICKS_PER_SECOND, Tick};

/// Ticks in a millisecond.
const TICKS_PER_MS: i64 = TICKS_PER_SECOND / 1000;

/// One subtitle: when it comes up and goes, and its words, a line break
/// between each of its lines.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    /// When it comes up.
    pub start: Tick,
    /// When it goes.
    pub end: Tick,
    /// Its words, a line break between each of its lines.
    pub text: String,
}

/// Every cue in a file's text, in the file's order. Text with no timing
/// line in it has no cues.
pub fn parse(text: &str) -> Vec<Cue> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut cues = Vec::new();
    let mut lines = text
        .lines()
        .map(|line| line.trim_end_matches('\r'))
        .peekable();
    while lines.peek().is_some() {
        // One block: everything up to the next blank line.
        let mut block = Vec::new();
        for line in lines.by_ref() {
            if line.trim().is_empty() {
                if block.is_empty() {
                    continue;
                }
                break;
            }
            block.push(line);
        }
        let Some(at) = block.iter().position(|line| timing(line).is_some()) else {
            continue;
        };
        let Some((start, end)) = timing(block[at]) else {
            continue;
        };
        let words: Vec<String> = block[at + 1..]
            .iter()
            .map(|line| plain(line).trim_end().to_owned())
            .filter(|line| !line.trim().is_empty())
            .collect();
        cues.push(Cue {
            start,
            end,
            text: words.join("\n"),
        });
    }
    cues
}

/// A line of words without the formatting players draw: the tags of
/// italics, bold, underline, strike-through and font, in any case, and
/// override blocks such as `{\an8}`. Anything else in angle brackets or
/// braces - "<3", "a < b" - is words, and stays.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(['<', '{']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let skip = if let Some(inside) = tail.strip_prefix('<') {
            // To the bracket that closes it, if one does before another
            // opens.
            inside
                .find(['>', '<'])
                .filter(|end| inside[*end..].starts_with('>') && is_format_tag(&inside[..*end]))
                .map(|end| end + 1)
        } else if tail.starts_with("{\\") {
            tail.find('}')
        } else {
            None
        };
        match skip {
            Some(end) => rest = &tail[end + 1..],
            None => {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether the inside of `<...>` is a formatting tag: one of the few that
/// SubRip players draw, opening or closing, in any case, and a font with
/// its attributes. The name comes straight after the bracket, as in a
/// tag, so "a < b and c > d" is words.
fn is_format_tag(inside: &str) -> bool {
    let name = inside.strip_prefix('/').unwrap_or(inside);
    ["i", "b", "u", "s", "font"]
        .iter()
        .any(|tag| name.eq_ignore_ascii_case(tag))
        || name
            .get(..5)
            .is_some_and(|head| head.eq_ignore_ascii_case("font "))
}

/// A subtitle file's bytes as text: UTF-16 when it starts with that
/// encoding's byte-order mark, in either byte order; UTF-8 when the bytes
/// are UTF-8, with or without its mark; and otherwise Windows-1252, the
/// code page most older Western subtitles were saved in, whose every byte
/// is a letter - read as UTF-8 each accented letter was a replacement
/// mark. Nothing in the bytes is lost to an error.
pub fn decode(bytes: &[u8]) -> String {
    if let Some(units) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(units, u16::from_le_bytes);
    }
    if let Some(units) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(units, u16::from_be_bytes);
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|byte| windows_1252(*byte)).collect(),
    }
}

/// UTF-16 code units, two bytes each in the order `unit` reads them, as
/// text; a lone half of a pair, or an odd byte at the end, is a
/// replacement mark.
fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units = bytes.chunks(2).map(|pair| match pair {
        [a, b] => unit([*a, *b]),
        _ => 0xFFFD,
    });
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// A byte of Windows-1252 as the letter it stands for. Latin-1 but for
/// 0x80 to 0x9F, where the code page keeps its typographer's marks; the
/// five it leaves unassigned stand for themselves, as browsers read them.
fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}',
        '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}',
        '\u{178}',
    ];
    match byte {
        0x80..=0x9F => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// The two times of a timing line, if it is one.
fn timing(line: &str) -> Option<(Tick, Tick)> {
    let (from, rest) = line.split_once("-->")?;
    let to = rest.split_whitespace().next()?;
    Some((time(from.trim())?, time(to)?))
}

/// `HH:MM:SS,mmm` - or with a full stop - as a tick. The hours may be
/// any number of digits, and the fraction fewer than three.
fn time(text: &str) -> Option<Tick> {
    let (clock, fraction) = text.split_once([',', '.']).unwrap_or((text, "0"));
    let mut parts = clock.split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let number = |digits: &str| -> Option<i64> {
        (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
            .then(|| digits.parse().ok())
            .flatten()
    };
    let (hours, minutes, seconds) = (number(hours)?, number(minutes)?, number(seconds)?);
    let fraction = fraction.get(..fraction.len().min(3))?;
    let millis = number(fraction)? * 10_i64.pow(3 - fraction.len() as u32);
    let total = hours
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)?
        .checked_mul(1000)?
        .checked_add(millis)?;
    Some(Tick::new(total.checked_mul(TICKS_PER_MS)?))
}

/// A tick as `HH:MM:SS,mmm`, to the nearest millisecond; before zero is
/// zero.
fn clock(t: Tick) -> String {
    let millis = (t.get().max(0) + TICKS_PER_MS / 2) / TICKS_PER_MS;
    let (seconds, millis) = (millis / 1000, millis % 1000);
    format!(
        "{:02}:{:02}:{:02},{millis:03}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// Cues as a SubRip file, numbered from one. A blank line inside a cue's
/// words would end it early in any reader, so it is left out.
pub fn write(cues: &[Cue]) -> String {
    let mut out = String::new();
    for (index, cue) in cues.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n",
            index + 1,
            clock(cue.start),
            clock(cue.end)
        ));
        for line in cue.text.lines().filter(|line| !line.trim().is_empty()) {
            out.push_str(line);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

/// Cues as captions where the file times them, the empty ones left out.
/// A cue shorter than a clip can be gets the shortest a clip is.
pub fn to_captions(cues: Vec<Cue>) -> Vec<concat_doc::commands::Cue> {
    cues.into_iter()
        .filter(|cue| !cue.text.trim().is_empty())
        .map(|cue| concat_doc::commands::Cue {
            start: cue.start,
            len: (cue.end - cue.start)
                .to_len()
                .unwrap_or(concat_doc::commands::MIN_LEN),
            words: cue.text.trim().to_owned(),
            times: Vec::new(),
            heard: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(millis: i64) -> Tick {
        Tick::new(millis * TICKS_PER_MS)
    }

    #[test]
    fn a_file_reads_as_its_cues() {
        let cues = parse(
            "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\nthere\r\n\r\n\
             2\r\n00:01:02.05 --> 00:01:03,000 X1:10 X2:20\r\nAgain\r\n",
        );
        assert_eq!(
            cues,
            vec![
                Cue {
                    start: ms(1000),
                    end: ms(2500),
                    text: "Hello\nthere".into(),
                },
                Cue {
                    start: ms(62_050),
                    end: ms(63_000),
                    text: "Again".into(),
                },
            ]
        );
    }

    #[test]
    fn what_is_written_reads_back_the_same() {
        let cues = vec![
            Cue {
                start: ms(1000),
                end: ms(1100),
                text: "Olá\nAção".into(),
            },
            Cue {
                start: ms(3_725_000),
                end: ms(3_726_001),
                text: "Fim".into(),
            },
        ];
        let text = write(&cues);
        assert!(text.starts_with("1\n00:00:01,000 --> 00:00:01,100\nOlá\nAção\n\n2\n01:02:05,000"));
        assert_eq!(parse(&text), cues);
    }

    #[test]
    fn a_blank_line_inside_words_is_not_written_and_junk_has_no_cues() {
        let cue = Cue {
            start: ms(0),
            end: ms(1000),
            text: "One\n\nTwo".into(),
        };
        assert_eq!(parse(&write(&[cue]))[0].text, "One\nTwo");
        assert!(parse("not subtitles at all\n\nreally").is_empty());
        assert!(parse("").is_empty());
        assert!(parse("1\n00:00:xx,000 --> 00:00:01,000\nNo\n").is_empty());
    }

    #[test]
    fn overflowing_times_are_skipped_without_losing_later_cues() {
        for invalid in [
            "200000000000000000:00:00,000",  // hours times 60
            "153722867280912930:08:00,000",  // adding minutes
            "2562047788015216:00:00,000",    // minutes times 60
            "01:00:9223372036854775807,000", // adding seconds
            "00:00:9223372036854776,000",    // seconds to milliseconds
            "00:00:20000000000,000",         // milliseconds to ticks
            "1152921504606846976:00:00,000", // would wrap to zero in release
        ] {
            for timing in [
                format!("{invalid} --> 00:00:02,000"),
                format!("00:00:01,000 --> {invalid}"),
            ] {
                let cues = parse(&format!(
                    "1\n{timing}\nOverflow\n\n2\n00:00:03,000 --> 00:00:04,000\nStill valid\n"
                ));
                assert_eq!(
                    cues,
                    vec![Cue {
                        start: ms(3000),
                        end: ms(4000),
                        text: "Still valid".into(),
                    }],
                    "{timing}"
                );
            }
        }
    }

    #[test]
    fn the_last_whole_millisecond_that_fits_is_preserved() {
        let timestamp = |millis: i64| {
            format!(
                "{}:{:02}:{:02},{:03}",
                millis / 3_600_000,
                millis / 60_000 % 60,
                millis / 1000 % 60,
                millis % 1000
            )
        };
        let last = i64::MAX / TICKS_PER_MS;
        assert_eq!(time(&timestamp(last)), Some(Tick::new(last * TICKS_PER_MS)));
        assert_eq!(time(&timestamp(last + 1)), None);
    }

    /// The formatting players draw is not words: italics, bold, a font's
    /// colour and an override block go, in any case, a line that was
    /// nothing else goes with them, and brackets that are words stay.
    #[test]
    fn formatting_never_reads_as_words() {
        let cues = parse(
            "1\n00:00:01,000 --> 00:00:02,000\n{\\an8}<i>Up here</i>\n\
             <FONT color=\"#ffff00\">Yellow</FONT> and <B>bold</b>\n\
             <i></i>\n\n\
             2\n00:00:03,000 --> 00:00:04,000\nI <3 you, a < b and c > d\n{not a block}\n",
        );
        assert_eq!(cues[0].text, "Up here\nYellow and bold");
        assert_eq!(cues[1].text, "I <3 you, a < b and c > d\n{not a block}");
    }

    /// UTF-8 with or without its mark, UTF-16 in either byte order by its
    /// mark, and the Windows code page of Western Europe for bytes that
    /// are not UTF-8, accented letters and curly quotes included.
    #[test]
    fn every_encoding_subtitles_come_in_reads() {
        let text = "1\n00:00:01,000 --> 00:00:02,000\nAção, “café”\n";
        assert_eq!(decode(text.as_bytes()), text);
        let marked: Vec<u8> = [0xEF, 0xBB, 0xBF].into_iter().chain(text.bytes()).collect();
        assert_eq!(decode(&marked), text);

        let little: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode(&little), text);
        let big: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        assert_eq!(decode(&big), text);
        assert_eq!(parse(&decode(&little))[0].text, "Ação, “café”");

        // "Ação, “café” – Œuvre €5" as Windows-1252 writes it.
        let ansi = b"A\xe7\xe3o, \x93caf\xe9\x94 \x96 \x8cuvre \x805";
        assert_eq!(decode(ansi), "Ação, “café” – Œuvre €5");
    }
}
