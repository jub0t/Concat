// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Paints a folder of text presets as the cards the Text page shows, to be
//! looked at before they are published:
//!
//! `cargo run -p concat-host --example text_cards -- <presets> <fonts> <out>`
//!
//! `<presets>` holds a folder each with a `preset.toml`, `<fonts>` the font
//! files they name. Each card is `<out>/<order>-<id>.png`. Says what is
//! wrong with a preset that does not read, or whose words its own face
//! cannot draw, and fails when there is one.

use std::path::PathBuf;

use concat_host::{AppDirs, text_presets, titles::Titles};

fn main() {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [presets, fonts, out] = args.as_slice() else {
        eprintln!("text_cards <presets> <fonts> <out>");
        std::process::exit(2);
    };
    let (found, mut wrong) = text_presets::folder(presets, fonts);
    std::fs::create_dir_all(out).expect("the folder for the cards");
    let kept = out.join("kept");
    let titles = Titles::new(&AppDirs::under(&kept));
    let mut faces = concat_text::Fonts::bundled();
    for (index, preset) in found.iter().enumerate() {
        if let Some(font) = &preset.font
            && !faces.add_file(font)
        {
            wrong.push((preset.id.clone(), format!("no font at {}", font.display())));
            continue;
        }
        let look = &preset.style;
        let missing = faces.missing(
            &look.font_family,
            look.font_weight.round() as u16,
            &look.display().0,
        );
        if !missing.is_empty() {
            wrong.push((
                preset.id.clone(),
                format!("{} lacks {missing:?}", look.font_family),
            ));
        }
        match titles.text_card(look, preset.font.as_deref()) {
            Ok(card) => {
                let to = out.join(format!("{index:03}-{}.png", preset.id));
                std::fs::copy(card, to).expect("the card is copied");
            }
            Err(why) => wrong.push((preset.id.clone(), why)),
        }
    }
    let _ = std::fs::remove_dir_all(kept);
    println!("{} presets painted", found.len());
    for (id, why) in &wrong {
        println!("{id}: {why}");
    }
    if !wrong.is_empty() {
        std::process::exit(1);
    }
}
