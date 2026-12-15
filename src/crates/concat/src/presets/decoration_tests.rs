// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A text preset file can rule its words: `underline` and `strikethrough`
//! in its `[style]`, each off unless the file turns it on.

use super::*;

/// The look a preset file with `style` lines gives a title.
fn look(style: &str) -> Title {
    let text = format!("id = \"t.rules\"\nname = \"Rules\"\n\n[style]\n{style}\n");
    parse(&text, None).expect("the preset parses").1.style
}

#[test]
fn a_preset_rules_its_words_only_when_it_says_so() {
    for (lines, want) in [
        ("", (false, false)),
        ("underline = true", (true, false)),
        ("strikethrough = true", (false, true)),
        ("underline = true\nstrikethrough = true", (true, true)),
        ("underline = false\nstrikethrough = false", (false, false)),
    ] {
        let title = look(lines);
        assert_eq!((title.underline, title.strikethrough), want, "{lines:?}");
    }
}

/// A rule set beside the other typography keeps them: case, weight and
/// slant are read as before.
#[test]
fn rules_sit_beside_the_rest_of_the_typography() {
    let title = look("underline = true\ntextCase = \"upper\"\nfontWeight = 700\nitalic = true");
    assert!(title.underline && !title.strikethrough);
    assert_eq!(title.case, TextCase::Upper);
    assert!((title.font_weight - 700.0).abs() < 1e-9);
    assert!(title.italic);
}
