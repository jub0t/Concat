// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Caption styles, as packages: a folder holding `caption.toml`, which
//! says how a caption's words are laid on screen (the layout), how they
//! look (the look), how each word looks by where it stands against the
//! word being said, how the spoken word comes in, and which colours the
//! captions of a lane take in turn.
//!
//! The styles that ship with the app are packages like any other, under
//! `caption-styles/` beside this crate and built into it; the ones a user
//! installs are folders under [`AppDirs::caption_styles`]. Nothing in the
//! app names a style: the picker, the phone and the API list what is
//! here, built-in first.
//!
//! ```toml
//! format = 1
//!
//! [caption]
//! id = "someone.bold"
//! [caption.names]
//! en = "Bold"
//!
//! [layout]
//! chars_per_line = 24
//! lines = 1
//!
//! [look]
//! font_weight = 900
//! outline = "#000000"
//! outline_width = 0.006
//!
//! [words.spoken]
//! color = "#ffd60a"
//! scale = 1.15
//! glow = "#ffd60a"
//!
//! [motion]
//! kind = "pop"
//! seconds = 0.18
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use concat_doc::model::{
    Color, TextCase, Title, VarietyOrder, WordLook, WordLooks, WordMotion, WordMotionKind,
    WordVariety,
};
use serde::Deserialize;

use crate::captions::Layout;
use crate::dirs::AppDirs;

/// The package format this build reads. Bumped when `caption.toml`
/// changes in a way an older build could not read, so a package written
/// for a newer Concat says so rather than loading wrong.
pub const FORMAT: u32 = 1;

/// The author of the styles that ship with the app: `concat.classic`. A
/// package of the user's own may not be under it.
pub const BUILTIN_AUTHOR: &str = "concat";

/// The style a caption is placed in when none is asked for.
pub const CLASSIC: &str = "concat.classic";

/// The built-in styles' files, plain first.
const BUILTIN_SOURCES: &[&str] = &[
    include_str!("../caption-styles/concat.classic/caption.toml"),
    include_str!("../caption-styles/concat.highlight/caption.toml"),
    include_str!("../caption-styles/concat.karaoke/caption.toml"),
    include_str!("../caption-styles/concat.pop/caption.toml"),
    include_str!("../caption-styles/concat.flash/caption.toml"),
    include_str!("../caption-styles/concat.box/caption.toml"),
    include_str!("../caption-styles/concat.subtle/caption.toml"),
];

/// One caption style, ready to place captions in.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionPackage {
    /// What it is asked for by: `author.name`, lower case.
    pub id: String,
    /// The key its name is translated under, for a built-in.
    pub name_key: Option<String>,
    /// Its name by language code; English is always there.
    pub names: BTreeMap<String, String>,
    /// The line its card shows, saying what the style does, by language
    /// code; none for a style that wrote none.
    pub samples: BTreeMap<String, String>,
    /// How its words are laid on screen.
    pub layout: Layout,
    /// Its size as a multiple of the size picked for captions.
    pub size: f64,
    /// The look, as a caption's title with no words, at a size of one.
    pub look: Title,
    /// Whether it ships with the app.
    pub builtin: bool,
    /// The folder it was read from, for one installed.
    pub folder: Option<PathBuf>,
}

/// What `texts` holds for `language`: for its tag as given ("pt-BR"),
/// then for it with less after it ("fr-CA" as "fr"), Chinese as "zh-TW"
/// where it is written traditionally and "zh-Hans" elsewhere; else in
/// English.
fn in_language<'a>(texts: &'a BTreeMap<String, String>, language: &str) -> Option<&'a String> {
    let traditional = ["Hant", "TW", "HK", "MO"]
        .iter()
        .any(|part| language.split(['-', '_']).any(|piece| piece == *part));
    if (language == "zh" || language.starts_with("zh-"))
        && let Some(text) = texts.get(if traditional { "zh-TW" } else { "zh-Hans" })
    {
        return Some(text);
    }
    let mut tag = language.replace('_', "-");
    loop {
        if let Some(text) = texts.get(&tag) {
            return Some(text);
        }
        match tag.rfind('-') {
            Some(cut) => tag.truncate(cut),
            None => break,
        }
    }
    texts.get("en")
}

impl CaptionPackage {
    /// Its name in `language` (a code such as "fr"), or in English where
    /// it has none in that language.
    pub fn name(&self, language: &str) -> &str {
        in_language(&self.names, language).map_or(self.id.as_str(), String::as_str)
    }

    /// The line its card shows in `language`, or in English where it has
    /// none in that language; none where it wrote none at all.
    pub fn sample(&self, language: &str) -> Option<&str> {
        in_language(&self.samples, language).map(String::as_str)
    }

    /// The style as a caption's title with no words, at `font_size` (the
    /// size picked) times its own size.
    pub fn title(&self, font_size: f64) -> Title {
        Title {
            font_size: font_size * self.size,
            ..self.look.clone()
        }
    }

    /// The package `source` describes, as one of the built-ins when
    /// `builtin`. Every error says what is wrong and where.
    pub fn parse(source: &str, builtin: bool) -> Result<CaptionPackage, PackageError> {
        let file: File = toml::from_str(source).map_err(|error| PackageError {
            id: None,
            message: error.to_string(),
        })?;
        let id = file.caption.id.clone();
        let fail = |message: String| PackageError {
            id: Some(id.clone()),
            message,
        };
        if file.format > FORMAT {
            return Err(fail(format!(
                "written for a newer Concat (format {}); this one reads format {FORMAT}",
                file.format
            )));
        }
        if file.format == 0 {
            return Err(fail("`format` starts at 1".to_owned()));
        }
        let well_named = id.split_once('.').is_some_and(|(author, name)| {
            let part = |part: &str| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
            };
            part(author) && part(name)
        });
        if !well_named {
            return Err(fail(format!(
                "`{id}` is not an id: `author.name`, lower-case letters, digits and dashes"
            )));
        }
        let author_is_ours = id.starts_with(&format!("{BUILTIN_AUTHOR}."));
        if author_is_ours && !builtin {
            return Err(fail(format!(
                "`{id}` is under `{BUILTIN_AUTHOR}.`, the author of the styles that ship with \
                 the app; a style of your own is `author.name`"
            )));
        }
        if file.caption.name_key.is_some() && !builtin {
            return Err(fail(
                "`name_key` is for the styles that ship with the app; a style of your own names \
                 itself in `[caption.names]`"
                    .to_owned(),
            ));
        }
        if file
            .caption
            .names
            .get("en")
            .is_none_or(|name| name.trim().is_empty())
        {
            return Err(fail(
                "`[caption.names]` needs `en`, its name in English".to_owned(),
            ));
        }
        let layout = file.layout.unwrap_or_default().layout().map_err(&fail)?;
        let (look, size) = file.look.title().map_err(&fail)?;
        let word_looks = WordLooks {
            upcoming: file.words.upcoming.look("words.upcoming").map_err(&fail)?,
            spoken: file.words.spoken.look("words.spoken").map_err(&fail)?,
            said: file.words.said.look("words.said").map_err(&fail)?,
            keyword: file.words.keyword.look("words.keyword").map_err(&fail)?,
            other_line: file
                .words
                .other_line
                .look("words.other_line")
                .map_err(&fail)?,
            motion: file
                .motion
                .map(MotionTable::motion)
                .transpose()
                .map_err(&fail)?,
            variety: file
                .variety
                .map(VarietyTable::variety)
                .transpose()
                .map_err(&fail)?,
        };
        Ok(CaptionPackage {
            id: id.clone(),
            name_key: file.caption.name_key,
            names: file.caption.names,
            samples: file.caption.samples,
            layout,
            size,
            look: Title {
                word_looks: (!word_looks.is_plain()).then(|| Box::new(word_looks)),
                ..look
            },
            builtin,
            folder: None,
        })
    }

    /// The package in `folder`, which holds its `caption.toml`.
    pub fn from_folder(folder: &Path) -> Result<CaptionPackage, PackageError> {
        let path = folder.join("caption.toml");
        let source = std::fs::read_to_string(&path).map_err(|error| PackageError {
            id: None,
            message: format!("{}: {error}", path.display()),
        })?;
        let mut package = CaptionPackage::parse(&source, false).map_err(|error| PackageError {
            message: format!("{}: {}", path.display(), error.message),
            ..error
        })?;
        package.folder = Some(folder.to_path_buf());
        Ok(package)
    }
}

/// Why a package was not loaded.
#[derive(Clone, Debug, PartialEq)]
pub struct PackageError {
    /// The package's id, where it got that far.
    pub id: Option<String>,
    /// What is wrong.
    pub message: String,
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.id {
            Some(id) => write!(f, "caption style {id}: {}", self.message),
            None => write!(f, "caption style: {}", self.message),
        }
    }
}

impl std::error::Error for PackageError {}

/// The styles that ship with the app, plain first.
pub fn builtins() -> &'static [CaptionPackage] {
    static BUILTINS: OnceLock<Vec<CaptionPackage>> = OnceLock::new();
    BUILTINS.get_or_init(|| {
        BUILTIN_SOURCES
            .iter()
            .map(|source| {
                CaptionPackage::parse(source, true).expect("a built-in caption style loads")
            })
            .collect()
    })
}

/// Every style installed under `dir`, a folder each, by id, and why each
/// folder that is not one was not loaded. An id met twice is the first.
pub fn load_dir(dir: &Path) -> (Vec<CaptionPackage>, Vec<PackageError>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut folders: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("caption.toml").is_file())
        .collect();
    folders.sort();
    let (mut packages, mut errors) = (Vec::<CaptionPackage>::new(), Vec::new());
    for folder in folders {
        match CaptionPackage::from_folder(&folder) {
            Ok(package) if packages.iter().any(|held| held.id == package.id) => {
                errors.push(PackageError {
                    message: format!("{}: another folder has this id", folder.display()),
                    id: Some(package.id),
                });
            }
            Ok(package) => packages.push(package),
            Err(error) => errors.push(error),
        }
    }
    packages.sort_by(|a, b| a.id.cmp(&b.id));
    (packages, errors)
}

/// Every style there is: the built-ins, then those installed under
/// `dirs`, read again only when their folder has changed. A package that
/// does not load is left out and logged.
pub fn all(dirs: &AppDirs) -> Vec<CaptionPackage> {
    /// The folder read, when it last changed, and what was in it.
    type Held = (PathBuf, Option<SystemTime>, Vec<CaptionPackage>);
    static HELD: Mutex<Option<Held>> = Mutex::new(None);
    let dir = dirs.caption_styles();
    let stamp = std::fs::metadata(&dir)
        .and_then(|meta| meta.modified())
        .ok();
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((was, when, packages)) = held.as_ref()
        && *was == dir
        && *when == stamp
    {
        return packages.clone();
    }
    let (installed, errors) = load_dir(&dir);
    for error in errors {
        log::warn!("{error}");
    }
    let mut packages = builtins().to_vec();
    packages.extend(installed);
    *held = Some((dir, stamp, packages.clone()));
    packages
}

/// The style `id` names among [`all`], if one does.
pub fn find(dirs: &AppDirs, id: &str) -> Option<CaptionPackage> {
    if let Some(builtin) = builtins().iter().find(|package| package.id == id) {
        return Some(builtin.clone());
    }
    all(dirs).into_iter().find(|package| package.id == id)
}

/// The plain style, which every caption without one is placed in.
pub fn classic() -> &'static CaptionPackage {
    builtins()
        .iter()
        .find(|package| package.id == CLASSIC)
        .expect("the classic caption style ships")
}

// ----- the file -----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    format: u32,
    caption: Meta,
    #[serde(default)]
    layout: Option<LayoutTable>,
    #[serde(default)]
    look: LookTable,
    #[serde(default)]
    words: WordsTable,
    #[serde(default)]
    motion: Option<MotionTable>,
    #[serde(default)]
    variety: Option<VarietyTable>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Meta {
    id: String,
    #[serde(default)]
    name_key: Option<String>,
    #[serde(default)]
    names: BTreeMap<String, String>,
    #[serde(default)]
    samples: BTreeMap<String, String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LayoutTable {
    chars_per_line: Option<u32>,
    lines: Option<u32>,
    words_per_line: Option<u32>,
    max_seconds: Option<f64>,
}

impl LayoutTable {
    fn layout(self) -> Result<Layout, String> {
        let base = Layout::SHORT;
        let layout = Layout {
            chars_per_line: self.chars_per_line.unwrap_or(base.chars_per_line),
            lines: self.lines.unwrap_or(base.lines),
            words_per_line: self.words_per_line,
            max_seconds: self.max_seconds.unwrap_or(base.max_seconds),
        };
        within(
            "layout.chars_per_line",
            layout.chars_per_line.into(),
            1.0,
            200.0,
        )?;
        within("layout.lines", layout.lines.into(), 1.0, 6.0)?;
        if let Some(words) = layout.words_per_line {
            within("layout.words_per_line", words.into(), 1.0, 50.0)?;
        }
        within("layout.max_seconds", layout.max_seconds, 0.5, 30.0)?;
        Ok(layout)
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LookTable {
    font_family: Option<String>,
    font_weight: Option<f64>,
    size: Option<f64>,
    color: Option<String>,
    case: Option<String>,
    outline: Option<String>,
    outline_width: Option<f64>,
    #[serde(default)]
    shadow: bool,
    plate: Option<String>,
    plate_radius: Option<f64>,
    line_height: Option<f64>,
    /// A halo round the whole caption, and how far it spreads as a share
    /// of the frame's height.
    glow: Option<String>,
    glow_size: Option<f64>,
}

impl LookTable {
    /// The look as a title at a size of one, and the size.
    fn title(self) -> Result<(Title, f64), String> {
        let base = Title::default();
        let size = self.size.unwrap_or(1.0);
        within("look.size", size, 0.1, 10.0)?;
        let font_weight = self.font_weight.unwrap_or(700.0);
        within("look.font_weight", font_weight, 100.0, 900.0)?;
        let outline_width = self.outline_width.unwrap_or(0.0);
        within("look.outline_width", outline_width, 0.0, 0.1)?;
        let line_height = self.line_height.unwrap_or(base.line_height);
        within("look.line_height", line_height, 0.5, 4.0)?;
        let plate_radius = self.plate_radius.unwrap_or(base.plate_radius);
        within("look.plate_radius", plate_radius, 0.0, 1.0)?;
        let glow_size = self.glow_size.unwrap_or(0.0);
        within("look.glow_size", glow_size, 0.0, 0.15)?;
        let case = match self.case.as_deref() {
            None | Some("original") => TextCase::Original,
            Some("upper") => TextCase::Upper,
            Some("lower") => TextCase::Lower,
            Some("sentence") => TextCase::Sentence,
            Some(other) => {
                return Err(format!(
                    "look.case: `{other}` is not upper, lower, sentence or original"
                ));
            }
        };
        let title = Title {
            content: String::new(),
            font_family: self
                .font_family
                .filter(|family| !family.trim().is_empty())
                .unwrap_or(base.font_family),
            font_size: 1.0,
            font_weight,
            color: color("look.color", self.color.as_deref())?.unwrap_or(Color::WHITE),
            case,
            line_height,
            stroke_color: color("look.outline", self.outline.as_deref())?.unwrap_or(Color::BLACK),
            stroke_width: if self.outline.is_some() {
                outline_width
            } else {
                0.0
            },
            shadow: self.shadow,
            glow_color: color("look.glow", self.glow.as_deref())?.unwrap_or(base.glow_color),
            glow_size,
            plate: color("look.plate", self.plate.as_deref())?,
            plate_radius,
            ..base
        };
        Ok((title, size))
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WordsTable {
    #[serde(default)]
    upcoming: WordTable,
    #[serde(default)]
    spoken: WordTable,
    #[serde(default)]
    said: WordTable,
    #[serde(default)]
    keyword: WordTable,
    #[serde(default)]
    other_line: WordTable,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct WordTable {
    color: Option<String>,
    plate: Option<String>,
    scale: Option<f64>,
    opacity: Option<f64>,
    outline: Option<String>,
    font_weight: Option<f64>,
    glow: Option<String>,
}

impl WordTable {
    fn look(self, table: &str) -> Result<WordLook, String> {
        if let Some(scale) = self.scale {
            within(&format!("{table}.scale"), scale, 0.1, 10.0)?;
        }
        if let Some(opacity) = self.opacity {
            within(&format!("{table}.opacity"), opacity, 0.0, 1.0)?;
        }
        if let Some(weight) = self.font_weight {
            within(&format!("{table}.font_weight"), weight, 100.0, 900.0)?;
        }
        Ok(WordLook {
            color: color(&format!("{table}.color"), self.color.as_deref())?,
            plate: color(&format!("{table}.plate"), self.plate.as_deref())?,
            scale: self.scale,
            opacity: self.opacity,
            stroke_color: color(&format!("{table}.outline"), self.outline.as_deref())?,
            font_weight: self.font_weight,
            glow_color: color(&format!("{table}.glow"), self.glow.as_deref())?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MotionTable {
    kind: String,
    seconds: Option<f64>,
}

impl MotionTable {
    fn motion(self) -> Result<WordMotion, String> {
        let kind = match self.kind.as_str() {
            "pop" => WordMotionKind::Pop,
            "bounce" => WordMotionKind::Bounce,
            "rise" => WordMotionKind::Rise,
            "fade" => WordMotionKind::Fade,
            other => {
                return Err(format!(
                    "motion.kind: `{other}` is not pop, bounce, rise or fade"
                ));
            }
        };
        let seconds = self.seconds.unwrap_or(0.2);
        within("motion.seconds", seconds, 0.0, 5.0)?;
        Ok(WordMotion { kind, seconds })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VarietyTable {
    spoken_colors: Vec<String>,
    order: Option<String>,
}

impl VarietyTable {
    fn variety(self) -> Result<WordVariety, String> {
        if self.spoken_colors.is_empty() || self.spoken_colors.len() > 16 {
            return Err("variety.spoken_colors: one to sixteen colours".to_owned());
        }
        let colors = self
            .spoken_colors
            .iter()
            .map(|text| {
                color("variety.spoken_colors", Some(text))
                    .map(|color| color.unwrap_or(Color::WHITE))
            })
            .collect::<Result<Vec<Color>, String>>()?;
        let order = match self.order.as_deref() {
            None | Some("sequence") => VarietyOrder::Sequence,
            Some("shuffle") => VarietyOrder::Shuffle,
            Some(other) => {
                return Err(format!(
                    "variety.order: `{other}` is not sequence or shuffle"
                ));
            }
        };
        Ok(WordVariety { colors, order })
    }
}

/// `text` as a colour, `#rrggbb` or `#rrggbbaa`; none for none.
fn color(field: &str, text: Option<&str>) -> Result<Option<Color>, String> {
    let Some(text) = text else {
        return Ok(None);
    };
    let [r, g, b, a] = concat_export::rgba::parse_hex(text.trim())
        .ok_or_else(|| format!("{field}: `{text}` is not a #rrggbb or #rrggbbaa colour"))?;
    Ok(Some(Color { r, g, b, a }))
}

/// Whether `value` is from `low` to `high`, said as an error for `field`.
fn within(field: &str, value: f64, low: f64, high: f64) -> Result<(), String> {
    if value.is_finite() && (low..=high).contains(&value) {
        Ok(())
    } else {
        Err(format!("{field}: {value} is not from {low} to {high}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_doc::model::WordTime;

    #[test]
    fn every_built_in_loads_and_classic_is_first_and_plain() {
        let builtins = builtins();
        assert_eq!(builtins.len(), 7);
        assert_eq!(builtins[0].id, CLASSIC);
        assert!(builtins[0].look.word_looks.is_none(), "classic is plain");
        for package in builtins {
            assert!(package.builtin);
            let key = package.name_key.as_deref().unwrap_or_default();
            assert!(key.starts_with("captionStyle."), "{}", package.id);
            assert!(!package.name("en").is_empty());
            assert_eq!(package.name("xx"), package.name("en"));
        }
        let find = |id: &str| builtins.iter().find(|p| p.id == id).unwrap();
        let karaoke = find("concat.karaoke").look.word_looks.clone().unwrap();
        assert!(
            karaoke.upcoming.opacity.is_some_and(|o| o < 1.0),
            "upcoming dims"
        );
        assert!(karaoke.said.is_empty(), "said stays as the caption");
        let pop = find("concat.pop").look.word_looks.clone().unwrap();
        assert_eq!(pop.motion.map(|m| m.kind), Some(WordMotionKind::Pop));
        assert!(builtins.iter().any(|p| {
            p.layout.lines == 2
                && p.look
                    .word_looks
                    .as_ref()
                    .is_some_and(|l| !l.other_line.is_empty())
        }));
        assert!(builtins.iter().any(|p| {
            p.look
                .word_looks
                .as_ref()
                .is_some_and(|l| l.variety.is_some())
        }));
    }

    const OWN: &str = r##"
format = 1

[caption]
id = "someone.bold"
[caption.names]
en = "Bold"
fr = "Gras"

[layout]
chars_per_line = 24
lines = 2
words_per_line = 3

[look]
font_weight = 900
size = 1.2
case = "upper"
outline = "#000000"
outline_width = 0.006
glow = "#00ff00"
glow_size = 0.01

[words.spoken]
color = "#ffd60a"
scale = 1.15
glow = "#ff0000"

[words.other_line]
opacity = 0.5

[motion]
kind = "bounce"

[variety]
spoken_colors = ["#ff0000", "#00ff00"]
order = "shuffle"
"##;

    #[test]
    fn a_package_of_one_s_own_is_read_whole() {
        let package = CaptionPackage::parse(OWN, false).expect("loads");
        assert_eq!(package.id, "someone.bold");
        assert_eq!(package.name("fr"), "Gras");
        assert_eq!(package.name("de"), "Bold");
        assert_eq!(
            package.layout,
            Layout {
                chars_per_line: 24,
                lines: 2,
                words_per_line: Some(3),
                max_seconds: Layout::SHORT.max_seconds,
            }
        );
        let title = package.title(0.05);
        assert!((title.font_size - 0.06).abs() < 1e-12);
        assert_eq!(title.case, TextCase::Upper);
        assert!(title.stroke_width > 0.0 && title.font_weight == 900.0);
        assert_eq!(
            (title.glow_color, title.glow_size),
            (Color::rgb(0, 255, 0), 0.01)
        );
        let looks = title.word_looks.expect("word looks");
        let spoken = looks.resolve(WordTime::Spoken, false, true);
        assert_eq!(spoken.color, Some(Color::rgb(0xff, 0xd6, 0x0a)));
        assert_eq!(spoken.opacity, Some(0.5), "the other line dims it");
        assert_eq!(spoken.glow_color, Some(Color::rgb(255, 0, 0)));
        assert_eq!(
            looks.motion.map(|m| (m.kind, m.seconds)),
            Some((WordMotionKind::Bounce, 0.2))
        );
        assert_eq!(looks.variety.map(|v| v.order), Some(VarietyOrder::Shuffle));
    }

    #[test]
    fn a_bad_package_is_refused_and_says_why() {
        let cases = [
            ("format = 1", "format = 7", "newer Concat"),
            ("id = \"someone.bold\"", "id = \"concat.mine\"", "ship with"),
            ("id = \"someone.bold\"", "id = \"Bold\"", "not an id"),
            (
                "id = \"someone.bold\"",
                "id = \"someone.bold\"\nname_key = \"x\"",
                "name_key",
            ),
            ("en = \"Bold\"\n", "", "`en`"),
            (
                "font_weight = 900",
                "font_weight = 1900",
                "look.font_weight",
            ),
            ("kind = \"bounce\"", "kind = \"twirl\"", "motion.kind"),
            ("order = \"shuffle\"", "order = \"random\"", "variety.order"),
            ("scale = 1.15", "scale = 15", "words.spoken.scale"),
            ("glow_size = 0.01", "glow_size = 0.5", "look.glow_size"),
            ("lines = 2", "lines = 2\nrows = 3", "unknown field"),
            ("color = \"#ffd60a\"", "color = \"gold\"", "colour"),
        ];
        for (find, with, said) in cases {
            let source = OWN.replacen(find, with, 1);
            assert_ne!(source, OWN, "{find}");
            let error = CaptionPackage::parse(&source, false).expect_err(with);
            assert!(error.to_string().contains(said), "{with}: {error}");
        }
    }

    #[test]
    fn installed_styles_come_after_the_built_ins_and_a_bad_one_is_left_out() {
        let root = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(root.path());
        let dir = dirs.caption_styles();
        std::fs::create_dir_all(dir.join("bold")).unwrap();
        std::fs::write(dir.join("bold").join("caption.toml"), OWN).unwrap();
        std::fs::create_dir_all(dir.join("broken")).unwrap();
        std::fs::write(dir.join("broken").join("caption.toml"), "format = 1").unwrap();
        let (installed, errors) = load_dir(&dir);
        assert_eq!(installed.len(), 1);
        assert_eq!(
            installed[0].folder.as_deref(),
            Some(dir.join("bold").as_path())
        );
        assert_eq!(errors.len(), 1, "{errors:?}");
        let every = all(&dirs);
        assert_eq!(every.len(), 8);
        assert_eq!(every[0].id, CLASSIC);
        assert_eq!(every[7].id, "someone.bold");
        assert!(find(&dirs, "someone.bold").is_some());
        assert!(find(&dirs, "concat.pop").is_some());
        assert!(find(&dirs, "nobody.none").is_none());
    }
}
