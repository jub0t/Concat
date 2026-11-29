// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! Native transparent RGBA PNG renderers for Threads channel branding:
//! - Anti-reup Logo Watermark (image logo + TikTok / Fanpage / YouTube icons + optional diagonal watermark)
//! - Affiliate CTA Banner overlay
//! - Customizable Thank-You / Follow / Subscribe Outro End-Screen Card

use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Rect,
    Stroke, Transform,
};

use super::threads_card::{AvatarPixels, ThreadsCardTheme};
use super::{
    Align, Block, Error, Fonts, Rendered, TitleStyle, blur_within, encode_png, paint,
    push_rounded_rect,
};

/// Placement of the Logo Watermark inside the video frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogoPlacement {
    /// Upper-right safe zone.
    #[default]
    TopRight,
    /// Upper-left safe zone.
    TopLeft,
    /// Lower-right safe zone (inset away from TikTok right-edge buttons & bottom caption).
    BottomRight,
    /// Lower-left safe zone (above TikTok bottom caption bar).
    BottomLeft,
    /// Centered translucent anti-reup badge over the middle of the frame.
    CenterGhost,
    /// Centered at canvas origin `(0, 0)` so clip `OffsetX`/`OffsetY` keyframes glide it across corners.
    CenterAnchorForFloat,
}

/// Optional diagonal anti-reup watermark intensity rendered across the middle of the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WatermarkStyle {
    /// No center/diagonal watermark (cleanest picture).
    #[default]
    Off,
    /// Very faint translucent diagonal channel text (~10% alpha, unobtrusive).
    SubtleDiagonal,
    /// Clearer translucent diagonal channel text (~20% alpha, stronger anti-reup).
    StrongDiagonal,
}

/// Visual specification for the channel Logo / Anti-Reup Watermark overlay.
#[derive(Clone, Debug, PartialEq)]
pub struct LogoWatermarkSpec {
    /// Optional decoded logo photo/mark (straight RGBA8).
    pub logo_image: Option<AvatarPixels>,
    /// TikTok handle / channel name (empty omits TikTok badge).
    pub tiktok: String,
    /// Facebook Fanpage handle / name (empty omits Fanpage badge).
    pub fanpage: String,
    /// YouTube handle / channel name (empty omits YouTube badge).
    pub youtube: String,
    /// Corner, center ghost, or floating-anchor placement.
    pub placement: LogoPlacement,
    /// Badge size scale factor (`0.6..=1.6`).
    pub scale: f32,
    /// Optional diagonal anti-reup text watermark mode (default `Off`).
    pub watermark_style: WatermarkStyle,
}

/// Built-in stylized emblem icon drawn on the Intro card when no custom/channel logo image is used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IntroEmblem {
    /// Four-point glowing sparkle star.
    #[default]
    Sparkle,
    /// Rounded media play triangle.
    Play,
    /// Vibrant flame / trending badge.
    Flame,
    /// High-energy lightning bolt.
    Bolt,
}

/// Visual specification for the centered Intro opening card (`t = 0.0`).
#[derive(Clone, Debug, PartialEq)]
pub struct IntroCardSpec {
    /// Optional decoded Logo/Icon image (straight RGBA8). When `None`, draws `emblem`.
    pub logo_image: Option<AvatarPixels>,
    /// Built-in vector emblem shown when `logo_image` is `None`.
    pub emblem: IntroEmblem,
    /// Optional channel name or headline shown under the logo/icon.
    pub title: String,
    /// Card theme polarity (`Dark` or `Light`).
    pub theme: ThreadsCardTheme,
}

/// Visual specification for the customizable Thank-You / Subscribe Outro card.
#[derive(Clone, Debug, PartialEq)]
pub struct OutroCardSpec {
    /// Optional channel logo shown at the top of the Outro card.
    pub logo_image: Option<AvatarPixels>,
    /// Bold headline text (e.g. `"Cảm ơn bạn đã xem hết video!"`).
    pub title: String,
    /// Editable body / follow-subscribe call-to-action text.
    pub body: String,
    /// Highlight CTA button label (e.g. `"FOLLOW • THẢ TIM • SUBSCRIBE"`).
    pub cta: String,
    /// Show configured social handles below the CTA button.
    pub show_socials: bool,
    /// TikTok handle (shown if `show_socials` is true and non-empty).
    pub tiktok: String,
    /// Fanpage handle (shown if `show_socials` is true and non-empty).
    pub fanpage: String,
    /// YouTube handle (shown if `show_socials` is true and non-empty).
    pub youtube: String,
    /// Card theme polarity (`Dark` or `Light`).
    pub theme: ThreadsCardTheme,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SocialPlatform {
    TikTok,
    Fanpage,
    YouTube,
}

struct TextBlock {
    pixmap: Pixmap,
    block: Block,
}

impl TextBlock {
    fn width(&self) -> u32 {
        self.block.0
    }

    fn height(&self) -> u32 {
        self.block.1
    }

    fn paint_onto(&self, target: &mut Pixmap, dest_x: f32, dest_y: f32) {
        if self.block.0 == 0 || self.block.1 == 0 {
            return;
        }
        let cw = self.pixmap.width() as f32;
        let ch = self.pixmap.height() as f32;
        let block_left = cw * 0.5 + self.block.2 as f32 - self.block.0 as f32 * 0.5;
        let block_top = ch * 0.5 + self.block.3 as f32 - self.block.1 as f32 * 0.5;
        target.draw_pixmap(
            0,
            0,
            self.pixmap.as_ref(),
            &PixmapPaint::default(),
            Transform::from_translate(dest_x - block_left, dest_y - block_top),
            None,
        );
    }

    fn paint_rotated(&self, target: &mut Pixmap, cx: f32, cy: f32, angle_deg: f32) {
        if self.block.0 == 0 || self.block.1 == 0 {
            return;
        }
        let cw = self.pixmap.width() as f32;
        let ch = self.pixmap.height() as f32;
        let src_cx = cw * 0.5 + self.block.2 as f32;
        let src_cy = ch * 0.5 + self.block.3 as f32;
        let transform = Transform::from_translate(-src_cx, -src_cy)
            .post_rotate(angle_deg)
            .post_translate(cx, cy);
        target.draw_pixmap(
            0,
            0,
            self.pixmap.as_ref(),
            &PixmapPaint::default(),
            transform,
            None,
        );
    }
}

fn hex_rgba(color: Color) -> String {
    let u = color.to_color_u8();
    format!("#{:02x}{:02x}{:02x}{:02x}", u.red(), u.green(), u.blue(), u.alpha())
}

#[allow(clippy::too_many_arguments)]
fn render_text(
    fonts: &Fonts,
    text: &str,
    weight: f64,
    color: Color,
    em_px: f32,
    line_height: f64,
    max_width_px: f32,
    align: Align,
    shadow: bool,
) -> Result<TextBlock, Error> {
    let content = text.replace('\t', "  ");
    if content.trim().is_empty() {
        let pm = Pixmap::new(2, 2).ok_or(Error::Canvas(2, 2))?;
        return Ok(TextBlock {
            pixmap: pm,
            block: (0, 0, 0, 0),
        });
    }
    let max_w = max_width_px.max(32.0);
    let vw = ((max_w * 2.4).ceil() as u32).clamp(320, 4096);
    let vh = 2200u32;
    let style = TitleStyle {
        content,
        font_family: "Hanken Grotesk".to_owned(),
        font_size: (em_px as f64 / vh as f64).clamp(0.005, 0.5),
        font_weight: weight,
        italic: false,
        underline: false,
        strikethrough: false,
        color: hex_rgba(color),
        align,
        stroke_width: 0.0,
        stroke_color: "#00000000".to_owned(),
        shadow,
        background: String::new(),
        background_radius: 0.0,
        background_padding_x: 0.0,
        background_padding_y: 0.0,
        line_height,
        tracking: 0.0,
        max_width: (max_w as f64 / vw as f64).clamp(0.05, 0.9),
        max_height: 0.0,
        runs: Vec::new(),
    };
    let (pixmap, block, _) = paint(fonts, &style, vw, vh)?;
    Ok(TextBlock { pixmap, block })
}

fn collect_socials(tiktok: &str, fanpage: &str, youtube: &str) -> Vec<(SocialPlatform, String)> {
    let mut out = Vec::new();
    if !tiktok.trim().is_empty() {
        out.push((SocialPlatform::TikTok, tiktok.trim().to_owned()));
    }
    if !fanpage.trim().is_empty() {
        out.push((SocialPlatform::Fanpage, fanpage.trim().to_owned()));
    }
    if !youtube.trim().is_empty() {
        out.push((SocialPlatform::YouTube, youtube.trim().to_owned()));
    }
    out
}

/// Renders a full-frame transparent RGBA PNG channel Logo / Anti-Reup Watermark overlay.
pub fn render_logo_watermark(
    fonts: &Fonts,
    spec: &LogoWatermarkSpec,
    width: u32,
    height: u32,
) -> Result<Rendered, Error> {
    let w = width.max(2);
    let h = height.max(2);
    let wf = w as f32;
    let hf = h as f32;
    let min_side = wf.min(hf);
    let scale = if spec.scale.is_finite() {
        spec.scale.clamp(0.60, 1.60)
    } else {
        1.0
    };

    let mut canvas = Pixmap::new(w, h).ok_or(Error::Canvas(w, h))?;
    let socials = collect_socials(&spec.tiktok, &spec.fanpage, &spec.youtube);

    // 1. Optional faint diagonal anti-reup watermark tiled across the middle of the frame.
    if spec.watermark_style != WatermarkStyle::Off {
        let (light_alpha, shadow_alpha) = match spec.watermark_style {
            WatermarkStyle::Off => (0, 0),
            WatermarkStyle::SubtleDiagonal => (24, 16),
            WatermarkStyle::StrongDiagonal => (50, 34),
        };
        let wm_line = if !socials.is_empty() {
            socials
                .iter()
                .map(|(_, handle)| handle.as_str())
                .collect::<Vec<_>>()
                .join("   •   ")
        } else {
            "© ORIGINAL CHANNEL".to_owned()
        };
        let repeated = format!("{wm_line}      {wm_line}");
        let wm_em = (min_side * 0.036 * scale.clamp(0.8, 1.25)).clamp(18.0, 48.0);
        let wm_shadow = render_text(
            fonts,
            &repeated,
            700.0,
            Color::from_rgba8(0, 0, 0, shadow_alpha),
            wm_em,
            1.1,
            wf * 1.35,
            Align::Center,
            false,
        )?;
        let wm_light = render_text(
            fonts,
            &repeated,
            700.0,
            Color::from_rgba8(255, 255, 255, light_alpha),
            wm_em,
            1.1,
            wf * 1.35,
            Align::Center,
            false,
        )?;
        for &(nx, ny) in &[(0.48f32, 0.34f32), (0.52f32, 0.65f32)] {
            let cx = wf * nx;
            let cy = hf * ny;
            wm_shadow.paint_rotated(&mut canvas, cx + 2.0, cy + 2.0, -24.0);
            wm_light.paint_rotated(&mut canvas, cx, cy, -24.0);
        }
    }

    // 2. Main Logo + Social Channels frosted glass badge.
    let has_img = spec.logo_image.is_some();
    if !has_img && socials.is_empty() {
        let png = encode_png(&canvas)?;
        return Ok(Rendered {
            png,
            width: w,
            height: h,
            block_width: 0,
            block_height: 0,
            block_dx: 0,
            block_dy: 0,
            overscan: 1.0,
            words: Vec::new(),
        });
    }

    let em = (min_side * 0.025 * scale).clamp(13.0, 38.0);
    let icon_d = (em * 1.18).round().max(16.0);
    let icon_gap = (em * 0.42).round().max(6.0);
    let row_gap = (em * 0.36).round().max(5.0);
    let max_text_w = (wf * 0.48).max(160.0);

    let mut rows: Vec<(SocialPlatform, TextBlock)> = Vec::with_capacity(socials.len());
    for (plat, handle) in &socials {
        let tb = render_text(
            fonts,
            handle,
            600.0,
            Color::from_rgba8(248, 250, 252, 255),
            em,
            1.08,
            max_text_w,
            Align::Left,
            false,
        )?;
        rows.push((*plat, tb));
    }

    let text_col_w = rows
        .iter()
        .map(|(_, tb)| icon_d + icon_gap + tb.width() as f32)
        .fold(0.0f32, f32::max);
    let text_col_h = if rows.is_empty() {
        0.0
    } else {
        rows.iter()
            .map(|(_, tb)| (tb.height() as f32).max(icon_d))
            .sum::<f32>()
            + row_gap * (rows.len().saturating_sub(1) as f32)
    };

    let logo_d = if has_img {
        if rows.is_empty() {
            (min_side * 0.115 * scale).clamp(48.0, 200.0).round()
        } else {
            (min_side * 0.068 * scale)
                .max(text_col_h.min(min_side * 0.10 * scale))
                .clamp(38.0, 130.0)
                .round()
        }
    } else {
        0.0
    };

    let pad_x = if rows.is_empty() {
        (logo_d * 0.10).round().max(6.0)
    } else {
        (em * 0.72).round().max(12.0)
    };
    let pad_y = if rows.is_empty() {
        pad_x
    } else {
        (em * 0.50).round().max(9.0)
    };
    let img_text_gap = if has_img && !rows.is_empty() {
        (em * 0.55).round().max(9.0)
    } else {
        0.0
    };

    let content_w = logo_d + img_text_gap + text_col_w;
    let content_h = logo_d.max(text_col_h);
    let badge_w = (content_w + pad_x * 2.0).min(wf * 0.86);
    let badge_h = content_h + pad_y * 2.0;
    let radius = if rows.is_empty() && has_img {
        (badge_w.min(badge_h) * 0.5).max(12.0)
    } else {
        (em * 0.85).clamp(12.0, 26.0)
    };

    let portrait = h >= w;
    let margin_x = (wf * 0.045).round().max(18.0);
    let top_y = if portrait {
        (hf * 0.062).round()
    } else {
        (hf * 0.05).round()
    };
    let bottom_y = if portrait {
        // Keep well clear of TikTok / Reels bottom description + audio bar.
        (hf * 0.78 - badge_h).max(top_y)
    } else {
        (hf * 0.90 - badge_h).max(top_y)
    };
    let right_margin_bottom = if portrait {
        // Keep clear of TikTok right-side Like/Comment/Share button column.
        (wf * 0.15).round().max(margin_x)
    } else {
        margin_x
    };

    let (bx, by) = match spec.placement {
        LogoPlacement::TopLeft => (margin_x, top_y),
        LogoPlacement::TopRight => ((wf - badge_w - margin_x).max(margin_x), top_y),
        LogoPlacement::BottomLeft => (margin_x, bottom_y),
        LogoPlacement::BottomRight => ((wf - badge_w - right_margin_bottom).max(margin_x), bottom_y),
        LogoPlacement::CenterGhost | LogoPlacement::CenterAnchorForFloat => {
            (((wf - badge_w) * 0.5).round(), ((hf - badge_h) * 0.5).round())
        }
    };

    if let Some(rect) = Rect::from_xywh(bx, by, badge_w, badge_h) {
        let is_ghost = spec.placement == LogoPlacement::CenterGhost;
        let shadow_alpha = if is_ghost { 64 } else { 115 };
        let fill_color = if is_ghost {
            Color::from_rgba8(14, 16, 24, 108)
        } else {
            Color::from_rgba8(14, 16, 24, 182)
        };
        let border_color = Color::from_rgba8(255, 255, 255, if is_ghost { 42 } else { 60 });

        draw_soft_shadow(&mut canvas, rect, radius, Color::from_rgba8(0, 0, 0, shadow_alpha))?;
        draw_pill_surface(&mut canvas, rect, radius, fill_color, border_color, 1.5);

        let mut cur_x = bx + pad_x;
        if let Some(ref logo_px) = spec.logo_image {
            let ly = by + (badge_h - logo_d) * 0.5;
            draw_circular_image(
                &mut canvas,
                logo_px,
                cur_x,
                ly,
                logo_d,
                Color::from_rgba8(255, 255, 255, 90),
            )?;
            cur_x += logo_d + img_text_gap;
        }

        if !rows.is_empty() {
            let mut ry = by + (badge_h - text_col_h) * 0.5;
            for (plat, tb) in &rows {
                let row_h = (tb.height() as f32).max(icon_d);
                let iy = ry + (row_h - icon_d) * 0.5;
                draw_social_icon(&mut canvas, *plat, cur_x, iy, icon_d);
                let ty = ry + (row_h - tb.height() as f32) * 0.5;
                tb.paint_onto(&mut canvas, cur_x + icon_d + icon_gap, ty);
                ry += row_h + row_gap;
            }
        }
    }

    let png = encode_png(&canvas)?;
    Ok(Rendered {
        png,
        width: w,
        height: h,
        block_width: badge_w.round() as u32,
        block_height: badge_h.round() as u32,
        block_dx: ((bx + badge_w * 0.5) - wf * 0.5).round() as i32,
        block_dy: ((by + badge_h * 0.5) - hf * 0.5).round() as i32,
        overscan: 1.0,
        words: Vec::new(),
    })
}

/// Renders a lower-left shopping CTA pill banner overlaid on top of the Affiliate video.
pub fn render_affiliate_cta_overlay(
    fonts: &Fonts,
    cta_text: &str,
    width: u32,
    height: u32,
) -> Result<Rendered, Error> {
    let w = width.max(2);
    let h = height.max(2);
    let wf = w as f32;
    let hf = h as f32;
    let min_side = wf.min(hf);
    let mut canvas = Pixmap::new(w, h).ok_or(Error::Canvas(w, h))?;

    let trimmed = cta_text.trim();
    if trimmed.is_empty() {
        let png = encode_png(&canvas)?;
        return Ok(Rendered {
            png,
            width: w,
            height: h,
            block_width: 0,
            block_height: 0,
            block_dx: 0,
            block_dy: 0,
            overscan: 1.0,
            words: Vec::new(),
        });
    }

    let em = (min_side * 0.032).clamp(16.0, 38.0);
    let icon_d = (em * 1.45).round().max(24.0);
    let gap = (em * 0.55).round().max(10.0);
    let pad_x = (em * 0.80).round().max(14.0);
    let pad_y = (em * 0.52).round().max(10.0);
    let max_text_w = (wf * 0.68 - icon_d - gap - pad_x * 2.0).max(160.0);

    let tb = render_text(
        fonts,
        trimmed,
        700.0,
        Color::from_rgba8(255, 255, 255, 255),
        em,
        1.18,
        max_text_w,
        Align::Left,
        false,
    )?;

    let pill_w = (pad_x * 2.0 + icon_d + gap + tb.width() as f32).min(wf * 0.86);
    let pill_h = pad_y * 2.0 + (tb.height() as f32).max(icon_d);
    let radius = (pill_h * 0.28).clamp(14.0, 26.0);

    let bx = (wf * 0.05).round().max(20.0);
    let by = (hf * 0.78 - pill_h).max(hf * 0.12).round();

    if let Some(rect) = Rect::from_xywh(bx, by, pill_w, pill_h) {
        draw_soft_shadow(&mut canvas, rect, radius, Color::from_rgba8(0, 0, 0, 145))?;
        draw_pill_surface(
            &mut canvas,
            rect,
            radius,
            Color::from_rgba8(20, 20, 26, 232),
            Color::from_rgba8(255, 118, 36, 230),
            2.2,
        );

        let ix = bx + pad_x;
        let iy = by + (pill_h - icon_d) * 0.5;
        draw_shopping_bag_icon(&mut canvas, ix, iy, icon_d);

        let tx = ix + icon_d + gap;
        let ty = by + (pill_h - tb.height() as f32) * 0.5;
        tb.paint_onto(&mut canvas, tx, ty);
    }

    let png = encode_png(&canvas)?;
    Ok(Rendered {
        png,
        width: w,
        height: h,
        block_width: pill_w.round() as u32,
        block_height: pill_h.round() as u32,
        block_dx: ((bx + pill_w * 0.5) - wf * 0.5).round() as i32,
        block_dy: ((by + pill_h * 0.5) - hf * 0.5).round() as i32,
        overscan: 1.0,
        words: Vec::new(),
    })
}

/// Renders a centered vertical Intro opening card with Logo or vector Icon and optional title.
pub fn render_intro_card(
    fonts: &Fonts,
    spec: &IntroCardSpec,
    width: u32,
    height: u32,
) -> Result<Rendered, Error> {
    let w = width.max(2);
    let h = height.max(2);
    let wf = w as f32;
    let hf = h as f32;
    let min_side = wf.min(hf);
    let mut canvas = Pixmap::new(w, h).ok_or(Error::Canvas(w, h))?;

    let portrait = h >= w;
    let emblem_d = (min_side * if portrait { 0.30 } else { 0.32 })
        .clamp(72.0, 360.0)
        .round();
    let halo_r = emblem_d * 0.58;
    let title_em = (min_side * 0.056).clamp(16.0, 62.0);
    let max_title_w = (wf * 0.80).max(160.0);

    let (fg_primary, pill_bg, pill_border, shadow_col) = match spec.theme {
        ThreadsCardTheme::Dark => (
            Color::from_rgba8(248, 250, 252, 255),
            Color::from_rgba8(14, 16, 26, 224),
            Color::from_rgba8(255, 255, 255, 56),
            Color::from_rgba8(0, 0, 0, 155),
        ),
        ThreadsCardTheme::Light => (
            Color::from_rgba8(15, 23, 42, 255),
            Color::from_rgba8(255, 255, 255, 238),
            Color::from_rgba8(15, 23, 42, 34),
            Color::from_rgba8(15, 23, 42, 65),
        ),
    };

    let accent = match spec.emblem {
        IntroEmblem::Sparkle => Color::from_rgba8(124, 92, 255, 255),
        IntroEmblem::Play => Color::from_rgba8(254, 44, 85, 255),
        IntroEmblem::Flame => Color::from_rgba8(249, 115, 22, 255),
        IntroEmblem::Bolt => Color::from_rgba8(14, 165, 233, 255),
    };
    let glow = Color::from_rgba8(
        accent.to_color_u8().red(),
        accent.to_color_u8().green(),
        accent.to_color_u8().blue(),
        46,
    );
    let ring = Color::from_rgba8(
        accent.to_color_u8().red(),
        accent.to_color_u8().green(),
        accent.to_color_u8().blue(),
        215,
    );

    let title_block = if spec.title.trim().is_empty() {
        None
    } else {
        Some(render_text(
            fonts,
            spec.title.trim(),
            800.0,
            fg_primary,
            title_em,
            1.18,
            max_title_w,
            Align::Center,
            false,
        )?)
    };

    let gap = (emblem_d * 0.16).round().max(12.0);
    let pad_x = (title_em * 0.95).round().max(16.0);
    let pad_y = (title_em * 0.45).round().max(9.0);
    let pill_h = title_block
        .as_ref()
        .map(|tb| tb.height() as f32 + pad_y * 2.0)
        .unwrap_or(0.0);
    let total_h = emblem_d + if title_block.is_some() { gap + pill_h } else { 0.0 };

    let mid_x = wf * 0.5;
    let top_y = ((hf - total_h) * 0.5).round();
    let emblem_cy = top_y + emblem_d * 0.5;

    // Soft glowing outer aura + circular badge/logo.
    draw_circle_fill(&mut canvas, mid_x, emblem_cy, halo_r, glow);
    if let Some(badge_rect) = Rect::from_xywh(
        mid_x - emblem_d * 0.5,
        top_y,
        emblem_d,
        emblem_d,
    ) {
        draw_soft_shadow(&mut canvas, badge_rect, emblem_d * 0.5, shadow_col)?;
    }

    if let Some(ref logo_px) = spec.logo_image {
        draw_circular_image(
            &mut canvas,
            logo_px,
            mid_x - emblem_d * 0.5,
            top_y,
            emblem_d,
            ring,
        )?;
    } else {
        draw_circle_fill(&mut canvas, mid_x, emblem_cy, emblem_d * 0.5, accent);
        let ix = mid_x - emblem_d * 0.28;
        let iy = emblem_cy - emblem_d * 0.28;
        let is = emblem_d * 0.56;
        match spec.emblem {
            IntroEmblem::Sparkle => draw_sparkle_icon(&mut canvas, ix, iy, is, Color::WHITE),
            IntroEmblem::Play => draw_play_icon(&mut canvas, ix, iy, is, Color::WHITE),
            IntroEmblem::Flame => draw_flame_icon(&mut canvas, ix, iy, is, Color::WHITE),
            IntroEmblem::Bolt => draw_bolt_icon(&mut canvas, ix, iy, is, Color::WHITE),
        }
    }

    let mut block_w = emblem_d;
    if let Some(ref tb) = title_block {
        let pill_w = (tb.width() as f32 + pad_x * 2.0).min(wf * 0.88);
        block_w = block_w.max(pill_w);
        let px = (mid_x - pill_w * 0.5).round();
        let py = (top_y + emblem_d + gap).round();
        let radius = (pill_h * 0.42).clamp(12.0, 28.0);
        if let Some(rect) = Rect::from_xywh(px, py, pill_w, pill_h) {
            draw_soft_shadow(&mut canvas, rect, radius, shadow_col)?;
            draw_pill_surface(&mut canvas, rect, radius, pill_bg, pill_border, 1.5);
            tb.paint_onto(
                &mut canvas,
                mid_x - tb.width() as f32 * 0.5,
                py + (pill_h - tb.height() as f32) * 0.5,
            );
        }
    }

    let png = encode_png(&canvas)?;
    Ok(Rendered {
        png,
        width: w,
        height: h,
        block_width: block_w.round() as u32,
        block_height: total_h.round() as u32,
        block_dx: 0,
        block_dy: 0,
        overscan: 1.0,
        words: Vec::new(),
    })
}

fn draw_sparkle_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32, color: Color) {
    let cx = x + s * 0.5;
    let cy = y + s * 0.5;
    let r_out = s * 0.46;
    let r_in = s * 0.14;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - r_out);
    pb.quad_to(cx + r_in * 0.4, cy - r_in * 0.4, cx + r_out, cy);
    pb.quad_to(cx + r_in * 0.4, cy + r_in * 0.4, cx, cy + r_out);
    pb.quad_to(cx - r_in * 0.4, cy + r_in * 0.4, cx - r_out, cy);
    pb.quad_to(cx - r_in * 0.4, cy - r_in * 0.4, cx, cy - r_out);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
    draw_circle_fill(canvas, x + s * 0.80, y + s * 0.22, s * 0.06, color);
}

fn draw_play_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(x + s * 0.28, y + s * 0.16);
    pb.line_to(x + s * 0.82, y + s * 0.50);
    pb.line_to(x + s * 0.28, y + s * 0.84);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_flame_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(x + s * 0.52, y + s * 0.10);
    pb.cubic_to(
        x + s * 0.78,
        y + s * 0.34,
        x + s * 0.86,
        y + s * 0.58,
        x + s * 0.72,
        y + s * 0.78,
    );
    pb.cubic_to(
        x + s * 0.62,
        y + s * 0.92,
        x + s * 0.36,
        y + s * 0.92,
        x + s * 0.26,
        y + s * 0.76,
    );
    pb.cubic_to(
        x + s * 0.14,
        y + s * 0.58,
        x + s * 0.24,
        y + s * 0.36,
        x + s * 0.36,
        y + s * 0.26,
    );
    pb.cubic_to(
        x + s * 0.35,
        y + s * 0.38,
        x + s * 0.42,
        y + s * 0.42,
        x + s * 0.45,
        y + s * 0.34,
    );
    pb.cubic_to(
        x + s * 0.48,
        y + s * 0.24,
        x + s * 0.48,
        y + s * 0.16,
        x + s * 0.52,
        y + s * 0.10,
    );
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_bolt_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(x + s * 0.58, y + s * 0.08);
    pb.line_to(x + s * 0.22, y + s * 0.54);
    pb.line_to(x + s * 0.48, y + s * 0.54);
    pb.line_to(x + s * 0.40, y + s * 0.92);
    pb.line_to(x + s * 0.78, y + s * 0.44);
    pb.line_to(x + s * 0.52, y + s * 0.44);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

/// Renders a centered vertical Thank-You / Follow / Subscribe Outro End-Screen Card.
pub fn render_outro_card(
    fonts: &Fonts,
    spec: &OutroCardSpec,
    width: u32,
    height: u32,
) -> Result<Rendered, Error> {
    let w = width.max(2);
    let h = height.max(2);
    let wf = w as f32;
    let hf = h as f32;
    let mut canvas = Pixmap::new(w, h).ok_or(Error::Canvas(w, h))?;

    let portrait = h >= w;
    let card_w = if portrait {
        (wf * 0.88).clamp(300.0, (wf - 32.0).max(300.0))
    } else {
        (hf * 0.92).min(wf * 0.74).max(300.0)
    };
    let pad_x = (card_w * 0.075).round().max(22.0);
    let pad_y = (card_w * 0.080).round().max(26.0);
    let radius = (card_w * 0.044).clamp(18.0, 40.0);
    let inner_w = (card_w - 2.0 * pad_x).max(180.0);

    let (card_bg, card_border, shadow_col, fg_primary, fg_muted, chip_bg, chip_border) =
        match spec.theme {
            ThreadsCardTheme::Dark => (
                Color::from_rgba8(18, 20, 28, 244),
                Color::from_rgba8(255, 255, 255, 42),
                Color::from_rgba8(0, 0, 0, 165),
                Color::from_rgba8(248, 250, 252, 255),
                Color::from_rgba8(182, 190, 204, 255),
                Color::from_rgba8(255, 255, 255, 18),
                Color::from_rgba8(255, 255, 255, 34),
            ),
            ThreadsCardTheme::Light => (
                Color::from_rgba8(255, 255, 255, 250),
                Color::from_rgba8(15, 23, 42, 28),
                Color::from_rgba8(15, 23, 42, 54),
                Color::from_rgba8(15, 23, 42, 255),
                Color::from_rgba8(71, 85, 105, 255),
                Color::from_rgba8(15, 23, 42, 12),
                Color::from_rgba8(15, 23, 42, 24),
            ),
        };

    let emblem_d = (card_w * 0.145).clamp(56.0, 148.0).round();
    let title_em = (card_w * 0.056).clamp(20.0, 56.0);
    let body_em = (card_w * 0.036).clamp(15.0, 36.0);
    let cta_em = (card_w * 0.032).clamp(14.0, 32.0);
    let social_em = (card_w * 0.029).clamp(13.0, 28.0);

    let title_block = if spec.title.trim().is_empty() {
        None
    } else {
        Some(render_text(
            fonts,
            spec.title.trim(),
            800.0,
            fg_primary,
            title_em,
            1.22,
            inner_w,
            Align::Center,
            false,
        )?)
    };

    let body_block = if spec.body.trim().is_empty() {
        None
    } else {
        Some(render_text(
            fonts,
            spec.body.trim(),
            500.0,
            fg_muted,
            body_em,
            1.35,
            inner_w,
            Align::Center,
            false,
        )?)
    };

    let cta_block = if spec.cta.trim().is_empty() {
        None
    } else {
        Some(render_text(
            fonts,
            spec.cta.trim(),
            800.0,
            Color::WHITE,
            cta_em,
            1.1,
            inner_w * 0.86,
            Align::Center,
            false,
        )?)
    };

    let socials = if spec.show_socials {
        collect_socials(&spec.tiktok, &spec.fanpage, &spec.youtube)
    } else {
        Vec::new()
    };
    let social_icon_d = (social_em * 1.25).round().max(18.0);
    let social_icon_gap = (social_em * 0.42).round().max(6.0);
    let social_pad_x = (social_em * 0.72).round().max(12.0);
    let social_pad_y = (social_em * 0.44).round().max(8.0);
    let mut social_blocks: Vec<(SocialPlatform, TextBlock)> = Vec::with_capacity(socials.len());
    for (plat, handle) in &socials {
        let tb = render_text(
            fonts,
            handle,
            600.0,
            fg_primary,
            social_em,
            1.1,
            inner_w - social_icon_d - social_icon_gap - social_pad_x * 2.0,
            Align::Left,
            false,
        )?;
        social_blocks.push((*plat, tb));
    }

    let gap_md = (card_w * 0.036).round().max(14.0);
    let gap_lg = (card_w * 0.048).round().max(18.0);
    let action_circle_d = (card_w * 0.072).clamp(32.0, 68.0).round();

    let mut total_h = pad_y * 2.0 + emblem_d;
    if let Some(ref tb) = title_block {
        total_h += gap_md + tb.height() as f32;
    }
    if let Some(ref bb) = body_block {
        total_h += gap_md + bb.height() as f32;
    }
    total_h += gap_lg + action_circle_d;
    let cta_h = cta_block
        .as_ref()
        .map(|cb| cb.height() as f32 + (cta_em * 1.15).round().max(20.0))
        .unwrap_or(0.0);
    if cta_block.is_some() {
        total_h += gap_md + cta_h;
    }
    let social_row_gap = (social_em * 0.45).round().max(8.0);
    let socials_total_h: f32 = if social_blocks.is_empty() {
        0.0
    } else {
        social_blocks
            .iter()
            .map(|(_, tb)| (tb.height() as f32).max(social_icon_d) + social_pad_y * 2.0)
            .sum::<f32>()
            + social_row_gap * (social_blocks.len().saturating_sub(1) as f32)
    };
    if !social_blocks.is_empty() {
        total_h += gap_lg + socials_total_h;
    }

    let card_h = total_h.min(hf * 0.84);
    let cx = ((wf - card_w) * 0.5).round();
    let cy = ((hf - card_h) * 0.5).round();

    if let Some(rect) = Rect::from_xywh(cx, cy, card_w, card_h) {
        draw_soft_shadow(&mut canvas, rect, radius, shadow_col)?;
        draw_pill_surface(&mut canvas, rect, radius, card_bg, card_border, 1.8);

        let mut y = cy + pad_y;
        let mid_x = cx + card_w * 0.5;

        // Top circular Logo or vibrant Heart/Star emblem
        let ex = mid_x - emblem_d * 0.5;
        if let Some(ref logo_px) = spec.logo_image {
            draw_circular_image(
                &mut canvas,
                logo_px,
                ex,
                y,
                emblem_d,
                Color::from_rgba8(254, 44, 85, 220),
            )?;
        } else {
            draw_circle_fill(&mut canvas, mid_x, y + emblem_d * 0.5, emblem_d * 0.5, Color::from_rgba8(254, 44, 85, 245));
            draw_heart_filled(&mut canvas, ex + emblem_d * 0.22, y + emblem_d * 0.22, emblem_d * 0.56, Color::WHITE);
        }
        y += emblem_d;

        // Headline
        if let Some(ref tb) = title_block {
            y += gap_md;
            tb.paint_onto(&mut canvas, mid_x - tb.width() as f32 * 0.5, y);
            y += tb.height() as f32;
        }

        // Body text
        if let Some(ref bb) = body_block {
            y += gap_md;
            bb.paint_onto(&mut canvas, mid_x - bb.width() as f32 * 0.5, y);
            y += bb.height() as f32;
        }

        // 3 Action Badges (Heart • Follow + • Bell Subscribe)
        y += gap_lg;
        let step = action_circle_d * 1.48;
        let first_x = mid_x - step;
        // 1. Rose Heart
        draw_circle_fill(&mut canvas, first_x, y + action_circle_d * 0.5, action_circle_d * 0.5, Color::from_rgba8(254, 44, 85, 235));
        draw_heart_filled(&mut canvas, first_x - action_circle_d * 0.27, y + action_circle_d * 0.23, action_circle_d * 0.54, Color::WHITE);
        // 2. Cyan/Indigo Follow `+`
        draw_circle_fill(&mut canvas, mid_x, y + action_circle_d * 0.5, action_circle_d * 0.5, Color::from_rgba8(37, 150, 255, 235));
        draw_plus_icon(&mut canvas, mid_x, y + action_circle_d * 0.5, action_circle_d * 0.25, Color::WHITE);
        // 3. Amber/Red Subscribe Bell
        let third_x = mid_x + step;
        draw_circle_fill(&mut canvas, third_x, y + action_circle_d * 0.5, action_circle_d * 0.5, Color::from_rgba8(245, 158, 11, 240));
        draw_bell_icon(&mut canvas, third_x - action_circle_d * 0.28, y + action_circle_d * 0.22, action_circle_d * 0.56, Color::WHITE);
        y += action_circle_d;

        // Accent CTA pill button
        if let Some(ref cb) = cta_block {
            y += gap_md;
            let pill_w = (cb.width() as f32 + (cta_em * 2.2).round().max(40.0)).min(inner_w);
            let px = mid_x - pill_w * 0.5;
            if let Some(cta_rect) = Rect::from_xywh(px, y, pill_w, cta_h) {
                draw_pill_surface(
                    &mut canvas,
                    cta_rect,
                    cta_h * 0.5,
                    Color::from_rgba8(254, 44, 85, 255),
                    Color::from_rgba8(255, 148, 170, 140),
                    1.5,
                );
                cb.paint_onto(
                    &mut canvas,
                    mid_x - cb.width() as f32 * 0.5,
                    y + (cta_h - cb.height() as f32) * 0.5,
                );
            }
            y += cta_h;
        }

        // Social handle pills (TikTok / Fanpage / YouTube)
        if !social_blocks.is_empty() {
            y += gap_lg;
            for (plat, tb) in &social_blocks {
                let row_h = (tb.height() as f32).max(social_icon_d) + social_pad_y * 2.0;
                let row_w = (social_pad_x * 2.0 + social_icon_d + social_icon_gap + tb.width() as f32)
                    .min(inner_w);
                let rx = mid_x - row_w * 0.5;
                if let Some(sr) = Rect::from_xywh(rx, y, row_w, row_h) {
                    draw_pill_surface(&mut canvas, sr, row_h * 0.5, chip_bg, chip_border, 1.2);
                    let ix = rx + social_pad_x;
                    let iy = y + (row_h - social_icon_d) * 0.5;
                    draw_social_icon(&mut canvas, *plat, ix, iy, social_icon_d);
                    tb.paint_onto(
                        &mut canvas,
                        ix + social_icon_d + social_icon_gap,
                        y + (row_h - tb.height() as f32) * 0.5,
                    );
                }
                y += row_h + social_row_gap;
            }
        }
    }

    let png = encode_png(&canvas)?;
    Ok(Rendered {
        png,
        width: w,
        height: h,
        block_width: card_w.round() as u32,
        block_height: card_h.round() as u32,
        block_dx: 0,
        block_dy: 0,
        overscan: 1.0,
        words: Vec::new(),
    })
}

fn draw_soft_shadow(
    canvas: &mut Pixmap,
    rect: Rect,
    radius: f32,
    shadow_color: Color,
) -> Result<(), Error> {
    let spread = (rect.width().min(rect.height()) * 0.06).clamp(5.0, 18.0);
    let offset_y = (spread * 0.45).max(3.0);
    let mut shadow_pm = Pixmap::new(canvas.width(), canvas.height())
        .ok_or_else(|| Error::Canvas(canvas.width(), canvas.height()))?;
    let sr = Rect::from_xywh(rect.left(), rect.top() + offset_y, rect.width(), rect.height())
        .ok_or_else(|| Error::Canvas(canvas.width(), canvas.height()))?;
    let mut builder = PathBuilder::new();
    push_rounded_rect(&mut builder, sr, radius);
    if let Some(path) = builder.finish() {
        let mut p = Paint::default();
        p.set_color(shadow_color);
        p.anti_alias = true;
        shadow_pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
    let pad = (spread * 2.2).ceil() as i32;
    let x0 = (sr.left().floor() as i32 - pad).max(0) as usize;
    let y0 = (sr.top().floor() as i32 - pad).max(0) as usize;
    let x1 = (sr.right().ceil() as i32 + pad).min(canvas.width() as i32) as usize;
    let y1 = (sr.bottom().ceil() as i32 + pad).min(canvas.height() as i32) as usize;
    blur_within(&mut shadow_pm, spread as usize, (x0, y0, x1, y1));
    canvas.draw_pixmap(
        0,
        0,
        shadow_pm.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    Ok(())
}

fn draw_pill_surface(
    canvas: &mut Pixmap,
    rect: Rect,
    radius: f32,
    fill: Color,
    border: Color,
    stroke_w: f32,
) {
    let mut builder = PathBuilder::new();
    push_rounded_rect(&mut builder, rect, radius);
    if let Some(path) = builder.finish() {
        let mut p = Paint::default();
        p.set_color(fill);
        p.anti_alias = true;
        canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);

        let mut sp = Paint::default();
        sp.set_color(border);
        sp.anti_alias = true;
        let stroke = Stroke {
            width: stroke_w,
            ..Default::default()
        };
        canvas.stroke_path(&path, &sp, &stroke, Transform::identity(), None);
    }
}

fn draw_circle_fill(canvas: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_circular_image(
    canvas: &mut Pixmap,
    src: &AvatarPixels,
    x: f32,
    y: f32,
    diam: f32,
    ring_color: Color,
) -> Result<(), Error> {
    let size = diam.round().max(2.0) as u32;
    let mut pm = Pixmap::new(size, size).ok_or(Error::Canvas(size, size))?;
    let center = size as f32 * 0.5;
    let radius = center - 0.5;
    let sw = src.width.max(1) as f32;
    let sh = src.height.max(1) as f32;
    let crop = sw.min(sh);
    let ox = (sw - crop) * 0.5;
    let oy = (sh - crop) * 0.5;
    let data = pm.data_mut();
    for py in 0..size {
        let dy = py as f32 + 0.5 - center;
        let sy = (oy + ((py as f32 + 0.5) / size as f32) * crop - 0.5).clamp(0.0, sh - 1.0);
        for px in 0..size {
            let dx = px as f32 + 0.5 - center;
            let cov = (radius + 0.6 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let sx = (ox + ((px as f32 + 0.5) / size as f32) * crop - 0.5).clamp(0.0, sw - 1.0);
            let [r, g, b, a] = sample_rgba(src, sx, sy);
            let alpha = (a / 255.0) * cov;
            let idx = ((py * size + px) * 4) as usize;
            data[idx] = (r * alpha).round().clamp(0.0, 255.0) as u8;
            data[idx + 1] = (g * alpha).round().clamp(0.0, 255.0) as u8;
            data[idx + 2] = (b * alpha).round().clamp(0.0, 255.0) as u8;
            data[idx + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    canvas.draw_pixmap(
        0,
        0,
        pm.as_ref(),
        &PixmapPaint::default(),
        Transform::from_translate(x, y),
        None,
    );
    if let Some(ring) = PathBuilder::from_circle(x + center, y + center, radius) {
        let mut p = Paint::default();
        p.set_color(ring_color);
        p.anti_alias = true;
        let stroke = Stroke {
            width: (diam * 0.045).clamp(1.5, 4.0),
            ..Default::default()
        };
        canvas.stroke_path(&ring, &p, &stroke, Transform::identity(), None);
    }
    Ok(())
}

fn sample_rgba(src: &AvatarPixels, sx: f32, sy: f32) -> [f32; 4] {
    let x0 = sx.floor() as u32;
    let y0 = sy.floor() as u32;
    let x1 = (x0 + 1).min(src.width.saturating_sub(1));
    let y1 = (y0 + 1).min(src.height.saturating_sub(1));
    let tx = sx - x0 as f32;
    let ty = sy - y0 as f32;
    let at = |x: u32, y: u32| -> [f32; 4] {
        let idx = ((y * src.width + x) * 4) as usize;
        if idx + 3 >= src.rgba.len() {
            return [255.0, 255.0, 255.0, 255.0];
        }
        [
            src.rgba[idx] as f32,
            src.rgba[idx + 1] as f32,
            src.rgba[idx + 2] as f32,
            src.rgba[idx + 3] as f32,
        ]
    };
    let p00 = at(x0, y0);
    let p10 = at(x1, y0);
    let p01 = at(x0, y1);
    let p11 = at(x1, y1);
    let mut out = [0.0; 4];
    for i in 0..4 {
        let top = p00[i] + (p10[i] - p00[i]) * tx;
        let bot = p01[i] + (p11[i] - p01[i]) * tx;
        out[i] = top + (bot - top) * ty;
    }
    out
}

fn draw_social_icon(canvas: &mut Pixmap, platform: SocialPlatform, x: f32, y: f32, s: f32) {
    match platform {
        SocialPlatform::TikTok => draw_tiktok_icon(canvas, x, y, s),
        SocialPlatform::Fanpage => draw_fanpage_icon(canvas, x, y, s),
        SocialPlatform::YouTube => draw_youtube_icon(canvas, x, y, s),
    }
}

fn draw_tiktok_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32) {
    let cx = x + s * 0.5;
    let cy = y + s * 0.5;
    draw_circle_fill(canvas, cx, cy, s * 0.5, Color::from_rgba8(14, 14, 18, 255));
    let sw = (s * 0.13).max(2.0);
    let draw_note = |canvas: &mut Pixmap, dx: f32, dy: f32, color: Color| {
        let mut pb = PathBuilder::new();
        // Vertical stem + top flag
        pb.move_to(x + s * 0.55 + dx, y + s * 0.64 + dy);
        pb.line_to(x + s * 0.55 + dx, y + s * 0.26 + dy);
        pb.cubic_to(
            x + s * 0.56 + dx,
            y + s * 0.36 + dy,
            x + s * 0.67 + dx,
            y + s * 0.40 + dy,
            x + s * 0.74 + dx,
            y + s * 0.40 + dy,
        );
        stroke_path(canvas, pb.finish(), sw, color);
        // Bottom curved hook / note head
        if let Some(c) = PathBuilder::from_circle(x + s * 0.43 + dx, y + s * 0.65 + dy, s * 0.14) {
            stroke_path(canvas, Some(c), sw * 0.9, color);
        }
    };
    let off = (s * 0.045).max(1.0);
    draw_note(canvas, -off, -off * 0.5, Color::from_rgba8(37, 244, 238, 235));
    draw_note(canvas, off, off * 0.6, Color::from_rgba8(254, 44, 85, 235));
    draw_note(canvas, 0.0, 0.0, Color::WHITE);
}

fn draw_fanpage_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32) {
    let cx = x + s * 0.5;
    let cy = y + s * 0.5;
    draw_circle_fill(canvas, cx, cy, s * 0.5, Color::from_rgba8(24, 119, 242, 255));
    let sw = (s * 0.15).max(2.2);
    let mut pb = PathBuilder::new();
    // Stylized 'f' glyph
    pb.move_to(x + s * 0.52, y + s * 0.84);
    pb.line_to(x + s * 0.52, y + s * 0.36);
    pb.quad_to(x + s * 0.52, y + s * 0.24, x + s * 0.66, y + s * 0.24);
    pb.move_to(x + s * 0.37, y + s * 0.52);
    pb.line_to(x + s * 0.66, y + s * 0.52);
    stroke_path(canvas, pb.finish(), sw, Color::WHITE);
}

fn draw_youtube_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32) {
    let rect_h = s * 0.74;
    let ry = y + (s - rect_h) * 0.5;
    if let Some(rect) = Rect::from_xywh(x, ry, s, rect_h) {
        let mut pb = PathBuilder::new();
        push_rounded_rect(&mut pb, rect, rect_h * 0.30);
        if let Some(path) = pb.finish() {
            let mut p = Paint::default();
            p.set_color(Color::from_rgba8(255, 0, 0, 255));
            p.anti_alias = true;
            canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
        }
    }
    let mut tri = PathBuilder::new();
    tri.move_to(x + s * 0.40, y + s * 0.34);
    tri.line_to(x + s * 0.68, y + s * 0.50);
    tri.line_to(x + s * 0.40, y + s * 0.66);
    tri.close();
    if let Some(path) = tri.finish() {
        let mut p = Paint::default();
        p.set_color(Color::WHITE);
        p.anti_alias = true;
        canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_shopping_bag_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32) {
    draw_circle_fill(canvas, x + s * 0.5, y + s * 0.5, s * 0.5, Color::from_rgba8(255, 94, 26, 255));
    // Bag body
    if let Some(rect) = Rect::from_xywh(x + s * 0.25, y + s * 0.38, s * 0.50, s * 0.40) {
        let mut pb = PathBuilder::new();
        push_rounded_rect(&mut pb, rect, s * 0.08);
        if let Some(path) = pb.finish() {
            let mut p = Paint::default();
            p.set_color(Color::WHITE);
            p.anti_alias = true;
            canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
        }
    }
    // Top handle arc
    let mut handle = PathBuilder::new();
    handle.move_to(x + s * 0.38, y + s * 0.40);
    handle.cubic_to(
        x + s * 0.38,
        y + s * 0.20,
        x + s * 0.62,
        y + s * 0.20,
        x + s * 0.62,
        y + s * 0.40,
    );
    stroke_path(canvas, handle.finish(), (s * 0.09).max(2.0), Color::WHITE);
}

fn draw_heart_filled(canvas: &mut Pixmap, x: f32, y: f32, s: f32, color: Color) {
    let p = |nx: f32, ny: f32| (x + nx * s, y + ny * s);
    let mut pb = PathBuilder::new();
    let bot = p(0.50, 0.88);
    pb.move_to(bot.0, bot.1);
    let (c1, c2, l) = (p(0.12, 0.62), p(0.08, 0.32), p(0.24, 0.20));
    pb.cubic_to(c1.0, c1.1, c2.0, c2.1, l.0, l.1);
    let (c1, c2, m) = (p(0.36, 0.10), p(0.48, 0.22), p(0.50, 0.32));
    pb.cubic_to(c1.0, c1.1, c2.0, c2.1, m.0, m.1);
    let (c1, c2, r) = (p(0.52, 0.22), p(0.64, 0.10), p(0.76, 0.20));
    pb.cubic_to(c1.0, c1.1, c2.0, c2.1, r.0, r.1);
    let (c1, c2, end) = (p(0.92, 0.32), p(0.88, 0.62), bot);
    pb.cubic_to(c1.0, c1.1, c2.0, c2.1, end.0, end.1);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        canvas.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_plus_icon(canvas: &mut Pixmap, cx: f32, cy: f32, arm: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - arm, cy);
    pb.line_to(cx + arm, cy);
    pb.move_to(cx, cy - arm);
    pb.line_to(cx, cy + arm);
    stroke_path(canvas, pb.finish(), (arm * 0.42).max(2.4), color);
}

fn draw_bell_icon(canvas: &mut Pixmap, x: f32, y: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(x + s * 0.20, y + s * 0.72);
    pb.line_to(x + s * 0.80, y + s * 0.72);
    pb.line_to(x + s * 0.72, y + s * 0.60);
    pb.line_to(x + s * 0.72, y + s * 0.42);
    pb.cubic_to(
        x + s * 0.72,
        y + s * 0.18,
        x + s * 0.28,
        y + s * 0.18,
        x + s * 0.28,
        y + s * 0.42,
    );
    pb.line_to(x + s * 0.28, y + s * 0.60);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        canvas.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
    draw_circle_fill(canvas, x + s * 0.50, y + s * 0.80, s * 0.09, color);
}

fn stroke_path(canvas: &mut Pixmap, path: Option<Path>, width: f32, color: Color) {
    if let Some(path) = path {
        let mut p = Paint::default();
        p.set_color(color);
        p.anti_alias = true;
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        canvas.stroke_path(&path, &p, &stroke, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_logo_watermark_with_socials_image_and_diagonal() {
        let fonts = Fonts::new();
        let spec = LogoWatermarkSpec {
            logo_image: Some(AvatarPixels {
                width: 32,
                height: 32,
                rgba: vec![220; 32 * 32 * 4],
            }),
            tiktok: "@review.giadung".to_owned(),
            fanpage: "fb.com/giadunghay".to_owned(),
            youtube: "YouTube: Gia Dụng Hay".to_owned(),
            placement: LogoPlacement::TopRight,
            scale: 1.0,
            watermark_style: WatermarkStyle::SubtleDiagonal,
        };
        let rendered = render_logo_watermark(&fonts, &spec, 1080, 1920)
            .expect("logo watermark renders");
        assert_eq!(rendered.width, 1080);
        assert_eq!(rendered.height, 1920);
        assert!(rendered.block_width > 120);
        assert!(rendered.block_height > 60);
        assert!(rendered.png.starts_with(&[0x89, b'P', b'N', b'G']));

        let mut clean_spec = spec;
        clean_spec.watermark_style = WatermarkStyle::Off;
        let clean = render_logo_watermark(&fonts, &clean_spec, 1080, 1920)
            .expect("clean corner logo without diagonal watermark renders");
        assert!(clean.png.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    fn renders_affiliate_cta_and_outro_card_in_both_themes() {
        let fonts = Fonts::new();
        let cta = render_affiliate_cta_overlay(
            &fonts,
            "Bấm giỏ hàng góc trái để săn ưu đãi ngay!",
            1080,
            1920,
        )
        .expect("affiliate CTA renders");
        assert!(cta.block_width > 200);
        assert!(cta.png.starts_with(&[0x89, b'P', b'N', b'G']));

        for theme in [ThreadsCardTheme::Dark, ThreadsCardTheme::Light] {
            let outro = render_outro_card(
                &fonts,
                &OutroCardSpec {
                    logo_image: None,
                    title: "Cảm ơn bạn đã xem hết video!".to_owned(),
                    body: "Nhấn Follow, Thả tim & Subscribe kênh để đón xem phần tiếp theo nhé!"
                        .to_owned(),
                    cta: "FOLLOW • THẢ TIM • SUBSCRIBE".to_owned(),
                    show_socials: true,
                    tiktok: "@kenh.review".to_owned(),
                    fanpage: "fb.com/kenhreview".to_owned(),
                    youtube: "YouTube: Kênh Review".to_owned(),
                    theme,
                },
                1080,
                1920,
            )
            .expect("outro card renders");
            assert_eq!(outro.width, 1080);
            assert_eq!(outro.height, 1920);
            assert!(outro.block_height > 400);
            assert!(outro.png.starts_with(&[0x89, b'P', b'N', b'G']));
        }
    }

    #[test]
    fn renders_intro_card_with_logo_and_emblems() {
        let fonts = Fonts::new();
        for emblem in [
            IntroEmblem::Sparkle,
            IntroEmblem::Play,
            IntroEmblem::Flame,
            IntroEmblem::Bolt,
        ] {
            let rendered = render_intro_card(
                &fonts,
                &IntroCardSpec {
                    logo_image: None,
                    emblem,
                    title: "@taotau".to_owned(),
                    theme: ThreadsCardTheme::Dark,
                },
                1080,
                1920,
            )
            .expect("intro card renders");
            assert_eq!(rendered.width, 1080);
            assert_eq!(rendered.height, 1920);
            assert!(rendered.block_height > 200);
            assert!(rendered.png.starts_with(&[0x89, b'P', b'N', b'G']));
        }
    }
}
