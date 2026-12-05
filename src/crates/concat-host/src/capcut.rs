// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Importing a CapCut draft as a new Concat project (#477).
//!
//! Where CapCut keeps its drafts, what makes a folder one, reading a
//! draft's timelines, what they become as a Concat document, and writing
//! that into a project folder of its own. The draft is only ever read. A CapCut folder may be synced to CapCut's cloud and is
//! CapCut's to manage, so nothing of Concat's is written into it.

use std::path::{Path, PathBuf};

use std::collections::HashMap;

use concat_doc::commands::{self, Applied, Command, Cue};
use concat_doc::model::{
    Animated, CaptionLook, Color, ColorSpace, Content, Effect, EffectId, Entry, Frame, Item,
    ItemId, Key, LaneId, Media, MediaCut, MediaId, MediaKind, Model, Move, Param, SequenceId, Take,
    TextAlign, TimeMap, Title,
};
use concat_doc::{Document, Tick, TickLen};
use serde_json::Value;

use crate::projects::{self, ProjectInfo};

/// The files a CapCut draft keeps its edit in, newest name first.
pub const DRAFT_FILES: &[&str] = &["draft_content.json", "draft_info.json"];

/// One timeline of a draft: its name and its edit, as CapCut wrote it.
#[derive(Clone, Debug)]
pub struct DraftTimeline {
    /// The name CapCut shows; empty for a draft of one.
    pub name: String,
    /// The edit.
    pub edit: Value,
}

/// A CapCut draft, read.
#[derive(Clone, Debug)]
pub struct Draft {
    /// The draft's name.
    pub name: String,
    /// The draft's folder, which a file's path in it may be relative to.
    pub folder: String,
    /// Its timelines, the one CapCut opens first first.
    pub timelines: Vec<DraftTimeline>,
}

/// What a draft became: the document, its name and frame, and a line for
/// each kind of thing left out.
struct Imported {
    document: Document<Model>,
    name: String,
    frame: Frame,
    notes: Vec<String>,
}

/// Microseconds, CapCut's unit of time, as ticks.
fn micros(value: Option<&Value>) -> Option<i64> {
    let us = value?
        .as_i64()
        .or_else(|| value?.as_f64().map(|v| v as i64))?;
    concat_doc::rescale(us, concat_doc::TICKS_PER_SECOND, 1_000_000)
}

/// A number of the draft's.
fn number(value: &Value, path: &[&str]) -> Option<f64> {
    path.iter()
        .try_fold(value, |value, key| value.get(key))?
        .as_f64()
}

/// A file's path in a draft: CapCut writes the draft's own folder as a
/// placeholder in front of what it keeps inside it.
fn file_path(path: &str, folder: &str) -> String {
    match path.find("##_draftpath_placeholder_") {
        Some(at) => {
            let rest = &path[at..];
            let tail = rest.find("##").and_then(|first| {
                rest[first + 2..]
                    .find("##")
                    .map(|second| &rest[first + 2 + second + 2..])
            });
            match tail {
                Some(tail) => format!("{folder}{tail}"),
                None => path.to_owned(),
            }
        }
        None => path.to_owned(),
    }
}

/// A CapCut animation that has a Concat effect of its own: CapCut's
/// resource id for it, the names CapCut shows it under, in lower case, and
/// the effect.
type KnownAnimation = (&'static str, &'static [&'static str], &'static str);

/// The entrance CapCut calls "Nieve ondeando".
const SPARKLE_IN: KnownAnimation = (
    "7314643432931070466",
    &["nieve ondeando"],
    "concat.sparkle-in",
);

/// The exit CapCut calls "Croma borroso".
const RGB_SPLIT_OUT: KnownAnimation = (
    "7675487045283745045",
    &["croma borroso"],
    "concat.rgb-split-out",
);

/// How many times bigger CapCut draws a title than its `size` reads by
/// the measure [`text_title`] takes it in.
///
/// shortcut: a fit to one 1080 by 1920 draft, where lines of known words
/// in CapCut's own export, against their fonts' advances, came out 1.67
/// times bigger for the titles and 1.74 for the watermark. Titles of
/// size 15 in the covers of three 1920 by 1080 drafts agree with it as
/// nearly as a cover can be measured, with `size` taken of the canvas's
/// width and not of its shorter side. Measure a draft of other sizes the
/// same way before trusting it there.
const TITLE_SIZE_FIT: f64 = 1.7;

/// How wide the canvas is in the units of a text's `fixed_width`, the
/// width of the box CapCut breaks the text's lines in, before its
/// segment's scale.
///
/// shortcut: a fit to where the lines of five texts break in the covers
/// of four 1920 by 1080 drafts, all of size 15: against their font's
/// advances any width from 740 to 767 breaks every one of them where
/// CapCut did, and the one long line of a text in a 1080 by 1920 draft
/// breaks with it as it did there. Measure a text of another size the
/// same way if its lines break elsewhere here.
const FIXED_WIDTH_CANVAS: f64 = 750.0;

/// How many times wider a text effect's first outline is drawn than its
/// `width` reads as a share of the em.
///
/// shortcut: a fit to one effect on one 1080 by 1920 draft, whose titles
/// were matched here by hand against CapCut's own export: a title of size
/// 0.0457 wanted an outline of about 0.0034 for a `width` of 0.0407. Match
/// a text of another effect the same way before trusting it there.
const EFFECT_FIT: f64 = 1.8;

/// How many times further across, and how many times further down, a text
/// effect's offset copy sits than its `distance` reads in hundredths of
/// the em along its `angle`.
///
/// shortcut: a fit to the same draft, whose copy wanted to sit about
/// 0.0045 to the right and 0.0032 down for a `distance` of 6.79 at 19.2
/// degrees below the right. The two are fitted apart because the copy sat
/// steeper there than the angle reads, some 35 degrees; why is not known,
/// so an effect whose copy goes another way may want other numbers.
// A measured fit that happens to read like pi, not pi.
#[allow(clippy::approx_constant)]
const EFFECT_COPY_FIT: (f64, f64) = (1.54, 3.14);

/// The same for a text effect's second outline, which is drawn past the
/// first.
///
/// shortcut: a fit to the same draft, whose outer outline wanted about
/// 0.0135 for a `width` of 0.0666. The effect it was measured on lays soft
/// layers in the same colour behind the letters as well, which are not
/// imported, so this stands for them too; an effect without them may want
/// less.
const EFFECT_OUTER_FIT: f64 = 4.4;

/// The `concat.adjust` knobs that make an HLG clip read here as CapCut
/// renders it, which is about a stop darker.
///
/// shortcut: a fit to one clip from one iPhone (HEVC, Dolby Vision 8.4).
/// To measure again, take a frame of CapCut's preview and the same frame
/// of Concat's with no grade, compare the 2nd, 25th, 50th, 75th and 98th
/// percentiles of luma and the mean colour of the same patch, and move
/// these until they agree. Do so when footage of another camera disagrees,
/// or when how the decoder maps HLG to the screen changes.
const HLG_GRADE: (&str, &[(&str, f64)]) = (
    "concat.adjust",
    &[
        ("exposure", -1.2),
        ("shadows", 8.0),
        ("blacks", 8.0),
        ("saturation", 8.0),
    ],
);

/// What goes on one of an item's chains: whether it is a sound filter, the
/// package, and the knobs set.
type Link<'a> = (bool, &'a str, Vec<(&'a str, Param)>);

/// The built-in move nearest a CapCut animation, going by what its name
/// says in the languages CapCut was seen naming them; a fade for a name
/// that says nothing.
fn nearest_move(name: &str) -> &'static str {
    let name = name.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if says(&["zoom out", "alejar"]) {
        "zoom-out"
    } else if says(&["zoom", "acercar"]) {
        "zoom-in"
    } else if says(&["left", "izquierda"]) {
        "slide-left"
    } else if says(&["right", "derecha"]) {
        "slide-right"
    } else if says(&["up", "arriba"]) {
        "slide-up"
    } else if says(&["down", "abajo"]) {
        "slide-down"
    } else if says(&["pop", "bounce", "rebot"]) {
        "pop"
    } else if says(&["spin", "rotat", "gir"]) {
        "spin"
    } else if says(&["flip", "volte"]) {
        "flip"
    } else if says(&["swing", "balance"]) {
        "swing"
    } else {
        "fade"
    }
}

/// The words of a CapCut text: its content is a JSON text of its own,
/// the words beside their looks.
fn words_of(text: &Value) -> String {
    let content = text.get("content").and_then(Value::as_str).unwrap_or("");
    serde_json::from_str::<Value>(content)
        .ok()
        .and_then(|inner| inner.get("text").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| content.to_owned())
}

/// A colour CapCut wrote as `#rrggbb`, opaque.
fn hex_color(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#')?;
    let byte = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
    Some(Color::rgb(byte(0)?, byte(2)?, byte(4)?))
}

/// A colour CapCut wrote as red, green and blue from 0 to 1, opaque.
fn rgb_color(value: &Value) -> Option<Color> {
    let rgb = value.as_array().filter(|rgb| rgb.len() >= 3)?;
    let part = |at: usize| (rgb[at].as_f64().unwrap_or(1.0).clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(Color::rgb(part(0), part(1), part(2)))
}

/// The side the lines of a CapCut text meet.
fn alignment_of(text: &Value) -> TextAlign {
    match text.get("alignment").and_then(Value::as_i64) {
        Some(0) => TextAlign::Left,
        Some(2) => TextAlign::Right,
        _ => TextAlign::Center,
    }
}

/// A CapCut text as a title `by` times the size it names, before its
/// segment places it, and the font file it names.
///
/// CapCut's size is read in units of a three-hundredth of the canvas's
/// width to the em, and a title's size here is its em as a share of
/// the frame's height; `by` is what the segment's own scale and
/// [`TITLE_SIZE_FIT`] make of that. An outline is a share of the em there
/// and of the frame's height here, and it is drawn only when the text's
/// style lists it under `strokes`: `border_color`, `border_width` and bit 8
/// of `check_flag` stay set on a text whose outline is off. No plate is
/// taken: `background_color` and `background_alpha` are set on a text with
/// none, and what switches one on is not known. A shadow is drawn when the
/// style lists it under `shadows`, as bit 32 of `check_flag` stays set on a
/// text with none; a text with no style goes by that bit, or `has_shadow`.
fn text_title(text: &Value, frame: &Frame, by: f64) -> (Title, Option<String>) {
    let inner = text
        .get("content")
        .and_then(Value::as_str)
        .and_then(|content| serde_json::from_str::<Value>(content).ok());
    let style = inner.as_ref().and_then(|inner| inner.pointer("/styles/0"));
    let styled = |path: &str| style.and_then(|style| style.pointer(path));
    let mut title = Title {
        content: words_of(text),
        ..Title::default()
    };
    let (width, height) = (f64::from(frame.width.get()), f64::from(frame.height.get()));
    let size = styled("/size")
        .and_then(Value::as_f64)
        .or_else(|| number(text, &["font_size"]))
        .filter(|size| *size > 0.0)
        .unwrap_or(15.0);
    title.font_size = size * width / 300.0 / height * by;
    let fill = styled("/fill/content/solid/color")
        .and_then(rgb_color)
        .or_else(|| hex_color(text.get("text_color")?.as_str()?));
    if let Some(fill) = fill {
        title.color = fill;
    }
    if let Some(alpha) = number(text, &["text_alpha"]) {
        title.opacity = alpha.clamp(0.0, 1.0);
    }
    title.italic = styled("/italic").and_then(Value::as_bool) == Some(true);
    title.underline = styled("/underline").and_then(Value::as_bool) == Some(true);
    let flags = text.get("check_flag").and_then(Value::as_u64);
    if let Some(stroke) = styled("/strokes/0") {
        let border = number(stroke, &["width"])
            .or_else(|| number(text, &["border_width"]))
            .unwrap_or(0.0)
            .max(0.0);
        let color = stroke
            .pointer("/content/solid/color")
            .and_then(rgb_color)
            .or_else(|| hex_color(text.get("border_color")?.as_str()?));
        if let Some(color) = color {
            title.stroke_color = color;
            title.stroke_width = border * title.font_size;
        }
    }
    title.shadow = match (style, flags) {
        (Some(_), _) => styled("/shadows/0").is_some(),
        (None, Some(flags)) => flags & 32 != 0,
        (None, None) => text.get("has_shadow").and_then(Value::as_bool) == Some(true),
    };
    // CapCut places a text by its box's centre however its lines are
    // aligned, and a title here is pinned by the edge it is aligned to:
    // one line reads the same centred, and stays where CapCut had it.
    // Lines aligned to a side are moved to that edge by `aligned_offset`.
    if title.content.contains('\n') {
        title.align = alignment_of(text);
    }
    if let Some(wide) = number(text, &["line_max_width"]).filter(|wide| *wide > 0.0) {
        title.max_width = wide;
    }
    if let Some(spacing) = number(text, &["line_spacing"]) {
        title.line_height = (1.2 + spacing).max(0.5);
    }
    let font = styled("/font/path")
        .and_then(Value::as_str)
        .or_else(|| text.get("font_path").and_then(Value::as_str))
        .filter(|path| !path.is_empty())
        .map(str::to_owned);
    (title, font)
}

/// The most bytes of pixels a text effect's texture is decoded to.
const MOST_TEXTURE: usize = 64 << 20;

/// The mean colour of the PNG at `path`, each pixel counted as much as it
/// covers; `None` for a file that is not there, is no PNG, is bigger than
/// [`MOST_TEXTURE`], or covers nothing.
fn mean_color(path: &Path) -> Option<Color> {
    let file = std::io::BufReader::new(std::fs::File::open(path).ok()?);
    let mut decoder = png::Decoder::new(file);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    // A picture that says it is huge is not decoded: its pixels are asked
    // for whole, and a file can claim more than there is memory for.
    if reader.output_buffer_size() > MOST_TEXTURE {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut pixels).ok()?;
    let (parts, covered) = match info.color_type {
        png::ColorType::Grayscale => (1, false),
        png::ColorType::GrayscaleAlpha => (1, true),
        png::ColorType::Rgb => (3, false),
        png::ColorType::Rgba => (3, true),
        png::ColorType::Indexed => return None,
    };
    let (mut sum, mut weight) = ([0.0_f64; 3], 0.0_f64);
    for pixel in pixels[..info.buffer_size()].chunks_exact(parts + usize::from(covered)) {
        let cover = if covered {
            f64::from(pixel[parts])
        } else {
            255.0
        };
        for (at, part) in sum.iter_mut().enumerate() {
            *part += cover * f64::from(pixel[at.min(parts - 1)]);
        }
        weight += cover;
    }
    let part = |at: usize| (sum[at] / weight).round() as u8;
    (weight > 0.0).then(|| Color::rgb(part(0), part(1), part(2)))
}

/// The colour of what a text effect paints a fill, an outline or a shadow
/// with: its solid colour, or for a texture the mean colour of the picture
/// it names in the effect's `folder`, as an outline here is of one colour.
/// A texture whose picture cannot be read goes by the solid colour beside
/// it.
fn paint_color(content: &Value, folder: &Path) -> Option<Color> {
    let solid = content.pointer("/solid/color").and_then(rgb_color);
    if content.get("render_type").and_then(Value::as_str) != Some("texture") {
        return solid;
    }
    content
        .pointer("/texture/path")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .and_then(|name| mean_color(&folder.join(name)))
        .or(solid)
}

/// The text effect a CapCut text names in its style, if it names one.
fn effect_named(text: &Value) -> Option<Value> {
    let inner: Value = serde_json::from_str(text.get("content")?.as_str()?).ok()?;
    inner.pointer("/styles/0/effectStyle").cloned()
}

/// Gives `title` the look of the text effect its CapCut text names, read
/// from the effect's own `effectStyle.json` in the folder the text gives
/// for it: `None` for a text that names none, and whether the file was
/// there to read for one that does. A title whose effect's file is not
/// there is left as it was.
///
/// The effect's fill is the title's colour, unless the text says it does
/// not use the effect's own; its first outline the title's, its second the
/// outer one, and the first of its shadows that is set off from the
/// letters and not blurred the solid copy behind them. Its other shadows,
/// the soft layers of a glow or a backing, are not taken, and neither is
/// an outline or a shadow less than half opaque, as a colour here covers
/// what is under it. `title` comes with the size it will have, which the
/// widths and the distance are shares of by [`EFFECT_FIT`],
/// [`EFFECT_OUTER_FIT`] and [`EFFECT_COPY_FIT`]. An `angle` turns from the
/// right towards the top, as a text's own `shadow_angle` does, and how
/// soft a shadow is reads under `diffuse` in some effects and `feather`
/// in others.
fn text_effect(title: &mut Title, text: &Value, draft_folder: &str) -> Option<bool> {
    let named = effect_named(text)?;
    let path = named.get("path").and_then(Value::as_str).unwrap_or("");
    if path.is_empty() {
        return Some(false);
    }
    let folder = PathBuf::from(file_path(path, draft_folder));
    let Some(Ok(effect)) = json(&folder.join("effectStyle.json")) else {
        return Some(false);
    };
    let layers = |kind: &str| -> Vec<&Value> {
        effect
            .get(kind)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|layer| layer.get("enable").and_then(Value::as_bool) != Some(false))
            .filter(|layer| number(layer, &["alpha"]).unwrap_or(1.0) >= 0.5)
            .collect()
    };
    let painted = |layer: &Value| paint_color(layer.get("content")?, &folder);
    let own = text
        .get("use_effect_default_color")
        .and_then(Value::as_bool)
        != Some(false);
    if let Some(fill) = effect.get("fill").and_then(painted).filter(|_| own) {
        title.color = fill;
    }
    let em = title.font_size;
    let mut outlines = layers("strokes").into_iter().filter_map(|stroke| {
        let width = number(stroke, &["width"]).filter(|width| *width > 0.0)?;
        Some((painted(stroke)?, width))
    });
    if let Some((color, width)) = outlines.next() {
        title.stroke_color = color;
        title.stroke_width = width * EFFECT_FIT * em;
    }
    if let Some((color, width)) = outlines.next() {
        title.outer_stroke_color = color;
        title.outer_stroke_width = width * EFFECT_OUTER_FIT * em;
    }
    let copy = layers("shadows").into_iter().find_map(|shadow| {
        let far = number(shadow, &["distance"]).filter(|far| *far > 0.0)?;
        let soft = number(shadow, &["diffuse"]).or_else(|| number(shadow, &["feather"]));
        let hard = soft.unwrap_or(0.0) <= 0.0;
        Some((painted(shadow)?, far, shadow)).filter(|_| hard)
    });
    if let Some((color, far, shadow)) = copy {
        let far = far / 100.0 * em;
        let angle = number(shadow, &["angle"]).unwrap_or(0.0).to_radians();
        title.depth_color = color;
        title.depth_x = far * angle.cos() * EFFECT_COPY_FIT.0;
        title.depth_y = -far * angle.sin() * EFFECT_COPY_FIT.1;
    }
    Some(true)
}

/// The family of the font file a CapCut text names, added to the
/// document's fonts the first time it is met; `None` for no file, one
/// that is not there, or one that cannot be read, and the title keeps the
/// family it had.
fn font_family(
    document: &mut Document<Model>,
    met: &mut HashMap<String, Option<String>>,
    faces: &mut concat_text::Fonts,
    path: Option<String>,
    folder: &str,
) -> Option<String> {
    let path = file_path(&path?, folder);
    if let Some(family) = met.get(&path) {
        return family.clone();
    }
    let family = Path::new(&path)
        .is_file()
        .then(|| {
            concat_text::families_in(Path::new(&path))
                .into_iter()
                .next()
        })
        .flatten()
        .filter(|family| {
            let add = Command::AddFont {
                family: family.clone(),
                path: path.clone(),
            };
            commands::made(document, &add)
                .map(|(after, _)| *document = after)
                .is_ok()
        });
    if family.is_some() {
        // For `widest_line`, which sets words in the faces it is given.
        faces.add_file(Path::new(&path));
    }
    met.insert(path, family.clone());
    family
}

/// How wide a title's widest line is set here, as a share of the frame's
/// width; `None` for a title with nothing to draw.
fn widest_line(faces: &concat_text::Fonts, title: &Title, frame: &Frame) -> Option<f64> {
    // Its words alone, centred and unboxed: the block is then as wide as
    // the widest line.
    let style = concat_text::TitleStyle {
        content: title.content.clone(),
        font_family: title.font_family.clone(),
        font_size: title.font_size,
        font_weight: title.font_weight,
        italic: title.italic,
        underline: false,
        strikethrough: false,
        color: "#ffffff".to_owned(),
        align: concat_text::Align::Center,
        stroke_width: 0.0,
        stroke_color: "#000000".to_owned(),
        shadow: false,
        glow_color: String::new(),
        glow_size: 0.0,
        outer_stroke_color: String::new(),
        outer_stroke_width: 0.0,
        depth_color: String::new(),
        depth_x: 0.0,
        depth_y: 0.0,
        background: String::new(),
        background_radius: 0.0,
        background_padding_x: 0.0,
        background_padding_y: 0.0,
        line_height: title.line_height,
        tracking: title.tracking,
        max_width: 0.0,
        max_height: 0.0,
        runs: Vec::new(),
    };
    let (width, height) = (frame.width.get(), frame.height.get());
    let set = concat_text::render_frame(faces, &style, width, height).ok()?;
    (set.block_width > 0).then(|| f64::from(set.block_width) / f64::from(width))
}

/// Where across the frame the item of a title aligned to a side goes, for
/// a text CapCut centred `x` from the frame's centre, a whole frame to a
/// side being 2; `None` for a centred title, which goes where CapCut's did.
///
/// CapCut's box is as wide as the text's widest line, or as the title's
/// own box where that line is broken to fit it, and its lines meet the
/// box's side, so the edge they share is half that width from the centre.
/// A title here holds that edge still: at the frame's centre for an
/// unboxed title, and for a boxed one wider than half the frame at the
/// side of the frame its box is pushed back in to.
fn aligned_offset(faces: &concat_text::Fonts, title: &Title, frame: &Frame, x: f64) -> Option<f64> {
    let towards = match title.align {
        TextAlign::Left => -1.0,
        TextAlign::Right => 1.0,
        _ => return None,
    };
    let half = widest_line(faces, title, frame)?.min(title.max_width) / 2.0;
    let edge = 0.5 + x / 2.0 + towards * half;
    let held = 0.5 + towards * (title.max_width.max(0.5) - 0.5);
    Some(edge - held)
}

/// A draft as a Concat document: every timeline a sequence in the draft's
/// frame, every file it uses in the bin, and each clip and title of its
/// tracks on a lane of its own track, the bottom track the main lane.
///
/// A text comes with its words, colour, font, size, outline and place,
/// its segment's scale in its size, and the look of its text effect as
/// near as [`text_effect`] reads it; a track of CapCut's captions becomes a
/// caption lane; an entrance or an exit becomes the effect `has_effect`
/// says this Concat has for it, or the nearest built-in move; a silenced
/// clip is muted, a video shrunk to a speck plays its sound alone, and
/// noise reduction, voice enhancement and loudness become sound filters
/// of a clip that is heard. A file is described by what `probe` reads of
/// it, where it reads anything, and a clip of an HLG video is graded by
/// [`HLG_GRADE`]. What has no counterpart yet - effects, filters,
/// transitions, stickers, keyframes, masks - is left out, and it and what
/// was only approximated are named in the notes.
fn import_draft(
    draft: &Draft,
    has_effect: &dyn Fn(&str) -> bool,
    probe: &dyn Fn(&str) -> Option<Media>,
) -> Result<Imported, String> {
    let first = &draft.timelines[0].edit;
    let width = number(first, &["canvas_config", "width"]).unwrap_or(1920.0) as u32;
    let height = number(first, &["canvas_config", "height"]).unwrap_or(1080.0) as u32;
    let fps = first.get("fps").and_then(Value::as_f64).unwrap_or(30.0);
    let frame = Frame {
        width: std::num::NonZeroU32::new(width).unwrap_or(std::num::NonZeroU32::MIN),
        height: std::num::NonZeroU32::new(height).unwrap_or(std::num::NonZeroU32::MIN),
        rate: concat_doc::Rate::from_decimal(fps).unwrap_or(concat_doc::Rate::FPS_30),
        ..Frame::hd()
    };
    let mut document = Document::<Model>::new();
    let mut notes: Vec<String> = Vec::new();
    let mut note = |what: &str| {
        if !notes.iter().any(|kept| kept == what) {
            notes.push(what.to_owned());
        }
    };
    let made = |document: &mut Document<Model>, command: Command| -> Result<Applied, String> {
        let (after, applied) = commands::made(document, &command).map_err(|e| e.to_string())?;
        *document = after;
        Ok(applied)
    };
    // A file's media, its kind, and whether its picture is HLG.
    let mut files: HashMap<String, (MediaId, MediaKind, bool)> = HashMap::new();
    // What `probe` read of each file, asked once: CapCut lists a file
    // again for every cut of it.
    let mut probed: HashMap<String, Option<Media>> = HashMap::new();
    let mut fonts: HashMap<String, Option<String>> = HashMap::new();
    // The faces a title's lines are measured in: the ones Concat carries
    // and the files the draft's texts name.
    let mut faces = concat_text::Fonts::bundled();
    for (index, timeline) in draft.timelines.iter().enumerate() {
        let applied = made(&mut document, Command::AddTimeline)?;
        let sequence: SequenceId = applied
            .created
            .and_then(|id| id.typed())
            .ok_or("no timeline was made")?;
        made(
            &mut document,
            Command::SetTimelineVideo {
                sequence,
                frame: frame.clone(),
            },
        )?;
        if !timeline.name.trim().is_empty() {
            made(
                &mut document,
                Command::RenameTimeline {
                    sequence,
                    name: timeline.name.clone(),
                },
            )?;
        }
        if index == 0 {
            made(&mut document, Command::SelectTimeline { sequence })?;
        }
        let edit = &timeline.edit;
        // The files, by the draft's own ids.
        let materials = edit.get("materials");
        let list = |kind: &str| -> Vec<&Value> {
            materials
                .and_then(|materials| materials.get(kind))
                .and_then(Value::as_array)
                .map(|list| list.iter().collect())
                .unwrap_or_default()
        };
        for (kind, material) in list("videos")
            .into_iter()
            .map(|m| ("videos", m))
            .chain(list("audios").into_iter().map(|m| ("audios", m)))
        {
            let Some(id) = material.get("id").and_then(Value::as_str) else {
                continue;
            };
            let path = material.get("path").and_then(Value::as_str).unwrap_or("");
            if path.is_empty() {
                note("files CapCut keeps for itself");
                continue;
            }
            let photo = material.get("type").and_then(Value::as_str) == Some("photo");
            let media_kind = match (kind, photo) {
                ("audios", _) => MediaKind::Audio,
                (_, true) => MediaKind::Image,
                _ => MediaKind::Video,
            };
            let path = file_path(path, &draft.folder);
            let size = concat_doc::model::Size::new(
                number(material, &["width"]).unwrap_or(0.0) as u32,
                number(material, &["height"]).unwrap_or(0.0) as u32,
            );
            let media = Media {
                name: Path::new(&path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone()),
                path,
                length: match media_kind {
                    MediaKind::Image => None,
                    _ => micros(material.get("duration")).and_then(|t| TickLen::try_from(t).ok()),
                },
                has_sound: media_kind != MediaKind::Image,
                size: if media_kind == MediaKind::Audio {
                    None
                } else {
                    size
                },
                kind: media_kind.clone(),
                ..Media::default()
            };
            // The file's own facts over the draft's, where they are read.
            let own = probed
                .entry(media.path.clone())
                .or_insert_with(|| probe(&media.path))
                .clone();
            let media = match own {
                Some(own) => Media {
                    name: media.name.clone(),
                    path: media.path.clone(),
                    kind: media.kind.clone(),
                    ..own
                },
                None => media,
            };
            let hlg = media_kind == MediaKind::Video && media.color == ColorSpace::Hlg;
            let applied = made(&mut document, Command::AddMedia { media })?;
            if let Some(media) = applied.created.and_then(|id| id.typed()) {
                files.insert(id.to_owned(), (media, media_kind, hlg));
            }
        }
        let by_id = |kind: &'static str| {
            list(kind).into_iter().filter_map(move |material| {
                Some((
                    material.get("id").and_then(Value::as_str)?,
                    (kind, material),
                ))
            })
        };
        let texts: HashMap<&str, &Value> =
            by_id("texts").map(|(id, (_, text))| (id, text)).collect();
        let templates: HashMap<&str, &Value> = by_id("text_templates")
            .map(|(id, (_, template))| (id, template))
            .collect();
        // What a segment refers to beside its material, by the list it is in.
        let extras: HashMap<&str, (&str, &Value)> = [
            "material_animations",
            "realtime_denoises",
            "loudnesses",
            "vocal_beautifys",
        ]
        .into_iter()
        .flat_map(by_id)
        .collect();
        for kind in [
            "effects",
            "video_effects",
            "transitions",
            "stickers",
            "filters",
        ] {
            // A text's effect is taken with its text, or noted there, and
            // a caption's is noted with its caption.
            let of_a_text =
                |held: &Value| held.get("type").and_then(Value::as_str) == Some("text_effect");
            if !list(kind).into_iter().all(of_a_text) {
                note(&format!("CapCut's {}", kind.replace('_', " ")));
            }
        }

        let tracks = edit.get("tracks").and_then(Value::as_array);
        for (place, track) in tracks.into_iter().flatten().enumerate() {
            let lanes: Vec<LaneId> = document
                .lanes
                .index()
                .of(sequence)
                .map(|(id, _)| id)
                .collect();
            let lane = match lanes.get(place) {
                Some(lane) => *lane,
                None => {
                    made(&mut document, Command::AddTrack { bottom: false })?;
                    let Some((lane, _)) = document.lanes.index().of(sequence).last() else {
                        continue;
                    };
                    lane
                }
            };
            let segments = track.get("segments").and_then(Value::as_array);
            // A track of CapCut's captions becomes a caption lane: its
            // captions, in the look of the first of them.
            let mut cues: Vec<Cue> = Vec::new();
            let mut look: Option<CaptionLook> = None;
            for segment in segments.into_iter().flatten() {
                let material = segment
                    .get("material_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let (Some(start), Some(len)) = (
                    micros(segment.pointer("/target_timerange/start")),
                    micros(segment.pointer("/target_timerange/duration"))
                        .and_then(|t| TickLen::try_from(t).ok()),
                ) else {
                    continue;
                };
                let clip = segment.get("clip").filter(|clip| !clip.is_null());
                let scale = clip
                    .and_then(|clip| number(clip, &["scale", "x"]))
                    .filter(|scale| *scale > 0.0);
                let referred: Vec<(&str, &Value)> = segment
                    .get("extra_material_refs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|id| extras.get(id.as_str()?).copied())
                    .collect();
                // A text template holds its words in texts of its own.
                let template = templates.get(material).copied();
                let template_texts: Vec<&Value> = template
                    .and_then(|template| template.get("text_info_resources"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|held| texts.get(held.get("text_material_id")?.as_str()?).copied())
                    .collect();
                let text = texts
                    .get(material)
                    .copied()
                    .or_else(|| template_texts.first().copied());
                let subtitle = template
                    .and_then(|template| template.get("type"))
                    .and_then(Value::as_str)
                    == Some("text_template_subtitle");
                if let (true, Some(text)) = (subtitle, text) {
                    if look.is_none() {
                        // Bold white on a black outline, the size and
                        // font CapCut had, where CapCut had it. CapCut
                        // draws a caption as much bigger than its size
                        // reads as it does a title.
                        let by = TITLE_SIZE_FIT * scale.unwrap_or(1.0);
                        let (mut title, font) = text_title(text, &frame, by);
                        if let Some(family) =
                            font_family(&mut document, &mut fonts, &mut faces, font, &draft.folder)
                        {
                            title.font_family = family;
                        }
                        title.font_weight = 800.0;
                        title.color = Color::WHITE;
                        title.stroke_color = Color::BLACK;
                        title.stroke_width = title.font_size * 0.12;
                        let up = clip
                            .and_then(|clip| number(clip, &["transform", "y"]))
                            .unwrap_or(0.0);
                        look = Some(CaptionLook {
                            title,
                            offset_y: -up / 2.0,
                        });
                    }
                    // The look of the captions is the one above whatever
                    // effect their texts name.
                    if effect_named(text).is_some() {
                        note("the text effects of CapCut's captions");
                    }
                    cues.push(Cue {
                        start: Tick::new(start),
                        len,
                        words: template_texts
                            .iter()
                            .map(|text| words_of(text))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        times: Vec::new(),
                        heard: None,
                    });
                    // A template that lights each word as it is said keeps
                    // the look of the lit word in its own folder.
                    let lights_words = template
                        .filter(|_| cues.len() == 1)
                        .and_then(|template| template.get("path")?.as_str())
                        .and_then(|path| {
                            let path = file_path(path, &draft.folder);
                            std::fs::read_to_string(Path::new(&path).join("content.json")).ok()
                        })
                        .is_some_and(|content| content.contains("keyword_rich_text"));
                    if lights_words {
                        note(
                            "CapCut's word-by-word highlight: a draft does not say when each word \
                             is spoken, so make the captions again from the sound in a caption \
                             style that lights the spoken word",
                        );
                    } else if cues.len() == 1 {
                        note("the word-by-word look of CapCut's caption templates");
                    }
                    continue;
                }
                let mut graded = false;
                // Where a title aligned to a side goes across the frame.
                let mut side: Option<f64> = None;
                let content = if let Some((media, kind, hlg)) = files.get(material) {
                    graded = *hlg;
                    let source = micros(segment.pointer("/source_timerange/start")).unwrap_or(0);
                    let speed = segment
                        .get("speed")
                        .and_then(Value::as_f64)
                        .and_then(commands::speed_from_decimal)
                        .unwrap_or(concat_doc::model::Speed::NORMAL);
                    let mut cut = MediaCut::whole(*media);
                    cut.time = TimeMap::Linear {
                        src_in: Tick::new(source),
                        speed,
                    };
                    // A video shrunk to a speck is there for its sound.
                    if *kind == MediaKind::Video && scale.is_some_and(|scale| scale <= 0.02) {
                        cut.take = Take::Sound;
                    }
                    Content::Media(cut)
                } else if let Some(text) = text {
                    // The segment's scale goes into the size: a scaled
                    // title would scale the box its lines wrap in too.
                    let by = TITLE_SIZE_FIT * scale.unwrap_or(1.0);
                    let (mut title, font) = text_title(text, &frame, by);
                    if let Some(family) =
                        font_family(&mut document, &mut fonts, &mut faces, font, &draft.folder)
                    {
                        title.font_family = family;
                    }
                    // The whole frame to wrap in: `line_max_width` is set
                    // on texts whose long lines CapCut kept whole. A width
                    // the text fixes is the box CapCut breaks its lines
                    // in, the lines it was given already broken among
                    // them, and it shrinks with the segment as they do.
                    title.max_width = 1.0;
                    let fixed = number(text, &["fixed_width"]).filter(|wide| *wide > 0.0);
                    if let Some(fixed) = fixed {
                        let wide = fixed / FIXED_WIDTH_CANVAS * scale.unwrap_or(1.0);
                        title.max_width = wide.min(1.0);
                        title.align = alignment_of(text);
                        note(
                            "where CapCut breaks a text's long lines, matched by measure and not exactly",
                        );
                    }
                    let x = clip
                        .and_then(|clip| number(clip, &["transform", "x"]))
                        .unwrap_or(0.0);
                    side = aligned_offset(&faces, &title, &frame, x);
                    match text_effect(&mut title, text, &draft.folder) {
                        Some(true) => note(
                            "the look of CapCut's text effects, approximated by an outline, \
                             an outer outline and an offset copy read from the effect's own file",
                        ),
                        Some(false) => {
                            note("CapCut's text effects whose files are not on this machine")
                        }
                        None => {}
                    }
                    if template.is_some() {
                        note("the look of CapCut's text templates");
                    }
                    note("the size of CapCut's texts, matched by measure and not exactly");
                    Content::Title(title)
                } else {
                    note("clips of things Concat does not import yet");
                    continue;
                };
                let pictured = !matches!(&content, Content::Media(cut) if cut.take == Take::Sound);
                let titled = matches!(&content, Content::Title(_));
                let mut item = Item::new(lane, Tick::new(start), len, content);
                if let Some(volume) = segment.get("volume").and_then(Value::as_f64) {
                    if volume > 0.0 {
                        item.sound.volume = Animated::fixed(volume);
                    } else {
                        // Silenced in CapCut: muted, at the level it last had.
                        item.sound.muted = true;
                        item.sound.volume = Animated::fixed(
                            number(segment, &["last_nonzero_volume"])
                                .filter(|last| *last > 0.0)
                                .unwrap_or(1.0),
                        );
                    }
                }
                if let Some(clip) = clip.filter(|_| pictured) {
                    let p = &mut item.picture;
                    if let Some(scale) = scale.filter(|_| !titled) {
                        p.scale = Animated::fixed(scale);
                    }
                    // CapCut places a picture by its centre from the
                    // frame's, a whole frame to a side being 2, up being
                    // positive.
                    if let Some(x) = number(clip, &["transform", "x"]) {
                        p.offset_x = Animated::fixed(x / 2.0);
                    }
                    if let Some(y) = number(clip, &["transform", "y"]) {
                        p.offset_y = Animated::fixed(-y / 2.0);
                    }
                    if let Some(turn) = number(clip, &["rotation"]) {
                        p.rotation = Animated::fixed(turn);
                    }
                    if let Some(alpha) = number(clip, &["alpha"]) {
                        p.opacity = Animated::fixed(alpha.clamp(0.0, 1.0));
                    }
                }
                if let Some(side) = side {
                    item.picture.offset_x = Animated::fixed(side);
                }
                if segment
                    .get("common_keyframes")
                    .and_then(Value::as_array)
                    .is_some_and(|keys| !keys.is_empty())
                {
                    note("keyframes");
                }
                let mut links: Vec<Link> = Vec::new();
                let (grade, knobs) = HLG_GRADE;
                if graded && pictured && has_effect(grade) {
                    let knobs = knobs
                        .iter()
                        .map(|(key, value)| (*key, Animated::fixed(Some(*value))))
                        .collect();
                    links.push((false, grade, knobs));
                    note(
                        "HDR (HLG) clips are graded with Adjust to look as CapCut renders them; \
                         the grade was fitted to one phone's footage",
                    );
                }
                // A silenced clip's sound is not cleaned: none of it is heard.
                let heard = !item.sound.muted;
                let switched = |kind: &str, flag: &str| {
                    referred
                        .iter()
                        .find(|(held, extra)| {
                            *held == kind && extra.get(flag).and_then(Value::as_bool) == Some(true)
                        })
                        .map(|(_, extra)| *extra)
                };
                let cleaned = [
                    ("realtime_denoises", "is_denoise"),
                    ("vocal_beautifys", "enable"),
                    ("loudnesses", "enable"),
                ];
                if !heard
                    && cleaned
                        .iter()
                        .any(|(kind, flag)| switched(kind, flag).is_some())
                {
                    note("noise reduction, voice enhancement and loudness on silenced clips");
                }
                let switched = |kind: &str, flag: &str| switched(kind, flag).filter(|_| heard);
                let denoise = switched("realtime_denoises", "is_denoise");
                if let Some(denoise) = denoise {
                    let strength = number(denoise, &["denoise_rate"]).unwrap_or(0.5) * 100.0;
                    let strength = Animated::fixed(Some(strength.clamp(0.0, 100.0)));
                    links.push((true, "concat.denoise", vec![("strength", strength)]));
                }
                if switched("vocal_beautifys", "enable").is_some() {
                    links.push((true, "concat.enhance-voice", Vec::new()));
                    if denoise.is_some() {
                        note(
                            "noise reduction and voice enhancement are both on, as in CapCut; \
                             Enhance Voice reduces noise too",
                        );
                    }
                }
                if let Some(loudness) = switched("loudnesses", "enable") {
                    let target = number(loudness, &["target_loudness"]).unwrap_or(-23.0);
                    let target = Animated::fixed(Some(target.clamp(-30.0, -12.0)));
                    links.push((true, "concat.loudness", vec![("target", target)]));
                }
                let animations = referred
                    .iter()
                    .filter(|(held, _)| *held == "material_animations")
                    .filter_map(|(_, extra)| extra.get("animations").and_then(Value::as_array))
                    .flatten();
                for animation in animations {
                    let said = |key: &str| animation.get(key).and_then(Value::as_str).unwrap_or("");
                    let (enters, (resource, names, package)) = match said("type") {
                        "in" => (true, SPARKLE_IN),
                        "out" => (false, RGB_SPLIT_OUT),
                        "loop" => {
                            note("CapCut's looping animations");
                            continue;
                        }
                        // A caption template's own, gone with its look.
                        _ => continue,
                    };
                    let over = micros(animation.get("duration"))
                        .filter(|over| *over > 0)
                        .and_then(|over| TickLen::new(over.min(len.get())));
                    let (Some(over), true) = (over, pictured) else {
                        continue;
                    };
                    let name = said("name");
                    let known = said("resource_id") == resource
                        || names.contains(&name.to_lowercase().as_str());
                    if known && has_effect(package) {
                        let knob = if enters {
                            let seconds = over.get() as f64 / concat_doc::TICKS_PER_SECOND as f64;
                            ("duration", Animated::fixed(Some(seconds)))
                        } else {
                            let keys = vec![
                                Key::linear(Tick::new(len.get() - over.get()), 0.0),
                                Key::linear(Tick::new(len.get()), 100.0),
                            ];
                            ("progress", Animated { value: None, keys })
                        };
                        links.push((false, package, vec![knob]));
                        continue;
                    }
                    // Its own effect is not in this Concat, or it has
                    // none: the nearest built-in move, over the same time.
                    let nearest = if known { "fade" } else { nearest_move(name) };
                    note(&format!(
                        "CapCut's \"{name}\" animation, made the built-in {nearest}"
                    ));
                    let movement = Some(Move {
                        name: nearest.to_owned(),
                        len: over,
                    });
                    if enters {
                        item.picture.motion.enter = movement;
                    } else {
                        item.picture.motion.exit = movement;
                    }
                }
                let mut draft_doc = document.begin("Import", concat_doc::Origin(0));
                let Ok(id) = draft_doc.mint::<ItemId>() else {
                    continue;
                };
                for (sound, package, knobs) in links {
                    let Ok(link) = draft_doc.mint::<EffectId>() else {
                        continue;
                    };
                    let mut effect = Effect::new(link, package);
                    effect.params.extend(
                        knobs
                            .into_iter()
                            .map(|(key, value)| (key.to_owned(), value)),
                    );
                    if sound {
                        item.filters.push(Entry::Known(effect));
                    } else {
                        item.effects.push(Entry::Known(effect));
                    }
                }
                if draft_doc.items.insert(id, item).is_err() {
                    continue;
                }
                match draft_doc.commit() {
                    Ok(commit) => document = commit.into_document(),
                    Err(_) => note("clips that do not fit where CapCut had them"),
                }
            }
            if let Some(look) = look {
                let lane = Some(lane);
                made(&mut document, Command::PlaceCaptions { cues, look, lane })?;
            }
        }
    }
    Ok(Imported {
        document,
        name: draft.name.clone(),
        frame,
        notes,
    })
}

/// CapCut's drafts on this machine, where it keeps them: the folder holding
/// one folder a draft. `None` where there is none.
pub fn drafts_folder() -> Option<PathBuf> {
    let under = |base: Option<PathBuf>, tail: &str| base.map(|base| base.join(tail));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let candidates = [
        // The download from capcut.com, then the App Store's, which is
        // sandboxed into a container of its own.
        under(
            home.clone(),
            "Movies/CapCut/User Data/Projects/com.lveditor.draft",
        ),
        under(
            home,
            "Library/Containers/com.lemon.lvoverseas/Data/Movies/CapCut/User Data/Projects/com.lveditor.draft",
        ),
        under(
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            "CapCut/User Data/Projects/com.lveditor.draft",
        ),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|folder| folder.is_dir())
}

/// Whether `folder` is a CapCut draft.
pub fn is_draft(folder: &Path) -> bool {
    DRAFT_FILES.iter().any(|file| folder.join(file).is_file())
}

/// A JSON file of the draft's, or `None` when it is missing.
fn json(path: &Path) -> Option<Result<Value, String>> {
    let bytes = std::fs::read(path).ok()?;
    Some(serde_json::from_slice(&bytes).map_err(|_| {
        // Not JSON: CapCut encrypts the drafts of some of its builds and
        // every draft made from one of its templates.
        "this CapCut draft is encrypted by CapCut, and cannot be read by anything else; \
         a draft made in an older CapCut, or not from a template, can"
            .to_owned()
    }))
}

/// The edit in `folder`: its first draft file there.
fn edit_in(folder: &Path) -> Option<Result<Value, String>> {
    DRAFT_FILES.iter().find_map(|file| json(&folder.join(file)))
}

/// Reads the draft in `folder`: its name and every timeline it has, the
/// one CapCut opens first first.
pub fn read(folder: &Path) -> Result<Draft, String> {
    let main =
        edit_in(folder).ok_or_else(|| format!("{} is not a CapCut draft", folder.display()))??;
    let meta = json(&folder.join("draft_meta_info.json")).and_then(Result::ok);
    let name = meta
        .as_ref()
        .and_then(|meta| meta.get("draft_name"))
        .and_then(Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            folder
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "CapCut draft".to_owned());

    // A draft of several timelines lists them in `Timelines/project.json`,
    // each in a folder of its own; the draft's own file is the main one's.
    let mut timelines = Vec::new();
    let listed = json(&folder.join("Timelines").join("project.json")).and_then(Result::ok);
    if let Some(listed) = listed {
        let main_id = listed
            .get("main_timeline_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut entries: Vec<&Value> = listed
            .get("timelines")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|entry| entry.get("is_marked_delete").and_then(Value::as_bool) != Some(true))
            .collect();
        entries.sort_by_key(|entry| entry.get("id").and_then(Value::as_str) != Some(main_id));
        for entry in entries {
            let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
            let edit = if id == main_id {
                Some(Ok(main.clone()))
            } else {
                edit_in(&folder.join("Timelines").join(id))
            };
            if let Some(Ok(edit)) = edit {
                timelines.push(DraftTimeline {
                    name: entry
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    edit,
                });
            }
        }
    }
    if timelines.is_empty() {
        timelines.push(DraftTimeline {
            name: String::new(),
            edit: main,
        });
    }
    Ok(Draft {
        name,
        folder: folder.to_string_lossy().into_owned(),
        timelines,
    })
}

/// What an import made: the new project, and what of the draft did not
/// come across.
pub struct Import {
    /// The project, ready to open.
    pub project: ProjectInfo,
    /// One line for each kind of thing left out or changed.
    pub notes: Vec<String>,
}

/// Imports the CapCut draft in `folder` as a new project under `location`,
/// in a folder named after the draft - "Reel", then "Reel 2" if that is
/// taken - and writes its whole document there.
pub fn import(folder: &Path, location: &str) -> Result<Import, String> {
    let draft = read(folder)?;
    let imported = import_draft(
        &draft,
        &|package| concat_effects::Catalogue::builtin().get(package).is_some(),
        // Above all the file's colour, which the draft does not say.
        &|path| Some(crate::media::probe(path).ok()?.to_new_media()),
    )?;
    let base = imported.name.trim();
    let base = if base.is_empty() {
        "CapCut draft"
    } else {
        base
    };
    let name = (1..)
        .map(|number| {
            if number == 1 {
                base.to_owned()
            } else {
                format!("{base} {number}")
            }
        })
        .find(|name| {
            !Path::new(location)
                .join(projects::folder_name(name))
                .exists()
        })
        .expect("a free name");
    let frame = &imported.frame;
    let project = projects::create(
        location,
        &name,
        frame.width.get(),
        frame.height.get(),
        i64::from(frame.rate.num()),
        i64::from(frame.rate.den()),
        [0, 0, 0, 255],
    )?;
    concat_doc::save::save_document(
        &crate::session::document_path(Path::new(&project.path)),
        &imported.document,
    )
    .map_err(|error| format!("could not save the imported project: {error}"))?;
    log::info!(
        "capcut: imported {} as {} ({} timeline(s), {} media)",
        folder.display(),
        project.path,
        imported.document.sequences.len(),
        imported.document.media.len()
    );
    for note in &imported.notes {
        log::info!("capcut: not carried: {note}");
    }
    Ok(Import {
        project,
        notes: imported.notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every draft CapCut has on this machine imports, into a scratch
    /// folder, and opens. Ignored: it needs CapCut's drafts, and reads
    /// them where CapCut keeps them. `cargo test -p concat-host --lib
    /// capcut -- --ignored --nocapture`. With `CONCAT_CAPCUT_DRAFT` it is
    /// that one draft's folder alone, and with `CONCAT_CAPCUT_INTO` the
    /// projects are made in that folder and kept.
    #[test]
    #[ignore = "needs CapCut's drafts on this machine"]
    fn the_drafts_on_this_machine_import() {
        let folders: Vec<PathBuf> = match std::env::var_os("CONCAT_CAPCUT_DRAFT") {
            Some(draft) => vec![PathBuf::from(draft)],
            None => match drafts_folder() {
                Some(drafts) => std::fs::read_dir(&drafts)
                    .expect("the drafts")
                    .flatten()
                    .map(|entry| entry.path())
                    .collect(),
                None => {
                    eprintln!("no CapCut drafts here");
                    return;
                }
            },
        };
        let kept = std::env::var_os("CONCAT_CAPCUT_INTO").map(PathBuf::from);
        let location = kept.clone().unwrap_or_else(|| {
            std::env::temp_dir().join(format!("concat-capcut-{}", std::process::id()))
        });
        std::fs::create_dir_all(&location).expect("a folder for the projects");
        for folder in folders {
            if !is_draft(&folder) {
                continue;
            }
            match import(&folder, &location.to_string_lossy()) {
                Ok(import) => {
                    let session =
                        crate::session::Session::open_info(&import.project).expect("opens");
                    let document = session.document();
                    eprintln!(
                        "{} -> {}: {} timeline(s), {} clip(s), {} media, {} font(s)",
                        folder.display(),
                        import.project.path,
                        document.sequences.len(),
                        document.items.len(),
                        document.media.len(),
                        document.fonts.len(),
                    );
                    for (place, (lane, held)) in document.lanes.iter().enumerate() {
                        let on: Vec<&Item> = document
                            .items
                            .index()
                            .on_lane(lane)
                            .map(|(id, _, _)| &**document.items.get(id).expect("there"))
                            .collect();
                        let count = |what: &dyn Fn(&Item) -> bool| {
                            on.iter().filter(|item| what(item)).count()
                        };
                        let chains = |chain: &dyn Fn(&Item) -> Vec<&str>| {
                            let mut all: Vec<&str> =
                                on.iter().flat_map(|item| chain(item)).collect();
                            all.sort_unstable();
                            all.dedup();
                            all
                        };
                        eprintln!(
                            "  lane {place}{}: {} clip(s), {} title(s), {} sound-only, {} muted, \
                             effects {:?}, filters {:?}, moves {:?}",
                            if held.captions.is_some() {
                                " (captions)"
                            } else {
                                ""
                            },
                            on.len(),
                            count(&|item| matches!(item.content, Content::Title(_))),
                            count(&|item| matches!(&item.content,
                                Content::Media(cut) if cut.take == Take::Sound)),
                            count(&|item| item.sound.muted),
                            chains(&|item| packages(&item.effects)),
                            chains(&|item| packages(&item.filters)),
                            chains(&|item| {
                                let motion = &item.picture.motion;
                                [&motion.enter, &motion.exit]
                                    .into_iter()
                                    .flatten()
                                    .map(|movement| movement.name.as_str())
                                    .collect()
                            }),
                        );
                    }
                    for (_, item) in document.items.iter() {
                        let Content::Title(title) = &item.content else {
                            continue;
                        };
                        eprintln!(
                            "  title {:?}: size {:.4}, colour {:?}, outline {:?} {:.4}, \
                             outer {:?} {:.4}, copy {:?} ({:+.4}, {:+.4})",
                            title.content.lines().next().unwrap_or(""),
                            title.font_size,
                            title.color,
                            title.stroke_color,
                            title.stroke_width,
                            title.outer_stroke_color,
                            title.outer_stroke_width,
                            title.depth_color,
                            title.depth_x,
                            title.depth_y,
                        );
                    }
                    for note in &import.notes {
                        eprintln!("  not carried: {note}");
                    }
                }
                Err(error) => eprintln!("{}: {error}", folder.display()),
            }
        }
        if kept.is_none() {
            let _ = std::fs::remove_dir_all(&location);
        }
    }

    /// A draft of one video clip and one title imports as a timeline in
    /// the draft's frame, the clip on the main lane where CapCut had it.
    #[test]
    fn a_draft_of_a_clip_and_a_title_imports() {
        let edit = serde_json::json!({
            "canvas_config": {"width": 1080, "height": 1920},
            "fps": 30.0,
            "materials": {
                "videos": [{"id": "v1", "path": "/footage/a.mp4", "type": "video",
                            "duration": 10_000_000, "width": 1920, "height": 1080}],
                "texts": [{"id": "t1", "content": "{\"text\":\"Hello\"}"}]
            },
            "tracks": [
                {"type": "video", "segments": [{"material_id": "v1",
                    "target_timerange": {"start": 0, "duration": 4_000_000},
                    "source_timerange": {"start": 2_000_000, "duration": 4_000_000},
                    "speed": 1.0, "volume": 0.5}]},
                {"type": "text", "segments": [{"material_id": "t1",
                    "target_timerange": {"start": 1_000_000, "duration": 2_000_000}}]}
            ]
        });
        let draft = Draft {
            name: "Reel".to_owned(),
            folder: "/drafts/reel".to_owned(),
            timelines: vec![DraftTimeline {
                name: String::new(),
                edit,
            }],
        };
        let imported = import_draft(&draft, &|_| true, &|_| None).expect("imports");
        assert_eq!(imported.frame.width.get(), 1080);
        assert_eq!(imported.document.media.len(), 1);
        assert_eq!(imported.document.items.len(), 2);
        let sequence = imported.document.view.showing.expect("a timeline shows");
        let main = imported
            .document
            .lanes
            .index()
            .of(sequence)
            .next()
            .expect("a lane")
            .0;
        let (clip, start, _) = imported
            .document
            .items
            .index()
            .on_lane(main)
            .next()
            .expect("the clip is on the main lane");
        assert_eq!(start, Tick::ZERO);
        let clip = imported.document.items.get(clip).expect("there");
        assert_eq!(clip.sound.volume.value, 0.5);
        assert!(imported.document.items.iter().any(|(_, item)| matches!(
            &item.content,
            Content::Title(title) if title.content == "Hello"
        )));
    }

    /// A text as CapCut writes one: orange, right-aligned, in a font that
    /// is not there, with the colour and the width of an outline and of a
    /// plate whether it draws them or not, and the outline in its style
    /// when it is `outlined`.
    fn a_text(id: &str, words: &str, size: f64, flags: u64, outlined: bool) -> Value {
        let mut style = serde_json::json!({
            "fill": {"content": {"solid": {"color": [1.0, 0.5, 0.0]}}},
            "font": {"path": "/fonts/not-there.ttf"},
            "size": size
        });
        if outlined {
            style["strokes"] = serde_json::json!([{
                "content": {"solid": {"color": [0.0, 0.0, 1.0]}}, "width": 0.08
            }]);
        }
        let content = serde_json::json!({"text": words, "styles": [style]});
        serde_json::json!({
            "id": id, "content": content.to_string(), "check_flag": flags,
            "border_color": "#102030", "border_width": 0.08, "alignment": 2,
            "background_color": "#000000", "background_alpha": 1.0,
            "line_max_width": 0.82, "line_spacing": 0.02, "text_alpha": 1.0
        })
    }

    /// A draft of one timeline, 1080 by 1920.
    fn a_draft(materials: Value, tracks: Value) -> Draft {
        Draft {
            name: "Short".to_owned(),
            folder: "/drafts/short".to_owned(),
            timelines: vec![DraftTimeline {
                name: String::new(),
                edit: serde_json::json!({
                    "canvas_config": {"width": 1080, "height": 1920},
                    "fps": 30.0,
                    "materials": materials,
                    "tracks": tracks
                }),
            }],
        }
    }

    /// The item `text` becomes, alone in a draft, its segment placed by
    /// `clip`.
    fn a_lone_text(text: Value, clip: Value) -> Item {
        let draft = a_draft(
            serde_json::json!({"texts": [text]}),
            serde_json::json!([
                {"type": "video", "segments": []},
                {"type": "text", "segments": [{"material_id": "t",
                    "target_timerange": {"start": 0, "duration": 2_000_000},
                    "clip": clip}]}
            ]),
        );
        let imported = import_draft(&draft, &|_| true, &|_| None).expect("imports");
        on_lane(&imported.document, 1)[0].clone()
    }

    /// A talking-head short as CapCut writes one: a silenced cut with
    /// its sound cleaned, a second video shrunk to a speck for its sound,
    /// cleaned too, a title that sparkles in and splits out, a text with
    /// an animation Concat has no effect for, and two captions of a
    /// caption template.
    fn a_short() -> Draft {
        let text = a_text;
        let template = |id: &str, text: &str| {
            serde_json::json!({
                "id": id, "type": "text_template_subtitle",
                "text_info_resources": [{"text_material_id": text}]
            })
        };
        let placed = |y: f64, scale: f64| serde_json::json!({"scale": {"x": scale, "y": scale}, "transform": {"x": 0.0, "y": y}});
        let animation = |name: &str, kind: &str, resource: &str| {
            serde_json::json!({"name": name, "type": kind, "duration": 500_000,
                               "resource_id": resource})
        };
        a_draft(
            serde_json::json!({
                "videos": [
                    {"id": "v1", "path": "/footage/a.mov", "type": "video",
                     "duration": 60_000_000, "width": 1080, "height": 1920},
                    {"id": "v2", "path": "/footage/b.mov", "type": "video",
                     "duration": 60_000_000, "width": 1080, "height": 1920}
                ],
                "texts": [
                    text("t1", "A question", 15.0, 15, true),
                    text("t2", "two\nlines", 15.0, 7, false),
                    text("s1", "first words", 12.0, 47, false),
                    text("s2", "then more", 12.0, 47, false)
                ],
                "text_templates": [template("c1", "s1"), template("c2", "s2")],
                "material_animations": [
                    {"id": "a1", "animations": [
                        animation("Nieve ondeando", "in", "7314643432931070466"),
                        animation("Croma borroso", "out", "7675487045283745045")]},
                    {"id": "a2", "animations": [animation("Zoom in", "in", "1")]},
                    {"id": "a3", "animations": [animation("", "caption", "2")]}
                ],
                "realtime_denoises": [{"id": "d1", "is_denoise": true, "denoise_rate": 0.85}],
                "loudnesses": [{"id": "l1", "enable": true, "target_loudness": -23.0}],
                "vocal_beautifys": [{"id": "b1", "enable": true}]
            }),
            serde_json::json!([
                {"type": "video", "segments": [{"material_id": "v1",
                    "target_timerange": {"start": 0, "duration": 4_000_000},
                    "source_timerange": {"start": 1_000_000, "duration": 4_000_000},
                    "volume": 0.0, "last_nonzero_volume": 0.8, "clip": placed(0.0, 1.0),
                    "extra_material_refs": ["d1", "l1", "b1"]}]},
                {"type": "video", "segments": [{"material_id": "v2",
                    "target_timerange": {"start": 0, "duration": 4_000_000},
                    "source_timerange": {"start": 0, "duration": 4_000_000},
                    "volume": 1.0, "clip": placed(0.0, 0.01),
                    "extra_material_refs": ["d1", "l1", "b1"]}]},
                {"type": "text", "segments": [{"material_id": "t1",
                    "target_timerange": {"start": 0, "duration": 2_000_000},
                    "clip": placed(0.6, 0.5), "extra_material_refs": ["a1"]}]},
                {"type": "text", "segments": [{"material_id": "t2",
                    "target_timerange": {"start": 0, "duration": 2_000_000},
                    "clip": placed(-0.5, 1.0), "extra_material_refs": ["a2"]}]},
                {"type": "text", "segments": [
                    {"material_id": "c1", "clip": placed(-0.56, 1.0),
                     "target_timerange": {"start": 0, "duration": 1_000_000},
                     "extra_material_refs": ["a3"]},
                    {"material_id": "c2", "clip": placed(-0.56, 1.0),
                     "target_timerange": {"start": 1_000_000, "duration": 1_000_000},
                     "extra_material_refs": ["a3"]}]}
            ]),
        )
    }

    /// The item of a short on its `place`th lane from the bottom.
    fn on_lane(document: &Document<Model>, place: usize) -> Vec<&Item> {
        let sequence = document.view.showing.expect("a timeline shows");
        let (lane, _) = document
            .lanes
            .index()
            .of(sequence)
            .nth(place)
            .expect("a lane");
        document
            .items
            .index()
            .on_lane(lane)
            .map(|(id, _, _)| &**document.items.get(id).expect("there"))
            .collect()
    }

    fn packages(chain: &[Entry<Effect>]) -> Vec<&str> {
        concat_doc::model::ids::known(chain)
            .map(|effect| effect.package.as_str())
            .collect()
    }

    fn title(item: &Item) -> &Title {
        match &item.content {
            Content::Title(title) => title,
            other => panic!("not a title: {other:?}"),
        }
    }

    #[test]
    fn sound_cleaning_becomes_filters_of_a_clip_that_is_heard() {
        let imported = import_draft(&a_short(), &|_| true, &|_| None).expect("imports");
        let heard = on_lane(&imported.document, 1)[0];
        assert_eq!(
            packages(&heard.filters),
            ["concat.denoise", "concat.enhance-voice", "concat.loudness"]
        );
        let knob = |package: &str, key: &str| {
            concat_doc::model::ids::known(&heard.filters)
                .find(|filter| filter.package == package)
                .and_then(|filter| filter.params.get(key))
                .and_then(|param| param.value)
        };
        assert_eq!(knob("concat.denoise", "strength"), Some(85.0));
        assert_eq!(knob("concat.loudness", "target"), Some(-23.0));
        assert!(
            imported
                .notes
                .iter()
                .any(|note| note.contains("Enhance Voice")),
            "{:?}",
            imported.notes
        );
    }

    #[test]
    fn a_silenced_cut_is_muted_and_its_sound_is_not_cleaned() {
        let imported = import_draft(&a_short(), &|_| true, &|_| None).expect("imports");
        let cut = on_lane(&imported.document, 0)[0];
        assert!(cut.sound.muted);
        assert_eq!(cut.sound.volume.value, 0.8);
        assert!(cut.filters.is_empty(), "{:?}", packages(&cut.filters));
        assert!(
            imported
                .notes
                .iter()
                .any(|note| note.contains("silenced clips")),
            "{:?}",
            imported.notes
        );
    }

    #[test]
    fn a_clip_of_an_hlg_video_is_graded_as_capcut_renders_it() {
        let hlg = |_: &str| {
            Some(Media {
                color: ColorSpace::Hlg,
                kind: MediaKind::Video,
                ..Media::default()
            })
        };
        let imported = import_draft(&a_short(), &|_| true, &hlg).expect("imports");
        let cut = on_lane(&imported.document, 0)[0];
        assert_eq!(packages(&cut.effects), ["concat.adjust"]);
        assert!(cut.filters.is_empty(), "a grade is not a sound filter");
        let grade = concat_doc::model::ids::known(&cut.effects)
            .next()
            .expect("the grade");
        let knobs: Vec<(&str, Option<f64>)> = HLG_GRADE
            .1
            .iter()
            .map(|(key, _)| (*key, grade.params[*key].value))
            .collect();
        assert_eq!(
            knobs,
            [
                ("exposure", Some(-1.2)),
                ("shadows", Some(8.0)),
                ("blacks", Some(8.0)),
                ("saturation", Some(8.0))
            ]
        );
        // One that plays its sound alone has no picture to grade.
        assert!(on_lane(&imported.document, 1)[0].effects.is_empty());
        assert!(
            imported.notes.iter().any(|note| note.contains("HLG")),
            "{:?}",
            imported.notes
        );

        // Left as it is by a Concat without the effect, and when the
        // video is not HLG.
        let without = import_draft(&a_short(), &|_| false, &hlg).expect("imports");
        assert!(on_lane(&without.document, 0)[0].effects.is_empty());
        let sdr = import_draft(&a_short(), &|_| true, &|_| None).expect("imports");
        assert!(on_lane(&sdr.document, 0)[0].effects.is_empty());
        assert!(!sdr.notes.iter().any(|note| note.contains("HLG")));
    }

    /// CapCut lists a file once for every cut of it.
    #[test]
    fn a_file_listed_for_every_cut_is_read_once() {
        let video = |id: &str| {
            serde_json::json!({"id": id, "path": "/footage/a.mov", "type": "video",
                               "duration": 60_000_000, "width": 1080, "height": 1920})
        };
        let draft = a_draft(
            serde_json::json!({"videos": [video("v1"), video("v2")]}),
            serde_json::json!([]),
        );
        let asked = std::cell::Cell::new(0);
        let counting = |_: &str| {
            asked.set(asked.get() + 1);
            None
        };
        let imported = import_draft(&draft, &|_| true, &counting).expect("imports");
        assert_eq!(asked.get(), 1);
        assert_eq!(imported.document.media.len(), 1);
    }

    #[test]
    fn a_video_shrunk_to_a_speck_plays_its_sound_alone() {
        let imported = import_draft(&a_short(), &|_| true, &|_| None).expect("imports");
        let carrier = on_lane(&imported.document, 1)[0];
        assert!(
            matches!(&carrier.content, Content::Media(cut) if cut.take == Take::Sound),
            "{:?}",
            carrier.content
        );
        assert!(!carrier.sound.muted);
        assert_eq!(carrier.picture.scale.value, 1.0);
    }

    #[test]
    fn a_text_comes_with_its_look_and_its_place() {
        let imported = import_draft(&a_short(), &|_| true, &|_| None).expect("imports");
        let item = on_lane(&imported.document, 2)[0];
        let look = title(item);
        assert_eq!(look.content, "A question");
        assert_eq!(look.color, Color::rgb(255, 128, 0));
        // 15 units of a 300th of 1080 pixels, as a share of 1920, as much
        // bigger as CapCut draws it, at half the size as its segment is.
        let size = 0.028_125 * TITLE_SIZE_FIT * 0.5;
        assert!((look.font_size - size).abs() < 1e-9, "{}", look.font_size);
        // The outline its style lists, over the text's own.
        assert_eq!(look.stroke_color, Color::rgb(0, 0, 255));
        assert!((look.stroke_width - 0.08 * size).abs() < 1e-9);
        assert_eq!(look.plate, None);
        assert_eq!(look.max_width, 1.0);
        // One line stays centred on CapCut's place for it.
        assert_eq!(look.align, TextAlign::Center);
        // A font file that is not there leaves the family as it was.
        assert_eq!(look.font_family, Title::default().font_family);
        assert!(imported.document.fonts.is_empty());
        // CapCut's up is positive; a title's down is.
        assert_eq!(item.picture.offset_y.value, -0.3);
        assert_eq!(item.picture.offset_x.value, 0.0);
        // Its segment's scale went into its size.
        assert_eq!(item.picture.scale.value, 1.0);

        let plain = title(on_lane(&imported.document, 3)[0]);
        assert_eq!(plain.align, TextAlign::Right);
        assert_eq!(plain.stroke_width, 0.0, "its outline is switched off");
    }

    /// CapCut's watermark: the colour and the width of an outline and of
    /// a plate on the text, and bit 8 of its flags, with neither drawn.
    #[test]
    fn an_outline_the_style_does_not_list_is_not_drawn() {
        let mark = a_text("t", "@someone", 15.0, 15, false);
        let item = a_lone_text(mark, serde_json::json!(null));
        let look = title(&item);
        assert_eq!(look.stroke_width, 0.0);
        assert_eq!(look.plate, None);
        assert!(!look.shadow);

        // Bit 32 of the flags is no shadow either without one in the style.
        let flagged = a_text("t", "@someone", 15.0, 47, false);
        assert!(!title(&a_lone_text(flagged, serde_json::json!(null))).shadow);
        let mut shaded = a_text("t", "@someone", 15.0, 47, false);
        let mut content: Value =
            serde_json::from_str(shaded["content"].as_str().expect("its content")).expect("JSON");
        content["styles"][0]["shadows"] = serde_json::json!([{"distance": 8.0}]);
        shaded["content"] = content.to_string().into();
        assert!(title(&a_lone_text(shaded, serde_json::json!(null))).shadow);
    }

    /// A text whose width CapCut fixed has its long lines broken there:
    /// it keeps a box that wide to break them in, in the frame.
    #[test]
    fn a_text_of_a_fixed_width_keeps_its_box() {
        let words = "a line of many words that goes on and on with no break of its own ".repeat(3);
        let placed = |fixed: f64, alignment: i64, x: f64| {
            let mut text = a_text("t", words.trim(), 15.0, 15, true);
            text["fixed_width"] = fixed.into();
            text["alignment"] = alignment.into();
            a_lone_text(
                text,
                serde_json::json!({"scale": {"x": 0.3, "y": 0.3}, "transform": {"x": x, "y": 0.0}}),
            )
        };
        // Half the canvas wide, at three tenths the size as its segment is.
        let item = placed(375.0, 1, -0.4);
        let look = title(&item);
        assert!((look.max_width - 0.15).abs() < 1e-9, "{}", look.max_width);
        // The box, centred where CapCut had it, is all in the frame.
        let centre = 0.5 + item.picture.offset_x.value;
        assert!(centre - look.max_width / 2.0 >= 0.0 && centre + look.max_width / 2.0 <= 1.0);

        // Lines CapCut broke meet the side it aligned them to, half the
        // box from where CapCut centred it.
        let left = placed(375.0, 0, 0.0);
        assert_eq!(title(&left).align, TextAlign::Left);
        assert!((left.picture.offset_x.value + 0.075).abs() < 1e-9);

        // With no width fixed its lines have the whole frame.
        let free = placed(-1.0, 0, 0.0);
        assert_eq!(title(&free).max_width, 1.0);
        assert_eq!(title(&free).align, TextAlign::Center);
    }

    /// CapCut's size is of the canvas's width, on a canvas wider than tall
    /// too.
    #[test]
    fn a_size_is_of_the_width_of_the_canvas() {
        let wide = Frame::hd();
        assert_eq!((wide.width.get(), wide.height.get()), (1920, 1080));
        let (look, _) = text_title(&a_text("t", "words", 15.0, 15, true), &wide, 1.0);
        assert!((look.font_size - 15.0 * 1920.0 / 300.0 / 1080.0).abs() < 1e-9);
    }

    /// CapCut centres a text's box where its segment says, whichever
    /// side its lines meet; a title here is held by that side.
    #[test]
    fn lines_aligned_to_a_side_keep_the_edge_capcut_gave_them() {
        let placed = |alignment: i64| {
            let mut text = a_text("t", "one\nlonger line", 15.0, 7, false);
            text["alignment"] = alignment.into();
            let clip = serde_json::json!({
                "scale": {"x": 0.5, "y": 0.5}, "transform": {"x": 0.6, "y": 0.9}
            });
            a_lone_text(text, clip)
        };
        let (left, centred, right) = (placed(0), placed(1), placed(2));
        assert_eq!(title(&left).align, TextAlign::Left);
        assert_eq!(title(&right).align, TextAlign::Right);
        // The box's centre is 0.3 of the frame right of the frame's.
        assert_eq!(centred.picture.offset_x.value, 0.3);
        // A box as wide as the frame has its left edge at the frame's
        // left and its right at the frame's right, so the lines' edge is
        // the offset from there: as far left of CapCut's centre for the
        // one as right of it for the other, by half the widest line.
        let half = 0.8 - left.picture.offset_x.value;
        assert!(half > 0.01 && half < 0.2, "{half}");
        let edge = 1.0 + right.picture.offset_x.value;
        assert!((edge - (0.8 + half)).abs() < 1e-9, "{edge}");
        for item in [&left, &centred, &right] {
            assert_eq!(item.picture.scale.value, 1.0);
            assert_eq!(item.picture.offset_y.value, -0.45);
        }
    }

    #[test]
    fn known_animations_become_effects_and_the_rest_the_nearest_move() {
        let imported = import_draft(&a_short(), &|_| true, &|_| None).expect("imports");
        let item = on_lane(&imported.document, 2)[0];
        assert_eq!(
            packages(&item.effects),
            ["concat.sparkle-in", "concat.rgb-split-out"]
        );
        let effects: Vec<&Effect> = concat_doc::model::ids::known(&item.effects).collect();
        assert_eq!(effects[0].params["duration"].value, Some(0.5));
        let second = concat_doc::TICKS_PER_SECOND;
        let keys: Vec<(i64, f64)> = effects[1].params["progress"]
            .keys
            .iter()
            .map(|key| (key.at.get(), key.value))
            .collect();
        assert_eq!(keys, [(second * 3 / 2, 0.0), (second * 2, 100.0)]);
        assert_eq!(item.picture.motion, concat_doc::model::Motion::default());

        let other = on_lane(&imported.document, 3)[0];
        let enter = other.picture.motion.enter.as_ref().expect("an entrance");
        assert_eq!(enter.name, "zoom-in");
        assert_eq!(enter.len.get(), second / 2);
        assert!(other.effects.is_empty());
    }

    #[test]
    fn an_animation_whose_effect_is_not_here_fades_and_is_noted() {
        let imported = import_draft(&a_short(), &|_| false, &|_| None).expect("imports");
        let item = on_lane(&imported.document, 2)[0];
        assert!(item.effects.is_empty());
        let motion = &item.picture.motion;
        assert_eq!(motion.enter.as_ref().expect("an entrance").name, "fade");
        assert_eq!(motion.exit.as_ref().expect("an exit").name, "fade");
        assert!(
            imported
                .notes
                .iter()
                .any(|note| note.contains("Nieve ondeando")),
            "{:?}",
            imported.notes
        );
    }

    #[test]
    fn a_track_of_captions_becomes_a_caption_lane() {
        let imported = import_draft(&a_short(), &|_| true, &|_| None).expect("imports");
        let document = &imported.document;
        let captions = on_lane(document, 4);
        let words: Vec<&str> = captions
            .iter()
            .map(|item| title(item).content.as_str())
            .collect();
        assert_eq!(words, ["first words", "then more"]);
        let sequence = document.view.showing.expect("a timeline shows");
        let (lane, _) = document.lanes.index().of(sequence).nth(4).expect("a lane");
        let look = document
            .lanes
            .get(lane)
            .and_then(|lane| lane.captions.clone())
            .expect("a caption lane");
        assert_eq!(look.title.color, Color::WHITE);
        assert_eq!(look.title.stroke_color, Color::BLACK);
        assert!(look.title.stroke_width > 0.0);
        // As much bigger than its size reads as a title is.
        assert!((look.title.font_size - 0.0225 * TITLE_SIZE_FIT).abs() < 1e-9);
        assert!((look.offset_y - 0.28).abs() < 1e-9);
        assert_eq!(captions[0].picture.offset_y.value, look.offset_y);
        assert!(title(captions[0]).runs.is_empty());
        assert!(
            imported
                .notes
                .iter()
                .any(|note| note == "the word-by-word look of CapCut's caption templates"),
            "{:?}",
            imported.notes
        );
    }

    /// A new, empty folder of this test run's, for files a draft names.
    fn a_folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("concat-capcut-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).expect("a folder");
        folder
    }

    /// A caption template that lights each word as it is said: the draft
    /// has the words and not when each is spoken, so they come as lines
    /// and the note says how to get the highlight.
    #[test]
    fn a_word_highlight_template_is_noted_and_no_timings_are_made_up() {
        let folder = a_folder("keyword");
        let content = serde_json::json!({"caption_params": {"keyword_rich_text": "{}"}});
        std::fs::write(folder.join("content.json"), content.to_string()).expect("written");
        let mut draft = a_short();
        for template in draft.timelines[0].edit["materials"]["text_templates"]
            .as_array_mut()
            .expect("the templates")
        {
            template["path"] = folder.to_string_lossy().into_owned().into();
        }
        let imported = import_draft(&draft, &|_| true, &|_| None).expect("imports");
        let _ = std::fs::remove_dir_all(&folder);
        let captions = on_lane(&imported.document, 4);
        assert_eq!(captions.len(), 2);
        assert!(captions.iter().all(|item| {
            let title = title(item);
            title.runs.is_empty() && title.words.is_empty() && title.word_looks.is_none()
        }));
        assert!(
            imported
                .notes
                .iter()
                .any(|note| note.contains("a caption style that lights the spoken word")),
            "{:?}",
            imported.notes
        );
        assert!(
            !imported
                .notes
                .iter()
                .any(|note| note.contains("look of CapCut's caption templates"))
        );
    }

    /// A text that names the text effect in `folder`, at its size.
    fn a_text_of_an_effect(folder: &Path) -> Value {
        let mut text = a_text("t", "A question", 15.0, 15, false);
        let mut content: Value =
            serde_json::from_str(text["content"].as_str().expect("its content")).expect("JSON");
        content["styles"][0]["effectStyle"] =
            serde_json::json!({"id": "1", "path": folder.to_string_lossy()});
        text["content"] = content.to_string().into();
        text
    }

    /// What a draft of that one text, and the effect it names listed as
    /// CapCut lists it, imports as.
    fn with_an_effect(folder: &Path) -> Imported {
        let draft = a_draft(
            serde_json::json!({
                "texts": [a_text_of_an_effect(folder)],
                "effects": [{"id": "e", "type": "text_effect"}]
            }),
            serde_json::json!([
                {"type": "video", "segments": []},
                {"type": "text", "segments": [{"material_id": "t",
                    "target_timerange": {"start": 0, "duration": 2_000_000}}]}
            ]),
        );
        import_draft(&draft, &|_| true, &|_| None).expect("imports")
    }

    /// A text effect as CapCut keeps one: a white fill, a dark outline, a
    /// second outline of a texture, a hard shadow set off down and to the
    /// right, a soft one, and an outline switched off.
    #[test]
    fn a_text_effect_is_read_from_its_own_file() {
        let folder = a_folder("effect");
        // Two pixels of orange and two that cover nothing.
        let texture = std::fs::File::create(folder.join("rough.png")).expect("a file");
        let mut encoder = png::Encoder::new(texture, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("a header");
        let pixels = [
            [255, 160, 0, 255],
            [0, 0, 255, 0],
            [255, 160, 0, 255],
            [0; 4],
        ];
        writer
            .write_image_data(&pixels.concat())
            .expect("its pixels");
        drop(writer);
        let solid =
            |rgb: [f64; 3]| serde_json::json!({"render_type": "solid", "solid": {"color": rgb}});
        let effect = serde_json::json!({
            "fill": {"content": solid([1.0, 1.0, 1.0])},
            "strokes": [
                {"enable": false, "width": 0.5, "content": solid([1.0, 0.0, 0.0])},
                {"enable": true, "width": 0.04, "content": solid([0.0, 0.0, 0.2])},
                {"enable": true, "width": 0.07, "content": {
                    "render_type": "texture", "solid": {"color": [0.5, 0.5, 0.5]},
                    "texture": {"path": "rough.png"}}}
            ],
            "shadows": [
                {"enable": true, "distance": 5.0, "diffuse": 0.2, "angle": 0.0,
                 "content": solid([1.0, 0.0, 0.0])},
                {"enable": true, "distance": 0.0, "diffuse": 0.0, "angle": 0.0,
                 "content": solid([1.0, 0.0, 0.0])},
                {"enable": true, "distance": 10.0, "diffuse": 0.0, "angle": -30.0,
                 "content": solid([0.0, 0.0, 0.0])}
            ]
        });
        std::fs::write(folder.join("effectStyle.json"), effect.to_string()).expect("written");
        let imported = with_an_effect(&folder);
        let _ = std::fs::remove_dir_all(&folder);
        let item = on_lane(&imported.document, 1)[0];
        let look = title(item);
        let em = look.font_size;
        assert!((em - 0.028_125 * TITLE_SIZE_FIT).abs() < 1e-9, "{em}");
        // The effect's fill over the text's own orange.
        assert_eq!(look.color, Color::WHITE);
        assert_eq!(look.stroke_color, Color::rgb(0, 0, 51));
        assert!((look.stroke_width - 0.04 * EFFECT_FIT * em).abs() < 1e-9);
        // A texture is the mean colour of what its picture covers.
        assert_eq!(look.outer_stroke_color, Color::rgb(255, 160, 0));
        assert!((look.outer_stroke_width - 0.07 * EFFECT_OUTER_FIT * em).abs() < 1e-9);
        // A tenth of the em away as the effect reads, 30 degrees below
        // the right.
        let far = 0.1 * em;
        assert_eq!(look.depth_color, Color::BLACK);
        assert!(
            (look.depth_x - far * 0.75_f64.sqrt() * EFFECT_COPY_FIT.0).abs() < 1e-9,
            "{}",
            look.depth_x
        );
        assert!(
            (look.depth_y - far * 0.5 * EFFECT_COPY_FIT.1).abs() < 1e-9,
            "{}",
            look.depth_y
        );
        assert!(
            imported
                .notes
                .iter()
                .any(|note| note.contains("approximated")),
            "{:?}",
            imported.notes
        );
        assert!(!imported.notes.iter().any(|note| note == "CapCut's effects"));
    }

    /// The fit, on the numbers of the draft it was made on.
    #[test]
    fn the_fit_of_a_text_effect_is_the_one_measured() {
        let em = 0.0457;
        assert!((0.0407 * EFFECT_FIT * em - 0.0034).abs() < 2e-4);
        assert!((0.0666 * EFFECT_OUTER_FIT * em - 0.0135).abs() < 2e-4);
        let (far, angle) = (6.79 / 100.0 * em, 19.2_f64.to_radians());
        assert!((far * angle.cos() * EFFECT_COPY_FIT.0 - 0.0045).abs() < 1e-4);
        assert!((far * angle.sin() * EFFECT_COPY_FIT.1 - 0.0032).abs() < 1e-4);
    }

    /// Some effects say how soft a shadow is under `feather`, and a layer
    /// that is nearly clear is no solid copy: the copy is the first shadow
    /// that is neither, here one straight down.
    #[test]
    fn a_feathered_or_faint_shadow_is_not_the_offset_copy() {
        let folder = a_folder("feather");
        let black =
            serde_json::json!({"render_type": "solid", "solid": {"color": [0.0, 0.0, 0.0]}});
        let red = serde_json::json!({"render_type": "solid", "solid": {"color": [1.0, 0.0, 0.0]}});
        let effect = serde_json::json!({
            "strokes": [
                {"enable": true, "alpha": 0.05, "width": 0.5, "content": red},
                {"enable": true, "alpha": 1.0, "width": 0.04, "content": black}
            ],
            "shadows": [
                {"enable": true, "alpha": 1.0, "distance": 5.0, "feather": 0.3, "angle": 0.0,
                 "content": red},
                {"enable": true, "alpha": 0.05, "distance": 5.0, "feather": 0.0, "angle": 0.0,
                 "content": red},
                {"enable": true, "alpha": 1.0, "distance": 10.0, "feather": 0.0, "angle": -90.0,
                 "content": black}
            ]
        });
        std::fs::write(folder.join("effectStyle.json"), effect.to_string()).expect("written");
        let imported = with_an_effect(&folder);
        let _ = std::fs::remove_dir_all(&folder);
        let look = title(on_lane(&imported.document, 1)[0]);
        let em = look.font_size;
        assert_eq!(look.stroke_color, Color::BLACK);
        assert!((look.stroke_width - 0.04 * EFFECT_FIT * em).abs() < 1e-9);
        assert_eq!(look.depth_color, Color::BLACK);
        assert!(look.depth_x.abs() < 1e-9, "{}", look.depth_x);
        assert!(
            (look.depth_y - 0.1 * em * EFFECT_COPY_FIT.1).abs() < 1e-9,
            "{}",
            look.depth_y
        );
    }

    /// A picture whose header claims more pixels than are worth decoding
    /// is not read, and the texture goes by the colour beside it.
    #[test]
    fn a_texture_that_claims_to_be_huge_is_not_decoded() {
        let folder = a_folder("huge");
        let texture = std::fs::File::create(folder.join("huge.png")).expect("a file");
        let mut encoder = png::Encoder::new(texture, 100_000, 100_000);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("a header");
        writer
            .write_chunk(png::chunk::IDAT, &[0])
            .expect("a start of pixels");
        drop(writer);
        let content = serde_json::json!({
            "render_type": "texture", "solid": {"color": [0.0, 0.0, 1.0]},
            "texture": {"path": "huge.png"}});
        let color = paint_color(&content, &folder);
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(color, Some(Color::rgb(0, 0, 255)));
    }

    /// A caption's text effect is not read, as the captions get one fixed
    /// look, and it is said so.
    #[test]
    fn a_text_effect_of_a_caption_is_noted() {
        let mut draft = a_short();
        let named = |imported: &Imported| {
            imported
                .notes
                .iter()
                .any(|note| note == "the text effects of CapCut's captions")
        };
        let plain = import_draft(&draft, &|_| true, &|_| None).expect("imports");
        assert!(!named(&plain), "{:?}", plain.notes);
        let materials = &mut draft.timelines[0].edit["materials"];
        for text in materials["texts"].as_array_mut().expect("the texts") {
            if text["id"].as_str().is_some_and(|id| id.starts_with('s')) {
                let mut content: Value =
                    serde_json::from_str(text["content"].as_str().expect("its content"))
                        .expect("JSON");
                content["styles"][0]["effectStyle"] = serde_json::json!({"id": "1", "path": ""});
                text["content"] = content.to_string().into();
            }
        }
        materials["effects"] = serde_json::json!([{"id": "e", "type": "text_effect"}]);
        let imported = import_draft(&draft, &|_| true, &|_| None).expect("imports");
        assert!(named(&imported), "{:?}", imported.notes);
        assert!(!imported.notes.iter().any(|note| note == "CapCut's effects"));
    }

    /// An effect whose file CapCut has not kept leaves the text as it
    /// comes without one, and is noted.
    #[test]
    fn a_text_effect_that_is_not_there_changes_nothing() {
        let folder = a_folder("no-effect");
        let imported = with_an_effect(&folder);
        let _ = std::fs::remove_dir_all(&folder);
        let look = title(on_lane(&imported.document, 1)[0]);
        let plain = a_lone_text(a_text("t", "A question", 15.0, 15, false), Value::Null);
        assert_eq!(look, title(&plain));
        assert_eq!(look.outer_stroke_width, 0.0);
        assert_eq!((look.depth_x, look.depth_y), (0.0, 0.0));
        assert!(
            imported
                .notes
                .iter()
                .any(|note| note.contains("not on this machine")),
            "{:?}",
            imported.notes
        );
    }

    #[test]
    fn every_nearest_move_is_one_concat_has() {
        for name in [
            "Zoom out",
            "Acercar",
            "Slide left",
            "Derecha",
            "Arriba",
            "Abajo",
            "Bounce",
            "Girar",
            "Flip",
            "Swing",
            "Nieve",
        ] {
            let nearest = nearest_move(name);
            assert!(
                concat_core::motion::Move::parse(nearest).is_some(),
                "{name} became {nearest}"
            );
        }
        assert_eq!(nearest_move("Desvanecer"), "fade");
    }

    #[test]
    fn a_folder_without_a_draft_is_said_to_be_one() {
        let error = read(Path::new("/nonexistent/folder")).expect_err("refused");
        assert!(error.contains("not a CapCut draft"), "{error}");
    }
}
