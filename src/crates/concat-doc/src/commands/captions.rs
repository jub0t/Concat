// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! `editCaptions`: a caption list's edits, made as one step.
//!
//! A caption is a title on a caption lane. Its words are what whitespace
//! parts in its text, counted from zero; a word's time, where it has one,
//! is its timed word's (see [`TimedWord`]).

use crate::id::TypedId;
use crate::model::{Content, Item, ItemId, LaneId, TimedWord, Title, realign_words, word_spans};
use crate::time::{Rate, Snap, TICKS_PER_SECOND, Tick, TickDur, TickLen};

use super::heard::heard_at;
use super::place::is_free;
use super::{CommandError, Ed, first_line, refuse};

/// One edit of a caption list, as `editCaptions` takes them.
#[derive(Clone, PartialEq, Debug)]
pub enum CaptionEdit {
    /// New words for a caption. Each word keeps its time where the words
    /// are as many as before, one for one; otherwise each word still there
    /// keeps its own.
    SetText {
        /// The caption.
        item: ItemId,
        /// Its words; not blank.
        text: String,
    },
    /// A caption cut in two before one of its words: the second part
    /// starts where that word is said, or, for a word with no time, as far
    /// into the caption as the word is into its text.
    Split {
        /// The caption.
        item: ItemId,
        /// The word the second part starts with; not the first.
        at_word: usize,
    },
    /// A caption joined with the next on its lane, which goes: the one
    /// caption runs from the first's start to the second's end, its words
    /// both's with a space between.
    Merge {
        /// The first caption.
        item: ItemId,
    },
    /// Captions moved along their lanes by as much each, none before
    /// zero. A caption moved is placed by hand, and is heard in nothing.
    Shift {
        /// The captions.
        items: Vec<ItemId>,
        /// How far; later above zero.
        by: TickDur,
    },
    /// One of a caption's words marked as a keyword, or not. A word with
    /// no time is given one as far into the caption as it is into its
    /// text.
    SetKeyword {
        /// The caption.
        item: ItemId,
        /// The word.
        word: usize,
        /// A keyword.
        on: bool,
    },
    /// Every caption's text with `find` replaced by `with`; how many were
    /// replaced is the command's count.
    Replace {
        /// What to find; not empty.
        find: String,
        /// What to put in its place.
        with: String,
        /// Upper and lower case are told apart.
        match_case: bool,
        /// Only where `find` is a whole word: no letter or digit just
        /// before or after it.
        whole_word: bool,
        /// One caption lane; none for every caption lane of the sequence
        /// showing.
        lane: Option<LaneId>,
    },
    /// Captions taken away.
    Delete {
        /// The captions.
        items: Vec<ItemId>,
    },
}

/// The title of a caption, and the caption.
fn caption(ed: &Ed<'_>, id: ItemId) -> Result<(Item, Title), CommandError> {
    let item = ed.item(id)?;
    let on_captions =
        ed.d.lanes
            .get(item.lane)
            .is_some_and(|lane| lane.captions.is_some());
    match &item.content {
        Content::Title(title) if on_captions => Ok(((*item).clone(), title.clone())),
        _ => refuse("That is not a caption."),
    }
}

/// Seconds in ticks.
fn seconds(t: TickDur) -> f64 {
    t.get() as f64 / TICKS_PER_SECOND as f64
}

/// `old`'s timed words on `new`: one for one where the words are as many,
/// each word still there keeping its own otherwise.
pub(crate) fn words_for(old: &Title, new: &str) -> Vec<TimedWord> {
    let before = word_spans(&old.content);
    let after = word_spans(new);
    if before.len() == after.len() {
        let mut out = Vec::new();
        for (word, (_, from, to)) in before.iter().zip(&after) {
            if let Some(timed) = old.words.iter().find(|w| w.from == word.1) {
                out.push(TimedWord {
                    from: *from,
                    to: *to,
                    ..*timed
                });
            }
        }
        return out;
    }
    realign_words(&old.content, &old.words, new)
}

/// Where in a caption's content its `index`th word is said, in seconds:
/// its timed word's start, or as far in as it is into the text.
fn word_time(item: &Item, title: &Title, span: (u32, u32)) -> f64 {
    if let Some(timed) = title.words.iter().find(|w| w.from == span.0) {
        return timed.start;
    }
    let chars = title.content.chars().count().max(1) as f64;
    seconds(item.offset - Tick::ZERO) + seconds(item.len.dur()) * f64::from(span.0) / chars
}

/// Share an untimed cue by character count, on a frame where both
/// halves can appear.
fn proportional_cut(start: Tick, len: TickLen, rate: Rate, head: u32, tail: u32) -> Option<Tick> {
    let share = len
        .dur()
        .scaled(i64::from(head), i64::from(head) + i64::from(tail))?;
    let wanted = rate.snap(start.checked_add(share)?, Snap::Nearest)?;
    let first_frame = rate.snap(start, Snap::Ceil)?;
    let earliest = rate.frame_start(rate.frame_at(first_frame)?.checked_add(1)?)?;
    let latest = rate.snap(start.checked_add(len)? - TickDur::new(1), Snap::Floor)?;
    (earliest <= latest).then(|| wanted.clamp(earliest, latest))
}

/// The last sound before the cut and the first after it. An untimed word
/// against either edge leaves that edge unknown; punctuation can sit
/// outside the recognised word's range.
fn spoken_cut(
    item: &Item,
    title: &Title,
    head: &str,
    tail: &str,
    tail_from: u32,
) -> Option<(Tick, Tick)> {
    let head_len = head.chars().count() as u32;
    let i = title.words.partition_point(|word| word.to <= head_len);
    let before = title.words.get(i.checked_sub(1)?)?;
    let after = title.words.get(i)?;
    if head
        .chars()
        .skip(before.to as usize)
        .any(char::is_alphanumeric)
        || tail
            .chars()
            .take(after.from.checked_sub(tail_from)? as usize)
            .any(char::is_alphanumeric)
    {
        return None;
    }
    let on_timeline = |seconds| {
        item.start
            .checked_add(Tick::from_display_seconds(seconds)?.checked_since(item.offset)?)
    };
    let end = on_timeline(before.end)?;
    let start = on_timeline(after.start)?;
    (item.start < end && end <= start && start < item.end()?).then_some((end, start))
}

/// Every place `find` is in `text`, as ranges of characters, as a
/// [`CaptionEdit::Replace`] finds them: none for an empty `find`.
pub fn caption_matches(
    text: &str,
    find: &str,
    match_case: bool,
    whole_word: bool,
) -> Vec<(usize, usize)> {
    let fold = |c: char| -> String {
        if match_case {
            c.to_string()
        } else {
            c.to_lowercase().collect()
        }
    };
    let text: Vec<char> = text.chars().collect();
    let find: Vec<String> = find.chars().map(fold).collect();
    let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric());
    let mut out = Vec::new();
    let mut at = 0;
    while at + find.len() <= text.len() && !find.is_empty() {
        let hit = find
            .iter()
            .enumerate()
            .all(|(k, want)| fold(text[at + k]) == *want);
        let end = at + find.len();
        let alone = !whole_word
            || (!word(at.checked_sub(1).and_then(|b| text.get(b))) && !word(text.get(end)));
        if hit && alone {
            out.push((at, end));
            at = end;
        } else {
            at += 1;
        }
    }
    out
}

impl Ed<'_> {
    /// `editCaptions`.
    pub(crate) fn edit_captions(&mut self, edits: &[CaptionEdit]) -> Result<(), CommandError> {
        let mut count = 0;
        for edit in edits {
            match edit {
                CaptionEdit::SetText { item, text } => self.set_caption_text(*item, text)?,
                CaptionEdit::Split { item, at_word } => self.split_caption(*item, *at_word)?,
                CaptionEdit::Merge { item } => self.merge_caption(*item)?,
                CaptionEdit::Shift { items, by } => self.shift_captions(items, *by)?,
                CaptionEdit::SetKeyword { item, word, on } => {
                    self.set_keyword(*item, *word, *on)?;
                }
                CaptionEdit::Replace {
                    find,
                    with,
                    match_case,
                    whole_word,
                    lane,
                } => {
                    count +=
                        self.replace_in_captions(find, with, *match_case, *whole_word, *lane)?
                }
                CaptionEdit::Delete { items } => {
                    for id in items {
                        caption(self, *id)?;
                    }
                    self.remove_clips(items, false)?;
                }
            }
        }
        self.out.count = Some(count);
        Ok(())
    }

    fn set_caption_text(&mut self, id: ItemId, text: &str) -> Result<(), CommandError> {
        let (_, title) = caption(self, id)?;
        if text.trim().is_empty() {
            return refuse("A caption needs words: delete it instead.");
        }
        let words = words_for(&title, text);
        self.update(id, |item| {
            item.name = first_line(text);
            if let Content::Title(title) = &mut item.content {
                if title.content.chars().count() != text.chars().count() {
                    title.runs.clear();
                }
                title.content = text.to_owned();
                title.words = words;
            }
        })
    }

    /// Enter in the text inspector. A timed word under the caret goes
    /// whole to the tail, as it does for a split in the caption list.
    pub(crate) fn split_caption_at_caret(
        &mut self,
        id: ItemId,
        at_byte: usize,
    ) -> Result<(), CommandError> {
        let item = self.item(id)?;
        let Content::Title(title) = &item.content else {
            return Ok(());
        };
        let Some(lane) = self.d.lanes.get(item.lane).filter(|l| l.captions.is_some()) else {
            return Ok(());
        };
        let Some((mut left, mut right)) = title.content.split_at_checked(at_byte) else {
            return Ok(());
        };
        let caret = left.chars().count() as u32;
        if let Some(word) = title.words.iter().find(|w| w.from < caret && caret < w.to)
            && let Some((start, _)) = title.content.char_indices().nth(word.from as usize)
        {
            (left, right) = title.content.split_at(start);
        }
        let (head, tail) = (left.trim_end(), right.trim_start());
        if head.is_empty() || tail.is_empty() {
            return Ok(());
        }
        let head_len = head.chars().count() as u32;
        let tail_len = tail.chars().count() as u32;
        let tail_from = title.content[..title.content.len() - tail.len()]
            .chars()
            .count() as u32;
        let cut = if title.words.is_empty() {
            let Some(sequence) = self.d.sequences.get(lane.sequence) else {
                return Ok(());
            };
            proportional_cut(
                item.start,
                item.len,
                sequence.frame.rate,
                head_len,
                tail_len,
            )
            .map(|at| (at, at))
        } else {
            spoken_cut(&item, title, head, tail, tail_from)
        };
        let Some((head_end, tail_start)) = cut else {
            return Ok(());
        };
        let Some(head_duration) = (head_end - item.start).to_len() else {
            return Ok(());
        };
        let Some(tail_id) = self.split_one(id, tail_start, TickDur::ZERO)? else {
            return Ok(());
        };
        let clip = item.heard.map(|heard| heard.clip);
        for (piece, text, from, len) in [
            (id, head, 0, head_len),
            (tail_id, tail, tail_from, tail_len),
        ] {
            self.update(piece, |item| {
                if piece == id {
                    item.len = head_duration;
                }
                if let Content::Title(title) = &mut item.content {
                    item.name = first_line(text);
                    title.content = text.to_owned();
                    title.runs.retain_mut(|run| {
                        run.start = run.start.saturating_sub(from).min(len);
                        run.end = run.end.saturating_sub(from).min(len);
                        run.start < run.end
                    });
                    title.words.retain_mut(|word| {
                        if word.from < from || word.to - from > len {
                            return false;
                        }
                        word.from -= from;
                        word.to -= from;
                        true
                    });
                }
            })?;
            self.hear_again(piece, clip)?;
            if clip.is_some() && self.item(piece)?.heard.is_none() {
                return refuse("This caption would no longer be heard in its clip.");
            }
        }
        self.created_item(tail_id);
        Ok(())
    }

    fn split_caption(&mut self, id: ItemId, at_word: usize) -> Result<(), CommandError> {
        let (item, title) = caption(self, id)?;
        let spans = word_spans(&title.content);
        let Some((_, cut, _)) = spans.get(at_word).filter(|_| at_word > 0).cloned() else {
            return refuse("A caption is split before one of its words after the first.");
        };
        let said = word_time(&item, &title, (cut, 0));
        let zero = item.start - (item.offset - Tick::ZERO);
        let Some(at) = Tick::from_display_seconds(zero.display_seconds() + said) else {
            return refuse("That word is said past the end of time.");
        };
        let Some(tail) = self.split_one(id, at, TickDur::ZERO)? else {
            return refuse("That word is said outside the caption.");
        };
        let chars: Vec<char> = title.content.chars().collect();
        let head_text: String = chars[..cut as usize].iter().collect();
        let tail_text: String = chars[cut as usize..].iter().collect();
        let (head_text, tail_text) = (head_text.trim_end().to_owned(), tail_text);
        let head_words: Vec<TimedWord> = title
            .words
            .iter()
            .filter(|w| w.to <= head_text.chars().count() as u32)
            .copied()
            .collect();
        let tail_words: Vec<TimedWord> = title
            .words
            .iter()
            .filter(|w| w.from >= cut)
            .map(|w| TimedWord {
                from: w.from - cut,
                to: w.to - cut,
                ..*w
            })
            .collect();
        let clip = item.heard.map(|heard| heard.clip);
        for (id, text, words) in [(id, head_text, head_words), (tail, tail_text, tail_words)] {
            self.update(id, |item| {
                item.name = first_line(&text);
                if let Content::Title(title) = &mut item.content {
                    title.content = text;
                    title.runs.clear();
                    title.words = words;
                }
            })?;
            self.hear_again(id, clip)?;
        }
        self.out.created = Some(tail.any());
        Ok(())
    }

    /// A caption cut or joined, heard again in `clip` over what it now
    /// spans when it was heard in it: its content time starting where it
    /// starts, its words timed from there.
    fn hear_again(&mut self, id: ItemId, clip: Option<ItemId>) -> Result<(), CommandError> {
        let item = self.item(id)?;
        let heard = clip.and_then(|clip| heard_at(self.d, clip, item.lane, item.start, item.len));
        let shift = seconds(item.offset - Tick::ZERO);
        self.update(id, |item| {
            item.heard = heard;
            if heard.is_some() {
                item.offset = Tick::ZERO;
                if let Content::Title(title) = &mut item.content {
                    for word in &mut title.words {
                        word.start = (word.start - shift).max(0.0);
                        word.end = (word.end - shift).max(word.start);
                    }
                }
            }
        })
    }

    fn merge_caption(&mut self, id: ItemId) -> Result<(), CommandError> {
        let (first, title) = caption(self, id)?;
        let next = self
            .d
            .items
            .index()
            .on_lane(first.lane)
            .find(|(other, start, _)| *other != id && *start >= first.start)
            .map(|(other, _, _)| other);
        let Some(next) = next else {
            return refuse("There is no caption after it to join.");
        };
        let (second, then) = caption(self, next)?;
        let Some(end) = second.end() else {
            return refuse("That caption ends past the end of time.");
        };
        let joined = format!("{} {}", title.content.trim_end(), then.content.trim_start());
        let lead = title.content.trim_end().chars().count() as u32 + 1;
        let trimmed =
            then.content.chars().count() as u32 - then.content.trim_start().chars().count() as u32;
        // The second's words, timed from the first's content zero.
        let zero = |item: &Item| item.start - (item.offset - Tick::ZERO);
        let gap = seconds(zero(&second) - zero(&first));
        let mut words = title.words.clone();
        words.extend(
            then.words
                .iter()
                .filter(|w| w.from >= trimmed)
                .map(|w| TimedWord {
                    start: w.start + gap,
                    end: w.end + gap,
                    from: w.from - trimmed + lead,
                    to: w.to - trimmed + lead,
                    ..*w
                }),
        );
        let Some(len) = (end - first.start).to_len() else {
            return refuse("Those captions are out of order.");
        };
        let same_clip = match (first.heard, second.heard) {
            (Some(a), Some(b)) if a.clip == b.clip => Some(a.clip),
            _ => None,
        };
        self.take_out(next)?;
        self.update(id, |item| {
            item.len = len;
            item.name = first_line(&joined);
            if let Content::Title(title) = &mut item.content {
                title.content = joined.clone();
                title.runs.clear();
                title.words = crate::model::tidy_words(&joined, &words);
            }
        })?;
        self.hear_again(id, same_clip)
    }

    fn shift_captions(&mut self, items: &[ItemId], by: TickDur) -> Result<(), CommandError> {
        let mut moves = Vec::new();
        for id in items {
            let (item, _) = caption(self, *id)?;
            moves.push((*id, item.lane, (item.start + by).max(Tick::ZERO), item.len));
        }
        for (id, lane, start, len) in &moves {
            if !is_free(self.d, *lane, *start, *len, items) {
                return refuse("That would run a caption into another.");
            }
            for (other, l, s, n) in &moves {
                let apart = *s + *n <= *start || *start + *len <= *s;
                if other != id && l == lane && !apart {
                    return refuse("That would run a caption into another.");
                }
            }
        }
        for (id, _, start, _) in moves {
            self.update(id, |item| item.start = start)?;
        }
        Ok(())
    }

    fn set_keyword(&mut self, id: ItemId, word: usize, on: bool) -> Result<(), CommandError> {
        let (item, title) = caption(self, id)?;
        let spans = word_spans(&title.content);
        let Some((_, from, to)) = spans.get(word).cloned() else {
            return refuse("The caption has no such word.");
        };
        let mut words = title.words.clone();
        match words.iter_mut().find(|w| w.from == from) {
            Some(timed) => timed.keyword = on,
            None => {
                let start = word_time(&item, &title, (from, to));
                let next = spans
                    .get(word + 1)
                    .map(|(_, f, t)| word_time(&item, &title, (*f, *t)))
                    .unwrap_or(start);
                let at = words
                    .iter()
                    .position(|w| w.from > from)
                    .unwrap_or(words.len());
                words.insert(
                    at,
                    TimedWord {
                        start,
                        end: next.max(start),
                        from,
                        to,
                        keyword: on,
                    },
                );
            }
        }
        // A word given a time between others keeps them in order.
        let words = crate::model::tidy_words(&title.content, &words);
        self.update(id, |item| {
            if let Content::Title(title) = &mut item.content {
                title.words = words;
            }
        })
    }

    fn replace_in_captions(
        &mut self,
        find: &str,
        with: &str,
        match_case: bool,
        whole_word: bool,
        lane: Option<LaneId>,
    ) -> Result<usize, CommandError> {
        if find.is_empty() {
            return refuse("There is nothing to find.");
        }
        let lanes: Vec<LaneId> = match lane {
            Some(lane) => vec![lane],
            None => {
                let sequence = self.showing()?;
                let lanes: Vec<LaneId> = self
                    .d
                    .lanes
                    .index()
                    .of(sequence)
                    .map(|(id, _)| id)
                    .collect();
                lanes
                    .into_iter()
                    .filter(|id| self.d.lanes.get(*id).is_some_and(|l| l.captions.is_some()))
                    .collect()
            }
        };
        let mut count = 0;
        for lane in lanes {
            if self.d.lanes.get(lane).is_none_or(|l| l.captions.is_none()) {
                return refuse("That is not a caption lane.");
            }
            let on: Vec<ItemId> = self
                .d
                .items
                .index()
                .on_lane(lane)
                .map(|(id, _, _)| id)
                .collect();
            for id in on {
                let Ok((_, title)) = caption(self, id) else {
                    continue;
                };
                let hits = caption_matches(&title.content, find, match_case, whole_word);
                if hits.is_empty() {
                    continue;
                }
                let chars: Vec<char> = title.content.chars().collect();
                let mut text = String::new();
                let mut after = 0;
                for (from, to) in &hits {
                    text.extend(&chars[after..*from]);
                    text.push_str(with);
                    after = *to;
                }
                text.extend(&chars[after..]);
                if text.trim().is_empty() {
                    continue;
                }
                count += hits.len();
                self.set_caption_text(id, &text)?;
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::caption_matches;

    #[test]
    fn find_tells_case_and_whole_words_apart_when_asked() {
        assert_eq!(
            caption_matches("Cat cat concat", "cat", false, false).len(),
            3
        );
        assert_eq!(
            caption_matches("Cat cat concat", "cat", true, false).len(),
            2
        );
        assert_eq!(
            caption_matches("Cat cat concat", "cat", false, true),
            [(0, 3), (4, 7)]
        );
        assert_eq!(caption_matches("aaa", "aa", false, false), [(0, 2)]);
    }
}
