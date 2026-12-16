// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! What is said in a file and the fillers in it, with a model the app
//! downloaded: `cargo run -p concat-footage --example said -- <file> <model>`.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use concat_footage::fillers::find;
use concat_footage::sound::Sound;
use concat_footage::words::{Listener, Said};
use concat_host::dirs::AppDirs;
use concat_speech::transcribe::{TranscribeRequest, Transcriber};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, model, ..] = args.as_slice() else {
        return Err("which file, and which model?".into());
    };
    let dirs = AppDirs::locate()?;
    let scratch = AppDirs::under(&std::env::temp_dir().join("concat-hear"));
    let never = AtomicBool::new(false);
    let told = |error| format!("{error:?}");
    let path = Path::new(file);
    let sound = Sound::of(&scratch, path, None, &never, &mut |_| {}).map_err(told)?;
    let transcriber = Transcriber::default();
    let (heard_by, exact) = concat_speech::transcribe::hearing(&dirs, model, Some("en"));
    println!("heard by {heard_by}");
    let mut listen = |from: f64, window: f64| {
        let request = TranscribeRequest {
            path: file.clone(),
            audio_stream: None,
            source_start: from,
            window,
            model_id: model.clone(),
            language: Some("en".into()),
            speech: None,
        };
        transcriber.transcribe(&dirs, &request, |_| {})
    };
    let mut listener = Listener {
        model: &heard_by,
        language: Some("en"),
        exact,
        listen: &mut listen,
    };
    let whole = [(0.0, sound.seconds)];
    let said =
        Said::of(&scratch, path, None, &sound, &whole, &mut listener, &never).map_err(told)?;
    for word in &said.words {
        print!("{}[{:.2}-{:.2}] ", word.text, word.start, word.end);
    }
    println!();
    println!("speech: {:.2?}", sound.speech);
    for filler in find(&said, &sound, Some("en")) {
        println!(
            "{:?} {:?} {:.2?}",
            filler.kind,
            said.words[filler.words.clone()]
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>(),
            filler.cut
        );
    }
    Ok(())
}
