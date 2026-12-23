// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What a word is, in one place: where a text's words are, whether two of
//! them have a space between, and how wide a line of them reads.
//!
//! Most scripts part their words with spaces, and there a word is what the
//! spaces part, its punctuation on it. Chinese, Japanese, Thai, Lao, Khmer
//! and Burmese do not: a sentence is one unbroken run, and its words are
//! found by a dictionary. Taking such a run for one word made a caption of
//! a whole sentence that nothing could cut and no word style could follow.

use icu_segmenter::WordSegmenter;
use icu_segmenter::options::WordBreakInvariantOptions;

/// The words of `text`, each with the characters it starts at and ends one
/// past: what whitespace parts, and within that, in the scripts written
/// without spaces, the words a dictionary finds. Punctuation stays on the
/// word before it, and an opening bracket or quote on the word after.
pub fn word_spans(text: &str) -> Vec<(String, u32, u32)> {
    let mut out = Vec::new();
    let mut run = String::new();
    let mut from = 0u32;
    for (at, c) in (0u32..).zip(text.chars()) {
        if c.is_whitespace() {
            part(&std::mem::take(&mut run), from, &mut out);
        } else {
            if run.is_empty() {
                from = at;
            }
            run.push(c);
        }
    }
    part(&run, from, &mut out);
    out
}

/// The words of `run`, which has no space in it and starts at character
/// `from`, added to `out`.
fn part(run: &str, from: u32, out: &mut Vec<(String, u32, u32)>) {
    let mut at = from;
    let mut push = |word: &str| {
        let to = at + word.chars().count() as u32;
        out.push((word.to_owned(), at, to));
        at = to;
    };
    if run.is_empty() {
        return;
    }
    if !run.chars().any(unspaced) {
        push(run);
        return;
    }
    let segmenter = WordSegmenter::new_auto(WordBreakInvariantOptions::default());
    let mut start = 0;
    // Whether the word so far has a letter or a digit in it: until it does
    // it is only an opening bracket, which goes with what follows.
    let mut lettered = false;
    let mut before = 0;
    for end in segmenter.segment_str(run).filter(|&end| end > 0) {
        let piece = &run[before..end];
        let letters = piece.chars().any(char::is_alphanumeric);
        let opens = !letters && piece.chars().all(opening);
        let apart = run[..before].chars().next_back().is_some_and(tight)
            || piece.chars().next().is_some_and(tight);
        if lettered && apart && (letters || opens) {
            push(&run[start..before]);
            start = before;
            lettered = false;
        }
        lettered |= letters;
        before = end;
    }
    push(&run[start..]);
}

/// Whether a space goes between `before` and `after` when they are written
/// one after the other: not where either meets the other in a script
/// written without them.
pub fn spaced(before: &str, after: &str) -> bool {
    !(before.chars().next_back().is_some_and(tight) || after.chars().next().is_some_and(tight))
}

/// `words` written one after the other, spaced as their script is, with
/// the characters each starts at and ends one past.
pub fn join_words<'a>(words: impl IntoIterator<Item = &'a str>) -> (String, Vec<(u32, u32)>) {
    let mut text = String::new();
    let mut spans = Vec::new();
    let mut count = 0u32;
    for word in words {
        if !text.is_empty() && spaced(&text, word) {
            text.push(' ');
            count += 1;
        }
        let from = count;
        text.push_str(word);
        count += word.chars().count() as u32;
        spans.push((from, count));
    }
    (text, spans)
}

/// How wide `text` reads, in columns: a Chinese, Japanese or Korean
/// character fills two, as it does in every subtitle standard, and any
/// other one.
pub fn columns(text: &str) -> usize {
    text.chars().map(|c| if wide(c) { 2 } else { 1 }).sum()
}

/// A letter of a script that does not part its words with spaces.
fn unspaced(c: char) -> bool {
    matches!(u32::from(c),
        // Thai and Lao, Burmese, Khmer.
        0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0xA9E0..=0xA9FF | 0xAA60..=0xAA7F
        // Han, its radicals and its marks.
        | 0x2E80..=0x2FDF | 0x3005..=0x3007 | 0x3021..=0x3029
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF
        // Kana, full and half width.
        | 0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F)
}

/// A character no space is written beside: [`unspaced`], or the
/// punctuation that goes with it, which has its own room built in.
fn tight(c: char) -> bool {
    unspaced(c) || matches!(u32::from(c), 0x3001..=0x303F | 0xFF01..=0xFF65)
}

/// A character two columns wide.
fn wide(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFF01..=0xFF60 | 0xFFE0..=0xFFE6
        | 0x20000..=0x3FFFF)
}

/// Punctuation that belongs to the word after it.
fn opening(c: char) -> bool {
    matches!(
        c,
        '「' | '『'
            | '（'
            | '《'
            | '〈'
            | '【'
            | '〔'
            | '“'
            | '‘'
            | '('
            | '['
            | '{'
            | '<'
            | '¿'
            | '¡'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        let spans = word_spans(text);
        let chars: Vec<char> = text.chars().collect();
        for (word, from, to) in &spans {
            let there: String = chars[*from as usize..*to as usize].iter().collect();
            assert_eq!(&there, word, "the word is where it says");
        }
        spans.into_iter().map(|(word, _, _)| word).collect()
    }

    #[test]
    fn words_with_spaces_are_what_the_spaces_part() {
        assert_eq!(
            words("  Don't stop, \"ok\" (3.5) well-known\n한국어 자막은 "),
            [
                "Don't",
                "stop,",
                "\"ok\"",
                "(3.5)",
                "well-known",
                "한국어",
                "자막은"
            ]
        );
        assert!(words(" \n").is_empty());
    }

    #[test]
    fn a_chinese_sentence_is_its_words_and_punctuation_stays_on_them() {
        assert_eq!(
            words("今天天气很好，我们去公园。"),
            ["今天", "天气", "很好，", "我们", "去", "公园。"]
        );
        let quoted = words("他说：“你好！”然后走了");
        assert!(quoted.contains(&"“你好！”".to_owned()), "{quoted:?}");
        assert!(quoted.contains(&"说：".to_owned()), "{quoted:?}");
    }

    #[test]
    fn japanese_and_thai_have_words_too() {
        for text in ["今日は天気がいいですね。", "วันนี้อากาศดีมาก"]
        {
            let found = words(text);
            assert!(found.len() >= 3, "{found:?}");
            assert_eq!(found.concat(), text);
        }
    }

    #[test]
    fn latin_words_among_chinese_are_whole() {
        assert_eq!(
            words("用Python3.9写代码").first().map(String::as_str),
            Some("用")
        );
        assert!(words("用Python写代码").contains(&"Python".to_owned()));
    }

    #[test]
    fn words_join_as_their_script_is_written() {
        let text = "今天天气很好，我们去公园。";
        let parts = words(text);
        let (joined, spans) = join_words(parts.iter().map(String::as_str));
        assert_eq!(joined, text);
        assert_eq!(
            spans.last().map(|span| span.1),
            Some(text.chars().count() as u32)
        );
        assert_eq!(join_words(["so", "we", "went"]).0, "so we went");
        assert_eq!(join_words(["한국어", "자막"]).0, "한국어 자막");
    }

    #[test]
    fn a_wide_character_is_two_columns() {
        assert_eq!(columns("今天ok"), 6);
        assert_eq!(columns("자막"), 4);
        assert_eq!(columns("วัน"), 3);
    }
}
