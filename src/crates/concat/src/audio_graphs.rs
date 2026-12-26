// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! The audio cards' graphs, from the same rows as their controls.

use std::fmt::Write;

use concat_media::audio::MIX_RATE;
use slint::{Model, ModelExt, ModelRc, SharedString};

use crate::ui::{AppliedParamData, CompressorSettings};

/// Only lay out this link's controls. A hidden row in the stack would
/// still leave a gap for every knob on every other link.
pub fn for_entry(params: ModelRc<AppliedParamData>, entry: i32) -> ModelRc<AppliedParamData> {
    ModelRc::new(params.filter(move |p| p.entry == entry))
}

// Track both edits to the rows and changes to the chain's order.
fn controls(params: &ModelRc<AppliedParamData>) -> impl Iterator<Item = AppliedParamData> {
    params.model_tracker().track_row_count_changes();
    (0..params.row_count()).filter_map(|i| params.row_data_tracked(i))
}

/// Attack and release affect how quickly the signal reaches this curve.
pub fn compressor(params: ModelRc<AppliedParamData>) -> CompressorSettings {
    let mut settings = CompressorSettings {
        threshold: 0.0,
        ratio: 1.0,
        makeup: 0.0,
    };
    for p in controls(&params) {
        match p.key.as_str() {
            "threshold" => settings.threshold = p.value,
            "ratio" => settings.ratio = p.value,
            "makeup" => settings.makeup = p.value,
            _ => {}
        }
    }
    settings
}

// FFmpeg's two-pole filters use the bilinear transform. In this frequency
// coordinate their magnitudes have the simple analogue form, even near Nyquist.
fn warped(hz: f64) -> f64 {
    (std::f64::consts::PI * hz / f64::from(MIX_RATE)).tan()
}

/// SVG in a 1 by 36 box, 20 Hz to 20 kHz, +12 to -24 dB.
pub fn equalizer(params: ModelRc<AppliedParamData>, on: bool) -> SharedString {
    const FLAT: &str = "M0 12H1";
    if !on {
        return FLAT.into();
    }

    let (mut high, mut low, mut mid, mut gain) = (0.0, 0.0, 0.0, 0.0);
    let (mut high_order, mut low_order, mut q) = (2, 2, 1.0);
    for p in controls(&params) {
        let value = f64::from(p.value);
        match p.key.as_str() {
            "highpass" if p.value > p.min => high = warped(value),
            "lowpass" if p.value < p.max => low = 1.0 / warped(value),
            "high_slope" => high_order = value as i32 / 6,
            "low_slope" => low_order = value as i32 / 6,
            "q" => q = value,
            "mid" => mid = value,
            "gain" => gain = value,
            _ => {}
        }
    }
    if mid <= 0.0 || (high == 0.0 && low == 0.0 && gain == 0.0) {
        return FLAT.into();
    }

    // Keep the centre of a narrow bell on the curve even between ticks.
    // Only its neighbourhood needs the extra points on every drag.
    let mut positions: Vec<_> = (0..=180).map(|step| f64::from(step) / 180.0).collect();
    if gain != 0.0 && q > 1.0 {
        let centre = (mid / 20.0).log(1000.0);
        positions.extend((-48..=48).map(|i| centre + f64::from(i) / 1440.0));
        positions.sort_unstable_by(f64::total_cmp);
        positions.dedup();
    }

    let mid = warped(mid);
    let amplitude = 10_f64.powf(gain / 20.0);
    let mut path = String::with_capacity(positions.len() * 16);
    for x in positions {
        let f = warped(20.0 * 1000_f64.powf(x));
        // Squared magnitudes of the bell and both Butterworth cuts.
        // A dry cut contributes a factor of one.
        let offset = (q * (f / mid - mid / f)).powi(2);
        let bell = (offset + amplitude) / (offset + amplitude.recip());
        let power =
            bell / (1.0 + (high / f).powi(2 * high_order)) / (1.0 + (low * f).powi(2 * low_order));
        let db = 10.0 * power.log10();
        // Let cuts run past the plot edge. A line along the bottom
        // would suggest that attenuation stops at -24 dB.
        let y = 12.0 - db;
        let verb = if path.is_empty() { 'M' } else { 'L' };
        write!(path, "{verb}{x:.4} {y:.3}").unwrap();
    }
    path.into()
}
