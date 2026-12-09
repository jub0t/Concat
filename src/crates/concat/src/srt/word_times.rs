// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Match proofread words to what was said. Exact words anchor the edits
//! around them; inserting a word gives it no recording time of its own.

use std::collections::HashMap;
use std::ops::Range;

use concat_doc::model::{TimedWord, Title};

struct Part<'a> {
    text: &'a str,
    range: Range<u32>,
}

/// Speech recognition can time several words within one unspaced string.
/// In that case match its characters, keeping the recogniser's own spans.
#[derive(Clone, Copy)]
enum Units {
    Words,
    PunctuationApart,
    Characters,
}

fn parts(text: &str, units: Units) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    let mut chars = text.char_indices().enumerate().peekable();
    while let Some((from, (at, c))) = chars.next() {
        if c.is_whitespace() {
            continue;
        }
        let mut to = from + 1;
        let continues = |next: char| match units {
            Units::Words => !next.is_whitespace(),
            Units::PunctuationApart => c.is_alphanumeric() && next.is_alphanumeric(),
            Units::Characters => false,
        };
        while chars.next_if(|(_, (_, next))| continues(*next)).is_some() {
            to += 1;
        }
        let end = chars.peek().map_or(text.len(), |(_, (byte, _))| *byte);
        parts.push(Part {
            text: &text[at..end],
            range: from as u32..to as u32,
        });
    }
    parts
}

fn occurrences<'a>(parts: &[Part<'a>]) -> HashMap<&'a str, Vec<usize>> {
    let mut found = HashMap::new();
    for (i, part) in parts.iter().enumerate() {
        found.entry(part.text).or_insert_with(Vec::new).push(i);
    }
    found
}

/// A modest spelling change is recognisable even if every word in a cue
/// was corrected. When words bear no resemblance, SRT supplies no times.
fn resembles(a: &str, b: &str) -> bool {
    let common_start = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let common_end = a
        .chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a_len, b_len) = (a.chars().count(), b.chars().count());
    if common_start + common_end >= a_len.min(b_len).div_ceil(2) {
        return true;
    }
    // A transposition ("teh" for "the") changes two adjacent characters.
    if a_len == b_len && common_start + common_end + 2 == a_len {
        let mut left = a.chars().skip(common_start);
        let mut right = b.chars().skip(common_start);
        let first = right.next();
        return left.next() == right.next() && left.next() == first;
    }
    false
}

fn align(old: &[Part<'_>], new: &[Part<'_>]) -> Vec<Option<usize>> {
    let was = occurrences(old);
    let now = occurrences(new);
    // Pair repeated words in order only when the count is unchanged.
    // If an exact pair crosses another, their order in the file no longer
    // tells us which time belongs where.
    let mut candidates: Vec<_> = Vec::new();
    for (text, from) in &was {
        if let Some(to) = now.get(text)
            && from.len() == to.len()
        {
            candidates.extend(from.iter().copied().zip(to.iter().copied()));
        }
    }
    candidates.sort_unstable();
    let mut right = new.len();
    let mut usable: Vec<_> = candidates
        .iter()
        .rev()
        .map(|&(_, j)| {
            let ordered = j < right;
            right = right.min(j);
            ordered
        })
        .collect();
    usable.reverse();
    let mut floor = 0;
    let mut anchors: Vec<_> = candidates
        .into_iter()
        .zip(usable)
        .filter_map(|((i, j), ordered)| {
            let keep = ordered && j >= floor;
            floor = floor.max(j + 1);
            keep.then_some((i, j))
        })
        .collect();
    let anchored = !anchors.is_empty();
    anchors.push((old.len(), new.len()));

    let mut mapped = vec![None; old.len()];
    let (mut a, mut b) = (0, 0);
    for (i, j) in anchors {
        // A one-for-one proofreading change keeps the original time.
        // Repeated or moved words must not donate times to another word.
        if i - a == j - b {
            for (step, (x, y)) in old[a..i].iter().zip(&new[b..j]).enumerate() {
                if x.text == y.text
                    || (!was.contains_key(y.text)
                        && !now.contains_key(x.text)
                        && ((anchored && i - a == 1) || resembles(x.text, y.text)))
                {
                    mapped[a + step] = Some(b + step);
                }
            }
        }
        if i < old.len() {
            mapped[i] = Some(j);
        }
        (a, b) = (i + 1, j + 1);
    }
    mapped
}

/// The old and new range of each recognisable word, with the same time
/// and keyword flag. Nothing in the SRT can create a new timed word.
pub(super) fn corrected(source: &Title, text: &str) -> Vec<(TimedWord, TimedWord)> {
    if source.words.is_empty() {
        return Vec::new();
    }
    // ASR may omit a trailing comma, or time multiple words inside a
    // single unspaced string. Use the coarsest units that represent all
    // original word boundaries.
    let mut units = Units::Words;
    let mut old = parts(&source.content, units);
    for finer in [Units::PunctuationApart, Units::Characters] {
        if source.words.iter().all(|word| {
            old.binary_search_by_key(&word.from, |p| p.range.start)
                .is_ok()
                && old.binary_search_by_key(&word.to, |p| p.range.end).is_ok()
        }) {
            break;
        }
        units = finer;
        old = parts(&source.content, units);
    }
    let new = parts(text, units);
    let map = align(&old, &new);
    source
        .words
        .iter()
        .filter_map(|&word| {
            let lo = old.partition_point(|p| p.range.end <= word.from);
            let hi = old.partition_point(|p| p.range.start < word.to);
            let slots = map.get(lo..hi)?;
            let first = (*slots.first()?)?;
            if !slots
                .iter()
                .enumerate()
                .all(|(i, &slot)| slot == Some(first + i))
            {
                return None;
            }
            Some((
                word,
                TimedWord {
                    from: new[first].range.start,
                    to: new[first + slots.len() - 1].range.end,
                    ..word
                },
            ))
        })
        .collect()
}
