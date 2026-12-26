// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Looks for the tests, which between them wear every kind of layer, as
//! preset files.

use super::{TextPreset, check, parse};

/// Each a `[style]` and what is under it.
const LOOKS: [&str; 10] = [
    r##"
    content = "DUSK"
    textCase = "upper"
    tracking = 0.05
    [style.finish]
    blend = { colors = ["#ffe08a", "#c2348b"], at = [0.2, 0.9], angle = 45, whole = true }
    depth = { color = "#4a145a", angle = 70, distance = 0.12 }
    shadows = [{ color = "#00000066", angle = 90, distance = 0.18, blur = 0.2 }]
    "##,
    r##"
    content = "one two"
    italic = true
    [style.finish]
    turns = ["#ff5d5d", "#5dd6ff"]
    turnWords = true
    outlines = [{ color = "#111113", width = 0.05 }, { color = "#ffffff", width = 0.05 }]
    "##,
    r##"
    content = "OPEN"
    [style.finish]
    hollow = true
    outlines = [{ color = "#ffffff", width = 0.03 }]
    "##,
    r##"
    content = "small\nBIG"
    color = "#111113"
    lineHeight = 1.4
    background = "#ffffff"
    backgroundPaddingX = 0.02
    backgroundRadius = 0.014
    [[style.runs]]
    start = 6
    end = 9
    fontScale = 2.4
    [style.finish]
    plate = { byLine = true }
    "##,
    r##"
    content = "Glow"
    color = "#fff3dd"
    [style.finish]
    shadows = [{ color = "#ff9a1f8c", blur = 1.0, spread = 0.07 }, { color = "#ff9a1fe6", blur = 0.32 }]
    "##,
    r##"
    content = "Block"
    color = "#5aa7ff"
    [style.finish]
    depth = { color = "#123d8a", angle = 60, distance = 0.12 }
    "##,
    r##"
    content = "Cut out"
    color = "#ffd400"
    strokeColor = "#111113"
    strokeWidth = 0.008
    "##,
    r##"
    content = "Soft"
    color = "#ffffff"
    shadow = true
    "##,
    r##"
    content = "Label"
    color = "#ffffff"
    background = "#c1121f"
    "##,
    r##"
    content = "Mint"
    [style.finish]
    blend = { colors = ["#d7fff1", "#3ddc97"] }
    outlines = [{ color = "#0f5132", width = 0.04 }]
    shadows = [{ color = "#0f5132", angle = 60, distance = 0.06 }]
    "##,
];

/// The looks, each read whole.
pub fn looks() -> Vec<TextPreset> {
    LOOKS
        .iter()
        .enumerate()
        .map(|(number, style)| {
            let text = format!("id = \"t.{number}\"\nname = \"Look {number}\"\n[style]{style}");
            check(&text).expect("it reads whole");
            parse(&text, None).expect("it reads")
        })
        .collect()
}
