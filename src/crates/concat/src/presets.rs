// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Text presets: a title's look, named, that the library's Text page
//! offers as a card. Presets are data, never code: the built-in ones are
//! folders under concat's text-presets/, embedded in the binary in the
//! same form a user's take, and their names are their authors' own and
//! are not translated. A folder of TOML files beside the app's settings
//! adds more, and a preset shared between people travels as a folder with
//! its font inside.
//!
//! A preset file, `text-presets/<anything>.toml` or
//! `text-presets/<anything>/preset.toml` under the config directory:
//!
//! ```toml
//! id = "studio.big-red"        # unique for ever: project files store it
//! name = "Big Red"
//! font = "BigRed.ttf"          # optional: a file beside this one
//! offsetY = 0.3                # optional: a frame-height fraction from centre
//! language = "Latin"           # optional: the writing it is for; Latin when absent
//! order = 10                   # optional: where it sorts; absent sorts last, by name
//! sample = "Aa"                # optional: what its card draws; see TextPreset::sample
//!
//! [style]                      # any of a title's fields; the rest default
//! fontFamily = "Big Red"
//! fontSize = 0.1
//! fontWeight = 700
//! color = "#ff0000"
//! strokeColor = "#000000"
//! strokeWidth = 0.01
//! align = "center"
//!
//! [[style.runs]]               # optional: some words in a look of their own,
//! start = 0                    # counted in characters of `content`
//! end = 3
//! color = "#ffd400"            # and any of fontWeight, italic, underline,
//!                              # strikethrough, fontScale, strokeColor
//! ```
//!
//! The font is installed when the preset is first used, not when it is
//! read: copied once into the app's own `fonts/` folder if it is not there
//! already, and registered on the project so the title painter finds it.
//! A preset used on two machines therefore renders the same on both, and
//! a project carries the font's path the way it carries any font added by
//! hand.

use std::path::{Path, PathBuf};

use concat_doc::model::{Color, TextAlign, TextCase, TextRun, Title};
use concat_host::AppDirs;
use serde::Deserialize;

use crate::doc_view;

/// The id of the plain title, the Text page's first card. The window gives
/// it the interface's words and the kept look; see `add_title`.
pub const PLAIN_TITLE: &str = "default";

/// One look a title can be given.
pub struct TextPreset {
    /// Stable for ever; "default" is the plain title.
    pub id: String,
    pub name: String,
    /// The look, with `content` as the words the card places.
    pub style: Title,
    /// Where the title sits, as a frame-height fraction from the centre,
    /// when the preset has an opinion - a lower third does.
    pub offset_y: Option<f64>,
    /// A font file the preset brings with it, resolved to a path.
    pub font: Option<PathBuf>,
    /// The writing its face is made for, as the font libraries name it:
    /// "Latin", "Japanese", "Hebrew". What the library filters and sorts
    /// presets by; a preset file that says nothing is Latin.
    pub language: String,
    /// What its card draws in the look: the file's `sample`, else "Aa" for
    /// Latin and the first two characters of its words for any other
    /// writing, so a Japanese card shows Japanese.
    pub sample: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PresetFile {
    id: String,
    name: String,
    #[serde(default)]
    font: Option<String>,
    #[serde(default)]
    offset_y: Option<f64>,
    #[serde(default)]
    language: Option<String>,
    /// Where it sorts among its neighbours; absent sorts last, by name.
    #[serde(default)]
    order: Option<i64>,
    /// What the card draws; see [`TextPreset::sample`].
    #[serde(default)]
    sample: Option<String>,
    #[serde(default)]
    style: PresetStyle,
}

/// A title's fields, every one optional, laid over the default style.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PresetStyle {
    content: Option<String>,
    font_family: Option<String>,
    font_size: Option<f64>,
    font_weight: Option<f64>,
    italic: Option<bool>,
    underline: Option<bool>,
    strikethrough: Option<bool>,
    text_case: Option<PresetCase>,
    color: Option<String>,
    align: Option<String>,
    opacity: Option<f64>,
    stroke_width: Option<f64>,
    stroke_color: Option<String>,
    shadow: Option<bool>,
    background: Option<String>,
    background_radius: Option<f64>,
    background_padding_x: Option<f64>,
    background_padding_y: Option<f64>,
    line_height: Option<f64>,
    tracking: Option<f64>,
    max_width: Option<f64>,
    max_height: Option<f64>,
    /// Some of the words in a look of their own; see `Title::runs`.
    runs: Option<Vec<PresetRun>>,
}

/// How a preset cases its words, as a preset file names it.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
enum PresetCase {
    Upper,
    Lower,
    Sentence,
    Original,
}

impl From<PresetCase> for TextCase {
    fn from(case: PresetCase) -> TextCase {
        match case {
            PresetCase::Upper => TextCase::Upper,
            PresetCase::Lower => TextCase::Lower,
            PresetCase::Sentence => TextCase::Sentence,
            PresetCase::Original => TextCase::Original,
        }
    }
}

/// Some of a preset's words in a look of their own, as a preset file
/// writes it: where, counted in characters, and any of the run's fields.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PresetRun {
    start: u32,
    end: u32,
    color: Option<String>,
    font_scale: Option<f64>,
    font_weight: Option<f64>,
    italic: Option<bool>,
    underline: Option<bool>,
    strikethrough: Option<bool>,
    stroke_color: Option<String>,
}

impl PresetRun {
    fn run(self) -> TextRun {
        let colour = |text: Option<String>| text.as_deref().and_then(doc_view::parse_hex);
        TextRun {
            start: self.start,
            end: self.end,
            color: colour(self.color),
            font_scale: self.font_scale.map(|scale| scale.clamp(0.1, 10.0)),
            font_weight: self.font_weight.map(|weight| weight.clamp(100.0, 900.0)),
            italic: self.italic,
            underline: self.underline,
            strikethrough: self.strikethrough,
            stroke_color: colour(self.stroke_color),
            glow_color: None,
        }
    }
}

/// Runs as a title keeps them: in order, each inside the words and after
/// the one before it, none empty. A run that starts inside the one before
/// starts where that one ends.
pub fn tidy_runs(mut runs: Vec<TextRun>, words: &str) -> Vec<TextRun> {
    let length = u32::try_from(words.chars().count()).unwrap_or(u32::MAX);
    runs.sort_by_key(|run| (run.start, run.end));
    let mut tidy: Vec<TextRun> = Vec::with_capacity(runs.len());
    for mut run in runs {
        let floor = tidy.last().map_or(0, |before| before.end);
        run.start = run.start.max(floor).min(length);
        run.end = run.end.min(length);
        if run.end > run.start {
            tidy.push(run);
        }
    }
    tidy
}

impl PresetStyle {
    fn over(self, name: &str) -> Title {
        let base = Title::default();
        let colour = |text: Option<String>, fallback: Color| {
            text.as_deref()
                .and_then(doc_view::parse_hex)
                .unwrap_or(fallback)
        };
        let content = self.content.unwrap_or_else(|| name.to_owned());
        let runs = self
            .runs
            .unwrap_or_default()
            .into_iter()
            .map(PresetRun::run)
            .collect();
        Title {
            runs: tidy_runs(runs, &content),
            content,
            font_family: self
                .font_family
                .unwrap_or_else(|| "Hanken Grotesk".to_owned()),
            font_size: self.font_size.unwrap_or(base.font_size).clamp(0.005, 1.0),
            font_weight: self
                .font_weight
                .unwrap_or(base.font_weight)
                .clamp(100.0, 900.0),
            italic: self.italic.unwrap_or(false),
            // Off unless the file says, whatever look the person saved for
            // new titles: a preset lays over the built-in default.
            underline: self.underline.unwrap_or(false),
            strikethrough: self.strikethrough.unwrap_or(false),
            case: self.text_case.map_or(TextCase::Original, TextCase::from),
            color: colour(self.color, base.color),
            align: match self.align.as_deref() {
                Some("left") => TextAlign::Left,
                Some("right") => TextAlign::Right,
                _ => TextAlign::Center,
            },
            opacity: self.opacity.unwrap_or(1.0).clamp(0.0, 1.0),
            stroke_width: self.stroke_width.unwrap_or(0.0).max(0.0),
            stroke_color: colour(self.stroke_color, base.stroke_color),
            shadow: self.shadow.unwrap_or(true),
            glow_color: base.glow_color,
            glow_size: base.glow_size,
            outer_stroke_color: base.outer_stroke_color,
            outer_stroke_width: base.outer_stroke_width,
            depth_color: base.depth_color,
            depth_x: base.depth_x,
            depth_y: base.depth_y,
            plate: self.background.as_deref().and_then(doc_view::parse_hex),
            plate_radius: self.background_radius.unwrap_or(base.plate_radius).max(0.0),
            plate_padding_x: self
                .background_padding_x
                .unwrap_or(base.plate_padding_x)
                .max(0.0),
            plate_padding_y: self
                .background_padding_y
                .unwrap_or(base.plate_padding_y)
                .max(0.0),
            line_height: self.line_height.unwrap_or(base.line_height).max(0.5),
            tracking: self.tracking.unwrap_or(0.0),
            max_width: self.max_width.unwrap_or(0.0).max(0.0),
            max_height: self.max_height.unwrap_or(0.0).max(0.0),
            words: Vec::new(),
            word_looks: None,
        }
    }
}

/// Where the user's presets live.
pub fn dir(dirs: &AppDirs) -> PathBuf {
    dirs.config.join("text-presets")
}

/// The presets that ship with the app: the files under text-presets/,
/// embedded at build time (see build.rs), read exactly as a user's are.
/// In the order their files ask for, then by name.
pub fn builtin() -> Vec<TextPreset> {
    mod embedded {
        include!(concat!(env!("OUT_DIR"), "/text_presets.rs"));
    }
    let mut presets: Vec<(i64, TextPreset)> = embedded::BUILTIN
        .iter()
        .filter_map(|text| parse(text, None))
        .collect();
    presets.sort_by(|(a_order, a), (b_order, b)| {
        a_order.cmp(b_order).then_with(|| a.name.cmp(&b.name))
    });
    presets.into_iter().map(|(_, preset)| preset).collect()
}

/// The presets in the user's folder. A file that does not parse is
/// skipped: one broken preset should not empty the page.
pub fn user(dirs: &AppDirs) -> Vec<TextPreset> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir(dirs)) else {
        return found;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter_map(|path| {
            if path.is_dir() {
                let inner = path.join("preset.toml");
                inner.is_file().then_some(inner)
            } else {
                (path.extension().and_then(|e| e.to_str()) == Some("toml")).then_some(path)
            }
        })
        .collect();
    paths.sort();
    for path in paths {
        if let Some(preset) = read(&path) {
            found.push(preset);
        }
    }
    found
}

fn read(path: &Path) -> Option<TextPreset> {
    let text = std::fs::read_to_string(path).ok()?;
    parse(&text, path.parent()).map(|(_, preset)| preset)
}

/// One preset file's text, and where it sorts. `folder` is where a font
/// it names is looked for; a built-in preset has none and brings no font.
fn parse(text: &str, folder: Option<&Path>) -> Option<(i64, TextPreset)> {
    let file: PresetFile = toml::from_str(text).ok()?;
    let id = file.id.trim().to_owned();
    if id.is_empty() {
        return None;
    }
    let font = file
        .font
        .filter(|name| !name.trim().is_empty())
        .and_then(|name| folder.map(|folder| folder.join(name.trim())));
    let order = file.order.unwrap_or(i64::MAX);
    let language = file
        .language
        .map(|language| language.trim().to_owned())
        .filter(|language| !language.is_empty())
        .unwrap_or_else(|| "Latin".to_owned());
    let style = file.style.over(&file.name);
    let sample = file
        .sample
        .map(|sample| sample.trim().to_owned())
        .filter(|sample| !sample.is_empty())
        .unwrap_or_else(|| {
            if language.eq_ignore_ascii_case("latin") {
                "Aa".to_owned()
            } else {
                style
                    .content
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .take(2)
                    .collect()
            }
        });
    Some((
        order,
        TextPreset {
            name: if file.name.trim().is_empty() {
                id.clone()
            } else {
                file.name.trim().to_owned()
            },
            id,
            style,
            offset_y: file.offset_y,
            font,
            language,
            sample,
        },
    ))
}

/// Every preset the page offers: the built-in ones, then the user's. A
/// user preset with a built-in id replaces it, which is how a look can be
/// overridden without a second card for it.
pub fn all(dirs: &AppDirs) -> Vec<TextPreset> {
    let mut presets = builtin();
    for preset in user(dirs) {
        match presets.iter().position(|held| held.id == preset.id) {
            Some(index) => presets[index] = preset,
            None => presets.push(preset),
        }
    }
    presets
}

/// Where the app keeps fonts: the ones presets brought, and the ones the
/// user imported from the Text inspector. A font here outlives the project
/// it was imported into - it is offered to every title, and registered on
/// a project the moment a title in it is set in the face.
pub fn fonts_dir(dirs: &AppDirs) -> PathBuf {
    dirs.config.join("fonts")
}

/// Copies a font file into [`fonts_dir`], unless one of that name is there
/// already, and says where it landed. None when it cannot be copied.
pub fn install_font_file(dirs: &AppDirs, source: &Path) -> Option<PathBuf> {
    let name = source.file_name()?;
    let fonts = fonts_dir(dirs);
    let installed = fonts.join(name);
    if !installed.is_file() {
        std::fs::create_dir_all(&fonts).ok()?;
        std::fs::copy(source, &installed).ok()?;
    }
    Some(installed)
}

/// Every family in [`fonts_dir`], with the file that carries it: what the
/// font picker offers beyond the bundled face and the system's, in the
/// order the files are found. A file that is not a font is passed over.
pub fn installed_fonts(dirs: &AppDirs) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(fonts_dir(dirs)) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let file = path.to_string_lossy().into_owned();
        for family in concat_text::families_in(&path) {
            out.push((family, file.clone()));
        }
    }
    out
}

/// Puts the preset's font where the app keeps fonts, if it is not there
/// already, and says how to register it: the family the style names and
/// the installed file. None for a preset that brings no font, or whose
/// file cannot be read.
pub fn install_font(dirs: &AppDirs, preset: &TextPreset) -> Option<(String, String)> {
    let source = preset.font.as_ref().filter(|path| path.is_file())?;
    let installed = install_font_file(dirs, source)?;
    let family = preset.style.font_family.trim().trim_matches('"').to_owned();
    if family.is_empty() {
        return None;
    }
    Some((family, installed.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod decoration_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_ids_are_unique_and_the_plain_title_is_first() {
        let presets = builtin();
        assert_eq!(presets[0].id, "default");
        for (index, preset) in presets.iter().enumerate() {
            assert!(
                !presets[..index].iter().any(|held| held.id == preset.id),
                "{} twice",
                preset.id
            );
        }
    }

    /// A file under text-presets/ that does not parse would be skipped
    /// without a word, and its card would simply be missing.
    #[test]
    fn every_shipped_preset_file_parses() {
        mod embedded {
            include!(concat!(env!("OUT_DIR"), "/text_presets.rs"));
        }
        for text in embedded::BUILTIN {
            assert!(parse(text, None).is_some(), "does not parse:\n{text}");
        }
        assert_eq!(builtin().len(), embedded::BUILTIN.len());
    }

    /// Every built-in preset's words are drawn in the face it names, from
    /// the faces the app carries alone: a language preset whose letters
    /// came from a fallback, or were boxes on a machine without the
    /// script, would not be the look its card shows (#675).
    #[test]
    fn every_built_in_preset_is_drawn_in_its_own_face() {
        let fonts = concat_text::Fonts::bundled();
        // The check sees a gap where there is one: Abril Fatface is Latin.
        assert_eq!(fonts.missing("Abril Fatface", 400, "Ж"), vec!['Ж']);
        let mut wrong = Vec::new();
        for preset in builtin() {
            let style = &preset.style;
            let missing = fonts.missing(
                &style.font_family,
                style.font_weight.round() as u16,
                &style.content,
            );
            if !missing.is_empty() {
                wrong.push(format!(
                    "{} ({} {}): {missing:?}",
                    preset.id, style.font_family, style.font_weight
                ));
            }
        }
        assert!(
            wrong.is_empty(),
            "letters their face lacks:\n{}",
            wrong.join("\n")
        );
    }

    #[test]
    fn a_partial_style_lays_over_the_default() {
        let file: PresetFile = toml::from_str(
            r##"
            id = "t.red"
            name = "Red"
            offsetY = 0.3
            [style]
            color = "#ff0000"
            align = "left"
            "##,
        )
        .expect("parses");
        let style = file.style.over(&file.name);
        assert_eq!(style.color, Color::rgb(255, 0, 0));
        assert_eq!(style.align, TextAlign::Left);
        assert_eq!(style.content, "Red");
        assert_eq!(style.font_weight, Title::default().font_weight);
        assert_eq!(style.plate, None);
        assert_eq!(file.offset_y, Some(0.3));
        assert!(style.runs.is_empty());
    }

    /// A preset can give some of its words a look of their own, written
    /// as a table per run; one that runs past the words is held to them.
    #[test]
    fn a_preset_carries_its_styled_words() {
        let file: PresetFile = toml::from_str(
            r##"
            id = "t.breaking"
            name = "Breaking"
            [style]
            content = "BREAKING news"
            [[style.runs]]
            start = 0
            end = 8
            color = "#ff0000"
            fontWeight = 900
            [[style.runs]]
            start = 9
            end = 99
            italic = true
            "##,
        )
        .expect("parses");
        let style = file.style.over(&file.name);
        assert_eq!(style.runs.len(), 2);
        assert_eq!(style.runs[0].color, Some(Color::rgb(255, 0, 0)));
        assert_eq!(style.runs[0].font_weight, Some(900.0));
        assert_eq!((style.runs[1].start, style.runs[1].end), (9, 13));
    }

    /// Runs written out of order, on top of each other or empty come out
    /// in order, apart, and each with something in it.
    #[test]
    fn runs_are_tidied_into_order() {
        let run = |start, end| TextRun {
            start,
            end,
            ..TextRun::default()
        };
        let tidy = tidy_runs(
            vec![run(4, 8), run(0, 6), run(3, 3), run(9, 20)],
            "0123456789",
        );
        let spans: Vec<(u32, u32)> = tidy.iter().map(|run| (run.start, run.end)).collect();
        assert_eq!(spans, vec![(0, 6), (6, 8), (9, 10)]);
    }

    /// A plate's colour is read from the file, alpha and all.
    #[test]
    fn a_preset_background_is_the_plate() {
        let file: PresetFile = toml::from_str(
            r##"
            id = "t.plate"
            name = "Plate"
            [style]
            background = "#0d1117e6"
            textCase = "upper"
            "##,
        )
        .expect("parses");
        let style = file.style.over(&file.name);
        assert_eq!(
            style.plate,
            Some(Color {
                r: 0x0d,
                g: 0x11,
                b: 0x17,
                a: 0xe6
            })
        );
        assert_eq!(style.case, TextCase::Upper);
    }
}
