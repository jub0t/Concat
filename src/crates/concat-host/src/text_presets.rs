// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Text presets: a title's look, named, that the library's Text page
//! offers as a card. Presets are data, never code, and their names are
//! their authors' own and are not translated. The app holds one, the plain
//! title; the library's packs bring the rest with the fonts they are set
//! in, downloaded once and kept (see `crate::packs`); a folder of TOML
//! files beside the app's settings adds a person's own, among them the
//! styles saved from the inspector (see `save_style`), and a preset shared
//! between people travels as a folder with its font inside.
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
//! category = "Neon"            # optional: the shelf it stands on
//! tags = ["glow", "night"]     # optional: more words a search finds it by
//! order = 10                   # optional: where it sorts; absent sorts last, by name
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
//!
//! [style.finish]               # optional: what the letters wear beyond the
//! hollow = true                # fields above, as `FinishForm` writes it
//! shadows = [{ color = "#ff00ff", blur = 0.4 }]
//!
//! [motion]                     # optional: how the title comes and goes
//! enter = "pop"                # a move of `concat_core::motion::Move`
//! enterSeconds = 0.4
//! exit = "fade"
//! exitSeconds = 0.3
//! ```
//!
//! The font is installed when the preset is first used, not when it is
//! read: copied once into the app's own `fonts/` folder if it is not there
//! already, and registered on the project so the title painter finds it.
//! A preset used on two machines therefore renders the same on both, and
//! a project carries the font's path the way it carries any font added by
//! hand.

use std::path::{Path, PathBuf};

use concat_doc::model::{Color, Motion, Move, TextAlign, TextCase, TextRun, Title};
use concat_doc::{TickDur, TickLen};
use serde::{Deserialize, Serialize};

use crate::AppDirs;

/// The id of the plain title, the Text page's first card. The window gives
/// it the interface's words and the kept look; see `add_title`.
pub const PLAIN_TITLE: &str = "default";

/// One look a title can be given.
pub struct TextPreset {
    /// Stable for ever; "default" is the plain title.
    pub id: String,
    /// Goes up when its file changes: what tells the library's copy of the
    /// plain title from the app's, and a recall names.
    pub version: u32,
    /// What its card is called.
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
    /// The shelf it stands on, as it is read there: "Neon", "Lower thirds".
    /// "Basic" for a file that names none.
    pub category: String,
    /// Where it stands among the others, lowest first.
    pub order: i64,
    /// More words a search finds it by.
    pub tags: Vec<String>,
    /// How a title in it comes and goes, when the preset says.
    pub motion: Option<Motion>,
}

/// `#rgb`, `#rrggbb` or `#rrggbbaa` as a colour; none for anything else.
fn parse_hex(text: &str) -> Option<Color> {
    let [r, g, b, a] = concat_export::rgba::parse_hex(text)?;
    Some(Color { r, g, b, a })
}

/// A preset file's `[motion]`.
#[derive(Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct PresetMotion {
    enter: Option<String>,
    enter_seconds: Option<f64>,
    exit: Option<String>,
    exit_seconds: Option<f64>,
}

impl PresetMotion {
    /// The motion, of the moves this build knows; none when it has none.
    fn motion(self) -> Option<Motion> {
        let step = |name: Option<String>, seconds: Option<f64>| {
            let name = concat_core::motion::Move::parse(&name?)?.name().to_owned();
            let seconds = seconds.filter(|s| s.is_finite()).unwrap_or(0.4);
            Some(Move {
                name,
                len: TickLen::new(TickDur::from_display_seconds(seconds.clamp(0.05, 5.0))?.get())?,
            })
        };
        let motion = Motion {
            enter: step(self.enter, self.enter_seconds),
            exit: step(self.exit, self.exit_seconds),
            repeat: None,
        };
        (motion != Motion::default()).then_some(motion)
    }
}

/// A file that gives no version is the first.
fn first_version() -> u32 {
    1
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct PresetFile {
    id: String,
    #[serde(default = "first_version")]
    version: u32,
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
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    style: PresetStyle,
    #[serde(default)]
    motion: PresetMotion,
}

/// A title's fields, every one optional, laid over the default style.
#[derive(Deserialize, Serialize, Default)]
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
    /// What the letters wear beyond the fields above; see `FinishForm`.
    finish: Option<crate::finish::FinishForm>,
    /// Some of the words in a look of their own; see `Title::runs`.
    runs: Option<Vec<PresetRun>>,
}

/// How a preset cases its words, as a preset file names it.
#[derive(Deserialize, Serialize, Clone, Copy)]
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
#[derive(Deserialize, Serialize, Default)]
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
        let colour = |text: Option<String>| text.as_deref().and_then(parse_hex);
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
    /// A title's look, as a preset file says it. The box is left out: it
    /// is the one title's, for its own words.
    fn of(title: &Title) -> PresetStyle {
        let hex =
            |colour: Color| concat_export::rgba::to_hex([colour.r, colour.g, colour.b, colour.a]);
        PresetStyle {
            content: Some(title.content.clone()),
            font_family: Some(title.font_family.clone()),
            font_size: Some(title.font_size),
            font_weight: Some(title.font_weight),
            italic: Some(title.italic),
            underline: Some(title.underline),
            strikethrough: Some(title.strikethrough),
            text_case: Some(match title.case {
                TextCase::Upper => PresetCase::Upper,
                TextCase::Lower => PresetCase::Lower,
                TextCase::Sentence => PresetCase::Sentence,
                TextCase::Original | TextCase::Unknown(_) => PresetCase::Original,
            }),
            color: Some(hex(title.color)),
            align: Some(
                match title.align {
                    TextAlign::Left => "left",
                    TextAlign::Right => "right",
                    TextAlign::Center | TextAlign::Unknown(_) => "center",
                }
                .to_owned(),
            ),
            opacity: Some(title.opacity),
            stroke_width: Some(title.stroke_width),
            stroke_color: Some(hex(title.stroke_color)),
            shadow: Some(title.shadow),
            background: title.plate.map(hex),
            background_radius: Some(title.plate_radius),
            background_padding_x: Some(title.plate_padding_x),
            background_padding_y: Some(title.plate_padding_y),
            line_height: Some(title.line_height),
            tracking: Some(title.tracking),
            max_width: None,
            max_height: None,
            finish: title.finish.as_deref().map(crate::finish::FinishForm::of),
            runs: Some(
                title
                    .runs
                    .iter()
                    .map(|run| PresetRun {
                        start: run.start,
                        end: run.end,
                        color: run.color.map(hex),
                        font_scale: run.font_scale,
                        font_weight: run.font_weight,
                        italic: run.italic,
                        underline: run.underline,
                        strikethrough: run.strikethrough,
                        stroke_color: run.stroke_color.map(hex),
                    })
                    .collect(),
            ),
        }
    }

    fn over(self, name: &str) -> Title {
        let base = Title::default();
        let colour = |text: Option<String>, fallback: Color| {
            text.as_deref().and_then(parse_hex).unwrap_or(fallback)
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
            plate: self.background.as_deref().and_then(parse_hex),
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
            perspective: Default::default(),
            finish: self
                .finish
                .and_then(|finish| finish.doc().ok())
                .map(Box::new),
            words: Vec::new(),
            word_looks: None,
        }
    }
}

/// Where the user's presets live.
pub fn dir(dirs: &AppDirs) -> PathBuf {
    dirs.config.join("text-presets")
}

/// The shelf the styles a person saved stand on.
pub const OWN_SHELF: &str = "My styles";

/// How the folder of a style saved in the app starts; a number follows.
const OWN_PREFIX: &str = "mine-";

/// Keeps a title's look as a preset of the person's own, first on the
/// page: its words, down to the first few, are the card's. `name` is what
/// the style of a number is called.
pub fn save_style(
    dirs: &AppDirs,
    title: &Title,
    name: impl Fn(u32) -> String,
) -> Result<(), String> {
    let folder = dir(dirs);
    let number = (1..)
        .find(|number| !folder.join(format!("{OWN_PREFIX}{number}")).exists())
        .unwrap_or(u32::MAX);
    let id = format!("{OWN_PREFIX}{number}");
    let mut title = title.clone();
    let mut words = String::new();
    for word in title.content.split_inclusive(char::is_whitespace) {
        if !words.is_empty() && words.chars().count() + word.trim_end().chars().count() > 24 {
            break;
        }
        words.push_str(word);
    }
    title.content = words.trim_end().chars().take(40).collect();
    title.runs = tidy_runs(std::mem::take(&mut title.runs), &title.content);
    let mut style = PresetStyle::of(&title);
    let name = name(number);
    if title.content.is_empty() {
        style.content = Some(name.clone());
    }
    let file = PresetFile {
        id: id.clone(),
        version: 1,
        name,
        font: None,
        offset_y: None,
        language: None,
        order: Some(-1),
        category: Some(OWN_SHELF.to_owned()),
        tags: Vec::new(),
        style,
        motion: PresetMotion::default(),
    };
    let text = toml::to_string(&file).map_err(|error| error.to_string())?;
    let folder = folder.join(id);
    std::fs::create_dir_all(&folder)
        .and_then(|()| std::fs::write(folder.join("preset.toml"), text))
        .map_err(|error| error.to_string())
}

/// Deletes a style [`save_style`] kept, and nothing else: one the person
/// put in the folder by hand is theirs to take out.
pub fn delete_style(dirs: &AppDirs, id: &str) -> Result<(), String> {
    let number = id.strip_prefix(OWN_PREFIX).unwrap_or_default();
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("it was not saved here".to_owned());
    }
    std::fs::remove_dir_all(dir(dirs).join(id)).map_err(|error| error.to_string())
}

/// The plain title, the one preset inside the app: text-presets/default,
/// read exactly as a user's is. Every other look is the library's.
fn plain() -> TextPreset {
    parse(include_str!("../text-presets/default/preset.toml"), None)
        .expect("the plain title reads; a test holds it to that")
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
    parse(&text, path.parent())
}

/// One preset file's text. `folder` is where a font it names is looked
/// for; without one the preset brings no font.
pub fn parse(text: &str, folder: Option<&Path>) -> Option<TextPreset> {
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
    Some(TextPreset {
        name: if file.name.trim().is_empty() {
            id.clone()
        } else {
            file.name.trim().to_owned()
        },
        id,
        version: file.version,
        style,
        offset_y: file.offset_y,
        font,
        language,
        order,
        category: file
            .category
            .map(|category| category.trim().to_owned())
            .filter(|category| !category.is_empty())
            .unwrap_or_else(|| "Basic".to_owned()),
        tags: file.tags,
        motion: file.motion.motion(),
    })
}

/// The presets under `folder`, a folder each with a `preset.toml`, their
/// fonts looked for in `fonts`; and what is wrong with each that will not
/// read. What the library's packs are kept as, and what a designer checks.
pub fn folder(folder: &Path, fonts: &Path) -> (Vec<TextPreset>, Vec<(String, String)>) {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    paths.sort();
    let (mut found, mut wrong) = (Vec::new(), Vec::new());
    for path in paths.iter().filter(|path| path.is_dir()) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let text = match std::fs::read_to_string(path.join("preset.toml")) {
            Ok(text) => text,
            Err(error) => {
                wrong.push((name, error.to_string()));
                continue;
            }
        };
        match check(&text) {
            Err(why) => wrong.push((name, why)),
            Ok(_) => found.extend(parse(&text, Some(fonts))),
        }
    }
    found.sort_by_key(|preset: &TextPreset| preset.order);
    (found, wrong)
}

/// Whether a preset's text is one this build reads whole: what `parse`
/// passes over - a finish that does not read, a move there is not - is an
/// error here. Its id, when it is.
pub fn check(text: &str) -> Result<String, String> {
    let file: PresetFile = toml::from_str(text).map_err(|error| error.to_string())?;
    if file.id.trim().is_empty() {
        return Err("it has no id".to_owned());
    }
    if let Some(finish) = &file.style.finish {
        finish.doc()?;
    }
    for name in [&file.motion.enter, &file.motion.exit]
        .into_iter()
        .flatten()
    {
        if concat_core::motion::Move::parse(name).is_none() {
            return Err(format!("{name:?} is no move"));
        }
    }
    let words = file.style.content.as_deref().unwrap_or(&file.name);
    let length = words.chars().count() as u32;
    for run in file.style.runs.iter().flatten() {
        if run.start >= run.end || run.end > length {
            return Err(format!(
                "a run from {} to {} is not in its {length} characters",
                run.start, run.end
            ));
        }
    }
    Ok(file.id.trim().to_owned())
}

/// Every preset the page offers: the plain title, the library's whose
/// fonts are here, less any the library has taken back, then the user's.
/// The library's copy of the plain title stands in for it when its version
/// is higher; a user's with the id of another always does.
pub fn all(dirs: &AppDirs) -> Vec<TextPreset> {
    let mut presets = vec![plain()];
    let at = |presets: &[TextPreset], id: &str| presets.iter().position(|held| held.id == id);
    let recalled = crate::packs::recalled(dirs);
    let (library, wrong) = folder(&crate::packs::texts(dirs), &crate::packs::fonts(dirs));
    for (id, why) in wrong {
        log::warn!("library: the text preset {id} is not offered: {why}");
    }
    for preset in library {
        if preset.font.as_ref().is_some_and(|font| !font.is_file()) {
            continue;
        }
        match at(&presets, &preset.id) {
            Some(index) if presets[index].version < preset.version => presets[index] = preset,
            Some(_) => {}
            None => presets.push(preset),
        }
    }
    presets.retain(|preset| {
        !recalled
            .iter()
            .any(|recall| recall.names(&preset.id, preset.version))
    });
    for preset in user(dirs) {
        match at(&presets, &preset.id) {
            Some(index) => presets[index] = preset,
            None => presets.push(preset),
        }
    }
    // Each on its shelf, the user's own among them.
    presets.sort_by_key(|preset| preset.order);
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

/// Every family in [`fonts_dir`] and among the library's fonts, with the
/// file that carries it: what the font picker offers beyond the bundled
/// face and the system's, in the order the files are found. A file that is
/// not a font is passed over.
pub fn installed_fonts(dirs: &AppDirs) -> Vec<(String, String)> {
    let mut paths: Vec<PathBuf> = [fonts_dir(dirs), crate::packs::fonts(dirs)]
        .iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_none_or(|end| end != "part"))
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
pub(crate) mod samples;

#[cfg(test)]
mod tests {
    use super::*;

    /// Every layer of every look comes back from the file as it went in, but
    /// for the box, which is the one title's.
    #[test]
    fn a_saved_style_is_the_look_it_was_saved_from() {
        let root = std::env::temp_dir().join(format!("concat-styles-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.clone(),
            data: root.clone(),
        };
        let looks = samples::looks();
        for look in &looks {
            save_style(&dirs, &look.style, |number| format!("Style {number}")).expect("saved");
        }
        let mut saved = user(&dirs);
        saved.sort_by_key(|preset| preset.id[OWN_PREFIX.len()..].parse::<u32>().unwrap_or(0));
        assert_eq!(saved.len(), looks.len());
        for (look, saved) in looks.iter().zip(&saved) {
            let mut style = look.style.clone();
            (style.max_width, style.max_height) = (0.0, 0.0);
            if saved.style.content != style.content {
                assert!(style.content.starts_with(&saved.style.content));
                style.content.clone_from(&saved.style.content);
                style.runs = tidy_runs(style.runs, &style.content);
            }
            assert_eq!(saved.style, style, "{}", look.id);
            assert_eq!(saved.category, OWN_SHELF);
        }
        assert!(delete_style(&dirs, "mine-../x").is_err());
        assert!(delete_style(&dirs, "default").is_err());
        delete_style(&dirs, "mine-1").expect("deleted");
        assert_eq!(user(&dirs).len(), looks.len() - 1);
        let _ = std::fs::remove_dir_all(root);
    }

    /// The one preset inside the app reads, and is the plain title.
    #[test]
    fn the_app_holds_the_plain_title() {
        let title = plain();
        assert_eq!((title.id.as_str(), title.order), (PLAIN_TITLE, 0));
        assert!(title.font.is_none());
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
