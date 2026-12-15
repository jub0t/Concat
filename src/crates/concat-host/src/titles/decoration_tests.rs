// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A title's underline and strikethrough reach the painter, and a ruled
//! title is painted as a picture of its own.

use super::*;
use crate::test_doc::{Doc, at, long};
use concat_doc::commands::Command;

/// The painter's two rule switches.
fn rules_of(style: &TitleStyle) -> (bool, bool) {
    (style.underline, style.strikethrough)
}

fn scratch(name: &str) -> AppDirs {
    let dir = std::env::temp_dir().join(format!(
        "concat-title-rules-test-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    AppDirs {
        config: dir.join("config"),
        data: dir.join("data"),
    }
}

fn words(underline: bool, strikethrough: bool) -> Title {
    Title {
        content: "Ruled words".into(),
        underline,
        strikethrough,
        ..Title::default()
    }
}

#[test]
fn a_titles_rules_reach_the_painter() {
    for (underline, strikethrough) in [(false, false), (true, false), (false, true), (true, true)] {
        assert_eq!(
            rules_of(&title_style(&words(underline, strikethrough))),
            (underline, strikethrough)
        );
    }
}

/// Each of the four ways a title can be ruled is a picture of its own on
/// the timeline: the file painted for it differs from the others'.
#[test]
fn a_ruled_title_is_painted_with_its_rules() {
    let dirs = scratch("painted");
    let titles = Titles::new(&dirs);
    let mut pictures: Vec<Vec<u8>> = Vec::new();
    for (underline, strikethrough) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut doc = Doc::new();
        doc.item(Command::AddTextClip {
            start: at(0.0),
            len: Some(long(2.0)),
            lane: None,
            above: false,
            offset_y: None,
            title: Some(words(underline, strikethrough)),
        });
        let clips = titles.clips(doc.model(), 640, 360);
        assert_eq!(clips.len(), 1, "one title painted");
        let png = std::fs::read(&clips[0].clip.path).expect("the painted file");
        assert!(
            !pictures.contains(&png),
            "underline {underline}, strikethrough {strikethrough}: a picture of its own"
        );
        pictures.push(png);
    }
    let _ = std::fs::remove_dir_all(dirs.config.parent().expect("the scratch folder"));
}
