// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What is heard in a file, and the pauses that would be cut from it:
//! `cargo run -p concat-footage --example hear -- <file> [shortest] [keep]`.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use concat_footage::pauses::Pauses;
use concat_footage::sound::Sound;
use concat_host::dirs::AppDirs;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(file) = args.first() else {
        eprintln!("which file?");
        return;
    };
    let number = |at: usize, or: f64| args.get(at).and_then(|a| a.parse().ok()).unwrap_or(or);
    let settings = Pauses {
        shortest: number(1, Pauses::default().shortest),
        keep: number(2, Pauses::default().keep),
    };
    let dirs = AppDirs::under(&std::env::temp_dir().join("concat-hear"));
    let begun = std::time::Instant::now();
    let sound = Sound::of(
        &dirs,
        Path::new(file),
        None,
        &AtomicBool::new(false),
        &mut |_| {},
    );
    let sound = match sound {
        Ok(sound) => sound,
        Err(error) => {
            eprintln!("{error:?}");
            return;
        }
    };
    println!(
        "{:.1} s heard in {:.2} s, speech at {:?} dB, {} stretches",
        sound.seconds,
        begun.elapsed().as_secs_f64(),
        sound.speech_level(),
        sound.speech.len()
    );
    let cuts = settings.find(&sound, 0.0, sound.seconds);
    let gone: f64 = cuts.iter().map(|(from, to)| to - from).sum();
    println!("{} pauses, {gone:.1} s", cuts.len());
    for (from, to) in cuts {
        println!("  {from:8.2} to {to:8.2}  {:5.2} s", to - from);
    }
}
