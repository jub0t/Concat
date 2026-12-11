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
//! passed over.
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
    blocks(text)
        .filter_map(|block| cue(&block, Read::Import))
        .collect()
}

/// Every block must be a cue with valid times for an update to an existing track.
pub fn parse_correction(text: &str) -> Option<Vec<Cue>> {
    blocks(text)
        .map(|block| cue(&block, Read::Correction))
        .collect()
}

/// Whether a line could be read as cue timings. In corrected words this
/// can indicate two cues run together without their separating blank line.
pub fn is_timing_line(line: &str) -> bool {
    timing(line, Read::Import).is_some()
}

/// Non-empty blocks, including any that do not form a cue. An import
/// skips such blocks; a correction must account for the whole file.
fn blocks(text: &str) -> impl Iterator<Item = Vec<&str>> {
    let mut lines = text.strip_prefix('\u{feff}').unwrap_or(text).lines();
    std::iter::from_fn(move || {
        let mut block = vec![lines.find(|line| !line.trim().is_empty())?];
        block.extend(lines.by_ref().take_while(|line| !line.trim().is_empty()));
        Some(block)
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Read {
    Import,
    Correction,
}

fn cue(block: &[&str], mode: Read) -> Option<Cue> {
    let mut lines = block.iter().copied();
    let (start, end) = match mode {
        Read::Import => lines.find_map(|line| timing(line, mode))?,
        Read::Correction => {
            let first = lines.next()?;
            let counter = first.trim().bytes().all(|b| b.is_ascii_digit());
            timing(if counter { lines.next()? } else { first }, mode)?
        }
    };
    let text = lines.map(str::trim_end).collect::<Vec<_>>().join("\n");
    Some(Cue { start, end, text })
}

/// The two times of a timing line, if it is one.
fn timing(line: &str, mode: Read) -> Option<(Tick, Tick)> {
    let (from, rest) = line.split_once("-->")?;
    let to = rest.split_whitespace().next()?;
    Some((time(from.trim(), mode)?, time(to, mode)?))
}

/// `HH:MM:SS,mmm` - or with a full stop - as a tick. The hours may be
/// any number of digits, and the fraction fewer than three.
fn time(text: &str, mode: Read) -> Option<Tick> {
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
    if mode == Read::Correction && (minutes >= 60 || seconds >= 60 || fraction.len() > 3) {
        return None;
    }
    let fraction = fraction.get(..fraction.len().min(3))?;
    let millis = number(fraction)? * 10_i64.pow(3 - fraction.len() as u32);
    let seconds = hours
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)?;
    let total = seconds.checked_mul(1000)?.checked_add(millis)?;
    Some(Tick::new(total.checked_mul(TICKS_PER_MS)?))
}

/// A tick rounded as on an SRT timing line.
pub fn millis(t: Tick) -> i64 {
    let ticks = t.get().max(0);
    ticks / TICKS_PER_MS + i64::from(ticks % TICKS_PER_MS >= TICKS_PER_MS / 2)
}

/// A tick as `HH:MM:SS,mmm`, to the nearest millisecond; before zero is
/// zero.
pub fn clock(t: Tick) -> String {
    let millis = millis(t);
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
}
