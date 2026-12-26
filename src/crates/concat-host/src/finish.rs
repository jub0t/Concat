// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! A title's finish as text: how the API, a text preset's file and the
//! kept look for new titles all write a [`Finish`], colours as
//! `#rrggbb[aa]`. One spelling, so a look copied out of a project's API is
//! a preset's as it stands. And the same finish in the painter's terms.

use concat_doc::model::{
    BlendStop, Color, Finish, PlateCut, TextBlend, TextDepth, TextOutline, TextShadow,
};
use serde::{Deserialize, Serialize};

/// What a title's letters wear beyond one colour, one outline and the
/// plain shadow. Lengths are multiples of the title's size.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct FinishForm {
    /// The fill as a blend of colours.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blend: Option<BlendForm>,
    /// Colours the letters take in turn, instead of the fill or the blend.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<String>,
    /// The turns go word by word rather than letter by letter.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub turn_words: bool,
    /// The letters are open: outlines alone, no fill.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hollow: bool,
    /// Outlines past the title's own, from the inside out.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub outlines: Vec<OutlineForm>,
    /// Shadows and glows, the furthest back first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shadows: Vec<ShadowForm>,
    /// Sides, as if the letters were cut from something thick.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<DepthForm>,
    /// How the plate behind the words is cut, where there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plate: Option<PlateForm>,
}

/// A fill that runs through colours.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlendForm {
    /// The colours, in order.
    pub colors: Vec<String>,
    /// Where each stands, 0 to 1 in order; spread evenly when left out. Two
    /// at one place are a hard edge.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub at: Vec<f64>,
    /// Which way it runs, in degrees: 0 left to right, 90 down.
    #[serde(default = "down")]
    pub angle: f64,
    /// Over the whole block rather than each line by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
}

/// One outline.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutlineForm {
    /// Its colour.
    pub color: String,
    /// How far it reaches past what is inside it.
    pub width: f64,
}

/// One shadow, or a glow when it has no distance.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShadowForm {
    /// Its colour; the alpha is its strength.
    pub color: String,
    /// Which way it falls, in degrees: 90 straight down.
    #[serde(default = "down")]
    pub angle: f64,
    /// How far it falls.
    #[serde(default)]
    pub distance: f64,
    /// How soft it is.
    #[serde(default)]
    pub blur: f64,
    /// How much fatter than the letters it is.
    #[serde(default)]
    pub spread: f64,
}

/// The letters' sides.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DepthForm {
    /// Their colour.
    pub color: String,
    /// Which way they run back, in degrees: 90 straight down.
    #[serde(default = "down")]
    pub angle: f64,
    /// How far back.
    pub distance: f64,
}

/// How a plate is cut.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PlateForm {
    /// One for each line, as wide as its words, rather than one block.
    pub by_line: bool,
    /// How far its sides lean, as a share of its height, -2 to 2.
    pub slant: f64,
    /// How far down its line it starts, 0 to 0.95.
    pub top: f64,
    /// An edge round it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
    /// The edge's thickness.
    pub edge_width: f64,
}

fn down() -> f64 {
    90.0
}

fn hex(color: Color) -> String {
    concat_export::rgba::to_hex([color.r, color.g, color.b, color.a])
}

fn colour(text: &str) -> Result<Color, String> {
    let [r, g, b, a] =
        concat_export::rgba::parse_hex(text).ok_or_else(|| format!("{text:?} is no colour"))?;
    Ok(Color { r, g, b, a })
}

/// Where `count` colours stand when nothing says: evenly, end to end.
fn even(index: usize, count: usize) -> f64 {
    index as f64 / count.saturating_sub(1).max(1) as f64
}

impl FinishForm {
    /// The text of a finish.
    pub fn of(finish: &Finish) -> FinishForm {
        FinishForm {
            blend: finish.blend.as_ref().map(|blend| BlendForm {
                colors: blend.stops.iter().map(|stop| hex(stop.color)).collect(),
                at: blend.stops.iter().map(|stop| stop.at).collect(),
                angle: blend.angle,
                whole: blend.whole,
            }),
            turns: finish.turns.iter().copied().map(hex).collect(),
            turn_words: finish.turn_words,
            hollow: finish.hollow,
            outlines: finish
                .outlines
                .iter()
                .map(|line| OutlineForm {
                    color: hex(line.color),
                    width: line.width,
                })
                .collect(),
            shadows: finish
                .shadows
                .iter()
                .map(|shadow| ShadowForm {
                    color: hex(shadow.color),
                    angle: shadow.angle,
                    distance: shadow.distance,
                    blur: shadow.blur,
                    spread: shadow.spread,
                })
                .collect(),
            depth: finish.depth.map(|depth| DepthForm {
                color: hex(depth.color),
                angle: depth.angle,
                distance: depth.distance,
            }),
            plate: finish.plate.map(|plate| PlateForm {
                by_line: plate.by_line,
                slant: plate.slant,
                top: plate.top,
                edge: plate.edge.map(hex),
                edge_width: plate.edge_width,
            }),
        }
    }

    /// The finish it writes; an error for a colour that is none, or places
    /// that do not match a blend's colours. Its numbers are the document's
    /// to check, as every field of a title is.
    pub fn doc(&self) -> Result<Finish, String> {
        let blend = match &self.blend {
            None => None,
            Some(blend) => {
                if !blend.at.is_empty() && blend.at.len() != blend.colors.len() {
                    return Err(format!(
                        "a blend of {} colours has {} places",
                        blend.colors.len(),
                        blend.at.len()
                    ));
                }
                let stops = blend
                    .colors
                    .iter()
                    .enumerate()
                    .map(|(index, text)| {
                        Ok(BlendStop {
                            at: blend
                                .at
                                .get(index)
                                .copied()
                                .unwrap_or_else(|| even(index, blend.colors.len())),
                            color: colour(text)?,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                Some(TextBlend {
                    stops,
                    angle: blend.angle,
                    whole: blend.whole,
                })
            }
        };
        Ok(Finish {
            blend,
            turns: self
                .turns
                .iter()
                .map(|text| colour(text))
                .collect::<Result<_, _>>()?,
            turn_words: self.turn_words,
            hollow: self.hollow,
            outlines: self
                .outlines
                .iter()
                .map(|line| {
                    Ok(TextOutline {
                        color: colour(&line.color)?,
                        width: line.width,
                    })
                })
                .collect::<Result<_, String>>()?,
            shadows: self
                .shadows
                .iter()
                .map(|shadow| {
                    Ok(TextShadow {
                        color: colour(&shadow.color)?,
                        angle: shadow.angle,
                        distance: shadow.distance,
                        blur: shadow.blur,
                        spread: shadow.spread,
                    })
                })
                .collect::<Result<_, String>>()?,
            depth: self
                .depth
                .as_ref()
                .map(|depth| {
                    Ok::<_, String>(TextDepth {
                        color: colour(&depth.color)?,
                        angle: depth.angle,
                        distance: depth.distance,
                    })
                })
                .transpose()?,
            plate: self
                .plate
                .as_ref()
                .map(|plate| {
                    Ok::<_, String>(PlateCut {
                        by_line: plate.by_line,
                        slant: plate.slant,
                        top: plate.top,
                        edge: plate.edge.as_deref().map(colour).transpose()?,
                        edge_width: plate.edge_width,
                    })
                })
                .transpose()?,
        })
    }
}

/// A finish in the painter's terms, field for field.
pub(crate) fn painted(finish: &Finish) -> concat_text::Finish {
    use concat_text::finish as to;
    let rgba = |color: Color| [color.r, color.g, color.b, color.a];
    to::Finish {
        blend: finish.blend.as_ref().map(|blend| to::Blend {
            stops: blend
                .stops
                .iter()
                .map(|stop| (stop.at, rgba(stop.color)))
                .collect(),
            angle: blend.angle,
            whole: blend.whole,
        }),
        turns: finish.turns.iter().copied().map(rgba).collect(),
        turn_words: finish.turn_words,
        hollow: finish.hollow,
        outlines: finish
            .outlines
            .iter()
            .map(|line| to::Outline {
                color: rgba(line.color),
                width: line.width,
            })
            .collect(),
        shadows: finish
            .shadows
            .iter()
            .map(|shadow| to::Shadow {
                color: rgba(shadow.color),
                angle: shadow.angle,
                distance: shadow.distance,
                blur: shadow.blur,
                spread: shadow.spread,
            })
            .collect(),
        depth: finish.depth.map(|depth| to::Depth {
            color: rgba(depth.color),
            angle: depth.angle,
            distance: depth.distance,
        }),
        plate: finish.plate.map(|plate| to::PlateCut {
            by_line: plate.by_line,
            slant: plate.slant,
            top: plate.top,
            edge: plate.edge.map(rgba),
            edge_width: plate.edge_width,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything a finish holds comes back from its text, and what was
    /// left out is written as nothing.
    #[test]
    fn a_finish_comes_back_from_its_text() {
        let form: FinishForm = serde_json::from_value(serde_json::json!({
            "blend": { "colors": ["#ff0000", "#00ff00", "#0000ff80"], "angle": 30.0 },
            "turns": ["#ffffff", "#000000"],
            "turnWords": true,
            "hollow": true,
            "outlines": [{ "color": "#112233", "width": 0.05 }],
            "shadows": [{ "color": "#44556677", "blur": 0.3, "spread": 0.02 }],
            "depth": { "color": "#010203", "distance": 0.2 },
            "plate": { "byLine": true, "slant": 0.2, "top": 0.5, "edge": "#ffffff", "edgeWidth": 0.03 }
        }))
        .expect("reads");
        let finish = form.doc().expect("a finish");
        let stops = &finish.blend.as_ref().expect("a blend").stops;
        assert_eq!(
            stops.iter().map(|stop| stop.at).collect::<Vec<_>>(),
            [0.0, 0.5, 1.0],
            "spread evenly"
        );
        assert_eq!(finish.shadows[0].angle, 90.0);
        assert_eq!(FinishForm::of(&finish).doc().expect("again"), finish);
        assert_eq!(
            serde_json::to_value(FinishForm::default()).expect("writes"),
            serde_json::json!({})
        );
    }

    /// A finish that does not read says why, rather than losing a part.
    #[test]
    fn a_finish_that_is_wrong_says_so() {
        let read = |value| serde_json::from_value::<FinishForm>(value);
        let places = read(serde_json::json!({
            "blend": { "colors": ["#ff0000", "#00ff00"], "at": [0.0] }
        }))
        .expect("reads");
        assert!(places.doc().unwrap_err().contains("places"));
        let colour = read(serde_json::json!({ "turns": ["red"] })).expect("reads");
        assert!(colour.doc().unwrap_err().contains("no colour"));
        assert!(read(serde_json::json!({ "glow": 1 })).is_err());
    }
}
