// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The moments of a file the app has transcribed, weighed: `cargo run -p
//! concat-footage --example moments -- <app data folder> <file> <heard by>`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use concat_doc::commands::{Command, made};
use concat_doc::model::{Media, MediaKind, Model, Size};
use concat_doc::{Document, TICKS_PER_SECOND, Tick, TickLen};
use concat_footage::edits::seconds;
use concat_footage::moments::{Lengths, find};
use concat_footage::sound::Sound;
use concat_footage::transcript::{Facts, Known, lines};
use concat_footage::words::Said;
use concat_host::dirs::AppDirs;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [data, file, heard_by, ..] = args.as_slice() else {
        return Err("which app data, which file, heard by what?".into());
    };
    let dirs = AppDirs::under(&PathBuf::from(data));
    let path = Path::new(file);
    let never = AtomicBool::new(false);
    let sound =
        Sound::of(&dirs, path, None, &never, &mut |_| {}).map_err(|error| format!("{error:?}"))?;
    let said = Said::known(&dirs, path, None, heard_by, None).ok_or("nothing heard of it")?;
    let mut doc = Document::<Model>::new();
    let mut run = |command| {
        let (after, applied) = made(&doc, &command).map_err(|error| error.to_string())?;
        doc = after;
        applied.created.ok_or("nothing made".to_owned())
    };
    let gone = "not what was asked for";
    let sequence = run(Command::AddTimeline)?.typed().ok_or(gone)?;
    let media = run(Command::AddMedia {
        media: Media {
            path: file.clone(),
            name: file.clone(),
            kind: MediaKind::Video,
            length: TickLen::new((sound.seconds * TICKS_PER_SECOND as f64) as i64),
            size: Size::new(1920, 1080),
            has_sound: true,
            ..Media::default()
        },
    })?
    .typed()
    .ok_or(gone)?;
    run(Command::AddClipAtFirstFree {
        media,
        start: Tick::ZERO,
    })?;
    let known = Known {
        sound: Arc::new(sound),
        said: Some(Arc::new(said)),
        fillers: Arc::from([]),
    };
    let facts: Facts = [((media, None), known)].into();
    let lines = lines(doc.tables(), sequence, &facts);
    for (least, most) in [(12.0, 30.0), (30.0, 60.0), (60.0, 90.0)] {
        println!("{least} to {most} s");
        let begun = std::time::Instant::now();
        let found = find(doc.tables(), &lines, &facts, Lengths { least, most }, None);
        println!("  {} in {:.1?}", found.len(), begun.elapsed());
        for moment in found.iter().take(12) {
            let words: Vec<&str> = lines
                .iter()
                .flat_map(|line| &line.words)
                .filter(|word| word.from >= moment.from && word.to <= moment.to)
                .map(|word| &*word.text)
                .collect();
            println!(
                "  {:.2}  {:.1}-{:.1}  {} ... {}",
                moment.weight,
                seconds(moment.from - Tick::ZERO),
                seconds(moment.to - Tick::ZERO),
                moment.title,
                words[words.len().saturating_sub(8)..].join(" ")
            );
        }
    }
    Ok(())
}
