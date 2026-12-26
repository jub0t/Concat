// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A title's look taken apart and put together again. A look is six parts
//! (its letters, their fill, outlines, shadows, depth and the plate) and
//! any of them can be had from another look: the fill of one with the
//! outlines of a second and the shadow of a third. Every shell that edits
//! titles mixes looks through here, so they mix alike.
//!
//! Outlines and shadows are each one stack here, nearest the letters
//! first, whichever of a title's fields hold them.

use concat_doc::model::{Color, Finish, TextOutline, TextShadow, Title};

/// One part of a look.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// The face, its weight and slant, the case, the spacing.
    Letters,
    /// One colour, a blend, colours in turn, or none.
    Fill,
    /// The stack of outlines.
    Outlines,
    /// The stack of shadows and glows.
    Shadows,
    /// The letters' sides.
    Depth,
    /// The plate behind the words, and how it is cut.
    Plate,
}

impl Part {
    /// Every part, in the order a panel lists them.
    pub const ALL: [Part; 6] = [
        Part::Letters,
        Part::Fill,
        Part::Outlines,
        Part::Shadows,
        Part::Depth,
        Part::Plate,
    ];
}

/// The plain shadow's place and softness, as the painter draws it.
pub const PLAIN_SHADOW: TextShadow = TextShadow {
    color: Color {
        r: 0,
        g: 0,
        b: 0,
        a: 150,
    },
    angle: 54.5,
    distance: 0.086,
    blur: 0.04,
    spread: 0.0,
};

/// The outlines of a title, nearest the letters first, in ems.
pub fn outlines(title: &Title) -> Vec<TextOutline> {
    let own = (title.stroke_width > 0.0).then(|| TextOutline {
        color: title.stroke_color,
        width: title.stroke_width / title.font_size.max(0.001),
    });
    let more = title.finish.iter().flat_map(|finish| &finish.outlines);
    own.into_iter().chain(more.copied()).collect()
}

/// Gives a title these outlines, nearest the letters first.
pub fn set_outlines(title: &mut Title, stack: &[TextOutline]) {
    // The first is the title's own: the one its styled words can recolour.
    title.stroke_width = stack
        .first()
        .map_or(0.0, |first| first.width * title.font_size);
    if let Some(first) = stack.first() {
        title.stroke_color = first.color;
    }
    let more = stack.get(1..).unwrap_or_default().to_vec();
    on_finish(title, |finish| finish.outlines = more);
}

/// The shadows and glows of a title, nearest the letters first.
pub fn shadows(title: &Title) -> Vec<TextShadow> {
    let more = title.finish.iter().flat_map(|finish| &finish.shadows);
    title
        .shadow
        .then_some(PLAIN_SHADOW)
        .into_iter()
        .chain(more.rev().copied())
        .collect()
}

/// Gives a title these shadows, nearest the letters first.
pub fn set_shadows(title: &mut Title, stack: &[TextShadow]) {
    title.shadow = stack.first() == Some(&PLAIN_SHADOW);
    let more = if title.shadow { &stack[1..] } else { stack };
    let more = more.iter().rev().copied().collect();
    on_finish(title, |finish| finish.shadows = more);
}

/// Changes a title's finish, which is there only while it says something.
pub fn on_finish(title: &mut Title, change: impl FnOnce(&mut Finish)) {
    let mut finish = title.finish.take().unwrap_or_default();
    change(&mut finish);
    title.finish = (*finish != Finish::default()).then_some(finish);
}

/// `onto` with one part of `from`, or with the whole of its look. The
/// words are its own, with when each is said and those styled apart; and
/// so are its size, its box and which edge it is held to: `from` is worn
/// at the size `onto` is.
pub fn take(onto: &Title, from: &Title, part: Option<Part>) -> Title {
    let mut from = from.clone();
    resize(&mut from, onto.font_size);
    let mut out = onto.clone();
    let parts: &[Part] = match &part {
        Some(part) => std::slice::from_ref(part),
        None => &Part::ALL,
    };
    let theirs = from.finish.as_deref().cloned().unwrap_or_default();
    for part in parts {
        match part {
            Part::Letters => {
                out.font_family.clone_from(&from.font_family);
                out.font_weight = from.font_weight;
                out.italic = from.italic;
                out.case = from.case.clone();
                out.tracking = from.tracking;
                out.line_height = from.line_height;
            }
            Part::Fill => {
                out.color = from.color;
                on_finish(&mut out, |finish| {
                    finish.blend.clone_from(&theirs.blend);
                    finish.turns.clone_from(&theirs.turns);
                    finish.turn_words = theirs.turn_words;
                    finish.hollow = theirs.hollow;
                });
                // Open letters are their outline: with none to be had
                // there would be nothing to see.
                if theirs.hollow && part_alone(parts) && outlines(&out).is_empty() {
                    set_outlines(&mut out, &outlines(&from));
                }
            }
            Part::Outlines => set_outlines(&mut out, &outlines(&from)),
            Part::Shadows => set_shadows(&mut out, &shadows(&from)),
            Part::Depth => on_finish(&mut out, |finish| finish.depth = theirs.depth),
            Part::Plate => {
                out.plate = from.plate;
                out.plate_radius = from.plate_radius;
                out.plate_padding_x = from.plate_padding_x;
                out.plate_padding_y = from.plate_padding_y;
                on_finish(&mut out, |finish| finish.plate = theirs.plate);
            }
        }
    }
    out
}

fn part_alone(parts: &[Part]) -> bool {
    parts.len() == 1
}

/// Gives a title another size, everything measured along with its letters -
/// the outline, the spacing, the plate - growing as they do: a look is the
/// same look small and large.
pub fn resize(title: &mut Title, size: f64) {
    let by = size / title.font_size.max(0.001);
    title.font_size = size;
    title.stroke_width = (title.stroke_width * by).min(0.15);
    title.tracking = (title.tracking * by).clamp(-0.05, 0.3);
    title.plate_radius = (title.plate_radius * by).min(0.2);
    title.plate_padding_x = (title.plate_padding_x * by).min(0.5);
    title.plate_padding_y = (title.plate_padding_y * by).min(0.5);
}

/// Every place a title keeps a colour, that is seen: a plate's, a fill's
/// where a blend or turns do not stand in for it.
fn each_colour(title: &mut Title, visit: &mut dyn FnMut(&mut Color)) {
    let filled = title
        .finish
        .as_ref()
        .is_none_or(|finish| !finish.hollow && finish.blend.is_none() && finish.turns.is_empty());
    if filled {
        visit(&mut title.color);
    }
    for run in &mut title.runs {
        run.color.iter_mut().for_each(&mut *visit);
        run.stroke_color.iter_mut().for_each(&mut *visit);
    }
    if let Some(finish) = title.finish.as_deref_mut()
        && !finish.hollow
    {
        finish.turns.iter_mut().for_each(&mut *visit);
        if let Some(blend) = &mut finish.blend {
            blend
                .stops
                .iter_mut()
                .for_each(|stop| visit(&mut stop.color));
        }
    }
    if title.stroke_width > 0.0 {
        visit(&mut title.stroke_color);
    }
    if let Some(finish) = title.finish.as_deref_mut() {
        finish
            .outlines
            .iter_mut()
            .for_each(|outline| visit(&mut outline.color));
        if let Some(depth) = &mut finish.depth {
            visit(&mut depth.color);
        }
        finish
            .shadows
            .iter_mut()
            .rev()
            .for_each(|shadow| visit(&mut shadow.color));
    }
    title.plate.iter_mut().for_each(&mut *visit);
    if let Some(cut) = title
        .finish
        .as_deref_mut()
        .and_then(|finish| finish.plate.as_mut())
    {
        cut.edge.iter_mut().for_each(&mut *visit);
    }
}

/// The same red, green and blue; how strong each is being its own.
fn alike(a: Color, b: Color) -> bool {
    (a.r, a.g, a.b) == (b.r, b.g, b.b)
}

/// Every colour a look shows, wherever it is, in one order for every state
/// of a look that differs in its colours alone.
pub fn places(title: &Title) -> Vec<Color> {
    let mut found = Vec::new();
    each_colour(&mut title.clone(), &mut |colour| found.push(*colour));
    found
}

/// The colours a look is made of, each once, the letters' own first.
pub fn colours(title: &Title) -> Vec<Color> {
    let mut found: Vec<Color> = Vec::new();
    each_colour(&mut title.clone(), &mut |colour| {
        if !found.iter().any(|held| alike(*held, *colour)) {
            found.push(Color { a: 255, ..*colour });
        }
    });
    found
}

/// Changes one of a look's colours wherever it is, each place keeping how
/// strong it was there.
pub fn recolour(title: &mut Title, from: Color, to: Color) {
    each_colour(title, &mut |colour| {
        if alike(*colour, from) {
            *colour = Color { a: colour.a, ..to };
        }
    });
}

/// How light a colour is to the eye, 0 to 1.
fn light(colour: Color) -> f64 {
    let part = |channel: u8| {
        let share = f64::from(channel) / 255.0;
        if share <= 0.04045 {
            share / 12.92
        } else {
            ((share + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * part(colour.r) + 0.7152 * part(colour.g) + 0.0722 * part(colour.b)
}

/// Whether the words of a look can be read over any picture: every colour
/// of the fill stands out from what touches it, three to one, and one with
/// nothing round it is not a dark one.
pub fn reads(title: &Title) -> bool {
    let finish = title.finish.as_deref().cloned().unwrap_or_default();
    let round = outlines(title)
        .first()
        .map(|outline| outline.color)
        .or(title.plate.filter(|plate| plate.a > 128));
    if finish.hollow {
        return outlines(title)
            .first()
            .is_some_and(|outline| light(outline.color) > 0.2);
    }
    let fill: Vec<Color> = if !finish.turns.is_empty() {
        finish.turns
    } else if let Some(blend) = finish.blend {
        blend.stops.iter().map(|stop| stop.color).collect()
    } else {
        vec![title.color]
    };
    let lights: Vec<f64> = fill.into_iter().map(light).collect();
    match round.map(light) {
        Some(round) => {
            // Of a blend's colours one may meet the edge's; not half.
            let apart = |own: &&f64| (own.max(round) + 0.05) / (own.min(round) + 0.05) >= 3.0;
            lights.iter().filter(apart).count() * 2 > lights.len()
        }
        None => lights.iter().sum::<f64>() / lights.len().max(1) as f64 > 0.2,
    }
}

/// How much colour a colour has: 0 for a grey, 255 at the most.
fn strength(colour: Color) -> u8 {
    let (r, g, b) = (colour.r, colour.g, colour.b);
    r.max(g).max(b) - r.min(g).min(b)
}

/// Outlines and shadows that came with another fill, in colours that go
/// with this one: the greys as they are, and the rest in shades of the
/// fill's strongest colour. A fill with none takes them as they come.
fn match_fill(title: &mut Title) {
    let finish = title.finish.as_deref();
    let blend = finish.and_then(|finish| finish.blend.as_ref());
    let mut fill: Vec<Color> = finish.map_or_else(Vec::new, |finish| finish.turns.clone());
    fill.extend(
        blend
            .iter()
            .flat_map(|blend| &blend.stops)
            .map(|stop| stop.color),
    );
    if fill.is_empty() {
        fill.push(title.color);
    }
    let Some(main) = fill.into_iter().max_by_key(|colour| strength(*colour)) else {
        return;
    };
    if strength(main) < 60 {
        return;
    }
    let toward = |end: u16, share: u16| {
        let part = |channel: u8| ((u16::from(channel) * (100 - share) + end * share) / 100) as u8;
        Color::rgb(part(main.r), part(main.g), part(main.b))
    };
    let (dark, pale) = (toward(0, 70), toward(255, 80));
    let mut stack = outlines(title);
    for outline in stack.iter_mut().filter(|held| strength(held.color) > 60) {
        let shade = if light(outline.color) < light(main) {
            dark
        } else {
            pale
        };
        outline.color = Color {
            a: outline.color.a,
            ..shade
        };
    }
    set_outlines(title, &stack);
    let mut stack = shadows(title);
    for shadow in stack.iter_mut().filter(|held| strength(held.color) > 60) {
        // One that falls is a shade; a glow is the colour itself.
        let shade = if shadow.distance > 0.0 { dark } else { main };
        shadow.color = Color {
            a: shadow.color.a,
            ..shade
        };
    }
    set_shadows(title, &stack);
}

/// Numbers drawn one after another from a seed: enough for dealing looks.
struct Draw(u64);

impl Draw {
    fn below(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % count.max(1) as u64) as usize
    }

    fn one<'a>(&mut self, of: &[&'a Title]) -> Option<&'a Title> {
        (!of.is_empty()).then(|| of[self.below(of.len())])
    }
}

/// `onto` dealt a new look out of the parts of `looks`: another of one
/// part, or a mix of all but the letters, whose face the person chose. A
/// mix is dealt again until its words can be read, and wears at most two
/// of the louder parts, so that it looks made and not thrown together.
pub fn shuffle(onto: &Title, looks: &[&Title], part: Option<Part>, seed: u64) -> Title {
    let mut draw = Draw(seed);
    let with = |test: &dyn Fn(&Title) -> bool| -> Vec<&Title> {
        looks.iter().copied().filter(|look| test(look)).collect()
    };
    let deep = with(&|look| look.finish.as_ref().is_some_and(|f| f.depth.is_some()));
    let plated = with(&|look| look.plate.is_some());
    let bare = with(&|look| look.plate.is_none());
    let mut out = onto.clone();
    for _ in 0..60 {
        out = onto.clone();
        match part {
            Some(part) => {
                let of = match part {
                    Part::Depth => &deep,
                    Part::Plate => &plated,
                    Part::Letters | Part::Fill | Part::Outlines | Part::Shadows => &bare,
                };
                let Some(from) = draw.one(of) else {
                    return out;
                };
                out = take(&out, from, Some(part));
            }
            None => {
                let on_plate = draw.below(6) == 0;
                let deal = if on_plate { &plated } else { &bare };
                let Some(from) = draw.one(deal) else {
                    return out;
                };
                for part in [Part::Fill, Part::Outlines, Part::Plate, Part::Depth] {
                    out = take(&out, from, Some(part));
                }
                let deepened = !on_plate && draw.below(4) == 0;
                if let Some(from) = deepened.then(|| draw.one(&deep)).flatten() {
                    out = take(&out, from, Some(Part::Depth));
                }
                if !on_plate
                    && draw.below(2) == 0
                    && let Some(from) = draw.one(&bare)
                {
                    out = take(&out, from, Some(Part::Outlines));
                    match_fill(&mut out);
                }
                let from = if deepened {
                    Some(from)
                } else {
                    draw.one(&bare)
                };
                if let Some(from) = from {
                    out = take(&out, from, Some(Part::Shadows));
                    if !deepened {
                        match_fill(&mut out);
                    }
                }
            }
        }
        if out != *onto && (part == Some(Part::Letters) || reads(&out)) {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_presets::samples::looks;

    fn mine() -> Title {
        Title {
            content: "Mine".to_owned(),
            font_size: 0.05,
            max_width: 0.4,
            ..Title::default()
        }
    }

    /// Read off a look and given back, a stack is the same stack.
    #[test]
    fn a_stack_reads_back_as_it_was_given() {
        for preset in looks() {
            let mut title = preset.style.clone();
            let (outline, shadow) = (outlines(&title), shadows(&title));
            set_outlines(&mut title, &outline);
            set_shadows(&mut title, &shadow);
            for (one, two) in outlines(&title).iter().zip(&outline) {
                assert!((one.width - two.width).abs() < 1e-9 && one.color == two.color);
            }
            assert_eq!(outlines(&title).len(), outline.len(), "{}", preset.id);
            assert_eq!(shadows(&title), shadow, "{}", preset.id);
        }
    }

    /// Parts taken one at a time come to the look taken whole, and the
    /// words, the size and the box stay.
    #[test]
    fn a_look_is_the_sum_of_its_parts() {
        for preset in looks() {
            let whole = take(&mine(), &preset.style, None);
            let mut parts = mine();
            for part in Part::ALL {
                parts = take(&parts, &preset.style, Some(part));
            }
            assert_eq!(parts, whole, "{}", preset.id);
            assert_eq!(
                (whole.content.as_str(), whole.font_size, whole.max_width),
                ("Mine", 0.05, 0.4)
            );
        }
    }

    #[test]
    fn a_colour_changes_wherever_it_is_and_nowhere_else() {
        let red = Color::rgb(255, 0, 0);
        let mut title = Title {
            color: red,
            plate: Some(Color { a: 100, ..red }),
            stroke_width: 0.01,
            stroke_color: Color::rgb(0, 0, 0),
            ..Title::default()
        };
        title.shadow = false;
        assert_eq!(colours(&title), vec![red, Color::rgb(0, 0, 0)]);
        recolour(&mut title, red, Color::rgb(0, 0, 255));
        assert_eq!(title.color, Color::rgb(0, 0, 255));
        assert_eq!(
            title.plate.map(|plate| (plate.b, plate.a)),
            Some((255, 100))
        );
        assert_eq!(title.stroke_color, Color::rgb(0, 0, 0));
    }

    /// Dealt from one seed a mix is one mix; from many, many looks, each
    /// readable, none in another face, and the document takes every one.
    #[test]
    fn a_shuffle_deals_many_looks_that_read() {
        let presets = looks();
        let looks: Vec<&Title> = presets.iter().map(|preset| &preset.style).collect();
        let onto = mine();
        let dealt: Vec<Title> = (0..200)
            .map(|seed| shuffle(&onto, &looks, None, seed))
            .collect();
        assert_eq!(dealt[7], shuffle(&onto, &looks, None, 7));
        let mut different: Vec<&Title> = Vec::new();
        for title in &dealt {
            assert!(reads(title));
            assert_eq!(title.font_family, onto.font_family);
            if !different.contains(&title) {
                different.push(title);
            }
        }
        assert!(
            different.len() > 5 * looks.len(),
            "{} different",
            different.len()
        );
        let fill = shuffle(&onto, &looks, Some(Part::Fill), 3);
        assert_eq!((outlines(&fill), fill.plate), (outlines(&onto), onto.plate));
    }
}
