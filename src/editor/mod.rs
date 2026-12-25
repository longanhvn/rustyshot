use crate::capture::{apply_blur_region, apply_pixelate_region};
use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Rounding, Stroke, Vec2, pos2, vec2};
use image::{Rgba, RgbaImage};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Select,
    Pen,
    Highlighter,
    Arrow,
    Rect,
    Ellipse,
    StepBadge,
    Text,
    Pixelate,
    Blur,
    Spotlight,
}

impl ToolKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Pen => "Pen",
            Self::Highlighter => "Marker",
            Self::Arrow => "Arrow",
            Self::Rect => "Rect",
            Self::Ellipse => "Circle",
            Self::StepBadge => "Step 1·2·3",
            Self::Text => "Text",
            Self::Pixelate => "Pixelate",
            Self::Blur => "Blur",
            Self::Spotlight => "Spotlight",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Select => "🖱",
            Self::Pen => "✏",
            Self::Highlighter => "🖍",
            Self::Arrow => "↗",
            Self::Rect => "⬜",
            Self::Ellipse => "⭕",
            Self::StepBadge => "①",
            Self::Text => "T",
            Self::Pixelate => "▦",
            Self::Blur => "🌫",
            Self::Spotlight => "🔦",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageEffects {
    pub padding: u32,
    pub corner_radius: f32,
    pub border_width: f32,
    pub border_color: [u8; 4],
    pub shadow_enabled: bool,
    pub bg_color: [u8; 4],
}

impl Default for ImageEffects {
    fn default() -> Self {
        Self {
            padding: 0,
            corner_radius: 0.0,
            border_width: 0.0,
            border_color: [255, 255, 255, 220],
            shadow_enabled: false,
            bg_color: [30, 41, 59, 255],
        }
    }
}

impl ImageEffects {
    pub fn is_active(&self) -> bool {
        self.padding > 0 || self.corner_radius > 0.5 || self.border_width > 0.25 || self.shadow_enabled
    }

    pub fn clean_card() -> Self {
        Self {
            padding: 28,
            corner_radius: 12.0,
            border_width: 1.0,
            border_color: [255, 255, 255, 70],
            shadow_enabled: true,
            bg_color: [30, 41, 59, 255],
        }
    }

    pub fn light_frame() -> Self {
        Self {
            padding: 24,
            corner_radius: 10.0,
            border_width: 2.0,
            border_color: [203, 213, 225, 255],
            shadow_enabled: true,
            bg_color: [241, 245, 249, 255],
        }
    }
}

#[derive(Clone, Debug)]
pub struct AnnotationItem {
    pub kind: ToolKind,
    pub points: Vec<[f32; 2]>,
    pub color: [u8; 4],
    pub stroke_width: f32,
    pub text: String,
    pub step_number: u32,
}

pub const PALETTE_COLORS: [Color32; 8] = [
    Color32::from_rgb(239, 68, 68),   // Red
    Color32::from_rgb(245, 158, 11),  // Amber
    Color32::from_rgb(250, 204, 21),  // Yellow
    Color32::from_rgb(34, 197, 94),   // Green
    Color32::from_rgb(56, 189, 248),  // Sky Cyan
    Color32::from_rgb(59, 130, 246),  // Blue
    Color32::from_rgb(168, 85, 247),  // Purple
    Color32::from_rgb(248, 250, 252), // White
];

pub struct AnnotationHistory {
    pub items: Vec<AnnotationItem>,
    pub redo_stack: Vec<AnnotationItem>,
}

impl AnnotationHistory {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn push(&mut self, item: AnnotationItem) {
        self.items.push(item);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> bool {
        if let Some(last) = self.items.pop() {
            self.redo_stack.push(last);
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(item) = self.redo_stack.pop() {
            self.items.push(item);
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.redo_stack.clear();
    }
}

impl Default for AnnotationHistory {
    fn default() -> Self {
        Self::new()
    }
}

/// Paint annotations onto an egui Painter given image->screen transform:
/// screen_pos = origin + image_pos * zoom
/// Optional `image_size` lets Spotlight dim the area outside the spotlight rectangle(s).
pub fn paint_annotations_egui_with_bounds(
    painter: &Painter,
    items: &[AnnotationItem],
    origin: Pos2,
    zoom: f32,
    image_size: Option<[f32; 2]>,
) {
    let to_screen = |pt: [f32; 2]| -> Pos2 { pos2(origin.x + pt[0] * zoom, origin.y + pt[1] * zoom) };

    // Spotlight pass: dim outside the spotlight region(s) before drawing vector annotations
    let spotlights: Vec<Rect> = items
        .iter()
        .filter(|it| it.kind == ToolKind::Spotlight && it.points.len() >= 2)
        .filter_map(|it| {
            let (Some(&a), Some(&b)) = (it.points.first(), it.points.last()) else {
                return None;
            };
            let r = Rect::from_two_pos(to_screen(a), to_screen(b));
            if r.width() >= 2.0 && r.height() >= 2.0 {
                Some(r)
            } else {
                None
            }
        })
        .collect();
    if !spotlights.is_empty()
        && let Some([iw, ih]) = image_size
    {
        let full = Rect::from_min_size(origin, vec2(iw * zoom, ih * zoom));
        let dim = Color32::from_rgba_unmultiplied(0, 0, 0, 145);
        // Exact cutout for 1 or many spotlights via horizontal Y-band partitioning
        let clamped: Vec<Rect> = spotlights
            .iter()
            .filter_map(|sr| {
                let c = sr.intersect(full);
                if c.is_positive() { Some(c) } else { None }
            })
            .collect();
        if clamped.len() == 1
            && let Some(&sr) = clamped.first()
        {
            painter.rect_filled(Rect::from_min_max(full.min, pos2(full.max.x, sr.min.y)), 0.0, dim);
            painter.rect_filled(Rect::from_min_max(pos2(full.min.x, sr.max.y), full.max), 0.0, dim);
            painter.rect_filled(Rect::from_min_max(pos2(full.min.x, sr.min.y), pos2(sr.min.x, sr.max.y)), 0.0, dim);
            painter.rect_filled(Rect::from_min_max(pos2(sr.max.x, sr.min.y), pos2(full.max.x, sr.max.y)), 0.0, dim);
        } else if !clamped.is_empty() {
            let mut ys: Vec<f32> = Vec::with_capacity(clamped.len() * 2 + 2);
            ys.push(full.min.y);
            ys.push(full.max.y);
            for sr in &clamped {
                ys.push(sr.min.y);
                ys.push(sr.max.y);
            }
            ys.sort_by(|a, b| a.total_cmp(b));
            ys.dedup_by(|a, b| (*a - *b).abs() < 0.25);
            for band in ys.windows(2) {
                let (Some(&y0), Some(&y1)) = (band.first(), band.get(1)) else {
                    continue;
                };
                if y1 - y0 < 0.25 {
                    continue;
                }
                let ym = (y0 + y1) * 0.5;
                let mut xs: Vec<(f32, f32)> = clamped
                    .iter()
                    .filter(|sr| sr.min.y <= ym && sr.max.y >= ym)
                    .map(|sr| (sr.min.x, sr.max.x))
                    .collect();
                if xs.is_empty() {
                    painter.rect_filled(
                        Rect::from_min_max(pos2(full.min.x, y0), pos2(full.max.x, y1)),
                        0.0,
                        dim,
                    );
                    continue;
                }
                xs.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut cur_x = full.min.x;
                for (lx, rx) in xs {
                    if lx > cur_x + 0.25 {
                        painter.rect_filled(
                            Rect::from_min_max(pos2(cur_x, y0), pos2(lx, y1)),
                            0.0,
                            dim,
                        );
                    }
                    cur_x = cur_x.max(rx);
                }
                if full.max.x > cur_x + 0.25 {
                    painter.rect_filled(
                        Rect::from_min_max(pos2(cur_x, y0), pos2(full.max.x, y1)),
                        0.0,
                        dim,
                    );
                }
            }
        }
    }

    for item in items {
        let col = Color32::from_rgba_unmultiplied(
            item.color[0],
            item.color[1],
            item.color[2],
            item.color[3],
        );
        let sw = (item.stroke_width * zoom).max(1.2);

        match item.kind {
            ToolKind::Pen => {
                if item.points.len() >= 2 {
                    let pts: Vec<Pos2> = item.points.iter().map(|&p| to_screen(p)).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(sw, col)));
                } else if let Some(&p) = item.points.first() {
                    painter.circle_filled(to_screen(p), sw * 0.5, col);
                }
            }
            ToolKind::Highlighter => {
                let marker_col = Color32::from_rgba_unmultiplied(
                    item.color[0],
                    item.color[1],
                    item.color[2],
                    95,
                );
                let marker_w = (item.stroke_width * 4.5 * zoom).max(6.0);
                if item.points.len() >= 2 {
                    let pts: Vec<Pos2> = item.points.iter().map(|&p| to_screen(p)).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(marker_w, marker_col)));
                }
            }
            ToolKind::Arrow => {
                if item.points.len() >= 2
                    && let (Some(&first), Some(&last)) = (item.points.first(), item.points.last())
                {
                    let a = to_screen(first);
                    let b = to_screen(last);
                    draw_arrow_egui(painter, a, b, sw, col);
                }
            }
            ToolKind::Rect => {
                if item.points.len() >= 2
                    && let (Some(&first), Some(&last)) = (item.points.first(), item.points.last())
                {
                    let a = to_screen(first);
                    let b = to_screen(last);
                    let rect = Rect::from_two_pos(a, b);
                    painter.rect_stroke(rect, Rounding::same(2.0), Stroke::new(sw, col));
                }
            }
            ToolKind::Ellipse => {
                if item.points.len() >= 2
                    && let (Some(&first), Some(&last)) = (item.points.first(), item.points.last())
                {
                    let a = to_screen(first);
                    let b = to_screen(last);
                    let rect = Rect::from_two_pos(a, b);
                    painter.add(egui::Shape::ellipse_stroke(
                        rect.center(),
                        rect.size() * 0.5,
                        Stroke::new(sw, col),
                    ));
                }
            }
            ToolKind::StepBadge => {
                if let Some(&p) = item.points.first() {
                    let c = to_screen(p);
                    let r = (13.0 * zoom).clamp(9.0, 26.0);
                    painter.circle_filled(c, r, col);
                    painter.circle_stroke(c, r, Stroke::new(1.5, Color32::WHITE));
                    painter.text(
                        c,
                        Align2::CENTER_CENTER,
                        item.step_number.to_string(),
                        FontId::proportional((12.0 * zoom).clamp(9.0, 22.0)),
                        Color32::WHITE,
                    );
                }
            }
            ToolKind::Text => {
                if let Some(&p) = item.points.first()
                    && !item.text.is_empty()
                {
                    let pos = to_screen(p);
                    let font_sz = (item.stroke_width * 5.0 * zoom).clamp(11.0, 48.0);
                    // Subtle dark shadow for readability
                    painter.text(
                        pos + vec2(1.0, 1.0),
                        Align2::LEFT_TOP,
                        &item.text,
                        FontId::proportional(font_sz),
                        Color32::from_black_alpha(170),
                    );
                    painter.text(
                        pos,
                        Align2::LEFT_TOP,
                        &item.text,
                        FontId::proportional(font_sz),
                        col,
                    );
                }
            }
            ToolKind::Pixelate | ToolKind::Blur => {
                if item.points.len() >= 2
                    && let (Some(&first), Some(&last)) = (item.points.first(), item.points.last())
                {
                    let a = to_screen(first);
                    let b = to_screen(last);
                    let rect = Rect::from_two_pos(a, b);
                    let fill = if item.kind == ToolKind::Pixelate {
                        Color32::from_rgba_unmultiplied(15, 23, 42, 110)
                    } else {
                        Color32::from_rgba_unmultiplied(30, 41, 59, 95)
                    };
                    painter.rect(
                        rect,
                        Rounding::same(2.0),
                        fill,
                        Stroke::new(1.2, Color32::from_rgb(148, 163, 184)),
                    );
                    let tag = if item.kind == ToolKind::Pixelate {
                        "PIXELATE"
                    } else {
                        "BLUR"
                    };
                    if rect.width() > 44.0 && rect.height() > 16.0 {
                        painter.text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            tag,
                            FontId::proportional(10.0),
                            Color32::from_rgb(226, 232, 240),
                        );
                    }
                }
            }
            ToolKind::Spotlight => {
                if item.points.len() >= 2
                    && let (Some(&first), Some(&last)) = (item.points.first(), item.points.last())
                {
                    let a = to_screen(first);
                    let b = to_screen(last);
                    let rect = Rect::from_two_pos(a, b);
                    painter.rect_stroke(
                        rect,
                        Rounding::same(2.0),
                        Stroke::new((1.8 * zoom).clamp(1.2, 3.5), col),
                    );
                }
            }
            ToolKind::Select => {}
        }
    }
}

fn draw_arrow_egui(painter: &Painter, a: Pos2, b: Pos2, width: f32, color: Color32) {
    let dir = b - a;
    let len = dir.length();
    if len < 2.0 {
        return;
    }
    painter.line_segment([a, b], Stroke::new(width, color));
    let unit = dir / len;
    let perp = Vec2::new(-unit.y, unit.x);
    let head_len = (width * 4.0).clamp(10.0, 28.0).min(len * 0.65);
    let head_w = head_len * 0.55;
    let tip = b;
    let base = b - unit * head_len;
    let left = base + perp * head_w;
    let right = base - perp * head_w;
    painter.add(egui::Shape::convex_polygon(
        vec![tip, left, right],
        color,
        Stroke::NONE,
    ));
}

/// Render all annotations directly onto a full-resolution RgbaImage for Clipboard / Save.
pub fn render_annotations_to_image(base: &RgbaImage, items: &[AnnotationItem]) -> RgbaImage {
    let mut out = base.clone();

    // First pass: Pixelate & Blur regions so subsequent annotations can draw cleanly on top
    for item in items {
        if item.points.len() < 2 {
            continue;
        }
        let (Some(&p0), Some(&p1)) = (item.points.first(), item.points.last()) else {
            continue;
        };
        if !p0[0].is_finite() || !p0[1].is_finite() || !p1[0].is_finite() || !p1[1].is_finite() {
            continue;
        }
        let min_x = p0[0].min(p1[0]).max(0.0) as u32;
        let min_y = p0[1].min(p1[1]).max(0.0) as u32;
        let max_x = p0[0].max(p1[0]).max(0.0) as u32;
        let max_y = p0[1].max(p1[1]).max(0.0) as u32;
        let w = max_x.saturating_sub(min_x);
        let h = max_y.saturating_sub(min_y);
        if w == 0 || h == 0 {
            continue;
        }
        match item.kind {
            ToolKind::Pixelate => apply_pixelate_region(&mut out, min_x, min_y, w, h, 10),
            ToolKind::Blur => apply_blur_region(&mut out, min_x, min_y, w, h, 6),
            _ => {}
        }
    }

    // Second pass: Spotlight dim outside spotlight rect(s)
    let spotlight_rects: Vec<([u32; 4], [u8; 4])> = items
        .iter()
        .filter(|it| it.kind == ToolKind::Spotlight && it.points.len() >= 2)
        .filter_map(|it| {
            let (Some(&p0), Some(&p1)) = (it.points.first(), it.points.last()) else {
                return None;
            };
            if !p0[0].is_finite() || !p0[1].is_finite() || !p1[0].is_finite() || !p1[1].is_finite() {
                return None;
            }
            let min_x = p0[0].min(p1[0]).max(0.0) as u32;
            let min_y = p0[1].min(p1[1]).max(0.0) as u32;
            let max_x = p0[0].max(p1[0]).max(0.0) as u32;
            let max_y = p0[1].max(p1[1]).max(0.0) as u32;
            if max_x > min_x && max_y > min_y {
                Some(([min_x, min_y, max_x, max_y], it.color))
            } else {
                None
            }
        })
        .collect();
    if !spotlight_rects.is_empty() {
        let img_w = out.width();
        let img_h = out.height();
        let dim_a = 145.0 / 255.0_f32;
        let keep_q = ((1.0 - dim_a) * 256.0).round() as u32;
        let stride = (img_w as usize) * 4;
        let raw = out.as_mut();
        let mut active_x: Vec<(u32, u32)> = Vec::with_capacity(spotlight_rects.len());
        for py in 0..img_h {
            active_x.clear();
            for ([x0, y0, x1, y1], _) in &spotlight_rects {
                if py >= *y0 && py < *y1 {
                    active_x.push((*x0, *x1));
                }
            }
            let row_start = (py as usize) * stride;
            let Some(row) = raw.get_mut(row_start..row_start + stride) else {
                break;
            };
            if active_x.is_empty() {
                for px in row.chunks_exact_mut(4) {
                    if let [r, g, b, _] = px {
                        *r = ((*r as u32 * keep_q + 128) >> 8) as u8;
                        *g = ((*g as u32 * keep_q + 128) >> 8) as u8;
                        *b = ((*b as u32 * keep_q + 128) >> 8) as u8;
                    }
                }
            } else {
                for (px_idx, px) in row.chunks_exact_mut(4).enumerate() {
                    let px_u = px_idx as u32;
                    let inside = active_x.iter().any(|(x0, x1)| px_u >= *x0 && px_u < *x1);
                    if !inside
                        && let [r, g, b, _] = px
                    {
                        *r = ((*r as u32 * keep_q + 128) >> 8) as u8;
                        *g = ((*g as u32 * keep_q + 128) >> 8) as u8;
                        *b = ((*b as u32 * keep_q + 128) >> 8) as u8;
                    }
                }
            }
        }
        for ([x0, y0, x1, y1], col_arr) in &spotlight_rects {
            let border = Rgba(*col_arr);
            let r = 1.0_f32;
            draw_thick_line(&mut out, [*x0 as f32, *y0 as f32], [*x1 as f32, *y0 as f32], r, border);
            draw_thick_line(&mut out, [*x1 as f32, *y0 as f32], [*x1 as f32, *y1 as f32], r, border);
            draw_thick_line(&mut out, [*x1 as f32, *y1 as f32], [*x0 as f32, *y1 as f32], r, border);
            draw_thick_line(&mut out, [*x0 as f32, *y1 as f32], [*x0 as f32, *y0 as f32], r, border);
        }
    }

    // Third pass: Vector strokes, shapes, arrows, badges, text
    for item in items {
        let col = Rgba(item.color);
        let radius = (item.stroke_width * 0.5).max(1.0);

        match item.kind {
            ToolKind::Pen => {
                if item.points.len() == 1
                    && let Some(&p0) = item.points.first()
                {
                    draw_filled_circle(&mut out, p0[0], p0[1], radius, col);
                } else {
                    for win in item.points.windows(2) {
                        if let [p0, p1] = win {
                            draw_thick_line(&mut out, *p0, *p1, radius, col);
                        }
                    }
                }
            }
            ToolKind::Highlighter => {
                let marker = Rgba([item.color[0], item.color[1], item.color[2], 95]);
                let mr = (item.stroke_width * 2.25).max(3.0);
                for win in item.points.windows(2) {
                    if let [p0, p1] = win {
                        draw_thick_line(&mut out, *p0, *p1, mr, marker);
                    }
                }
            }
            ToolKind::Arrow => {
                if item.points.len() >= 2
                    && let (Some(&a), Some(&b)) = (item.points.first(), item.points.last())
                {
                    draw_thick_line(&mut out, a, b, radius, col);
                    draw_arrow_head_img(&mut out, a, b, item.stroke_width, col);
                }
            }
            ToolKind::Rect => {
                if item.points.len() >= 2
                    && let (Some(&a), Some(&b)) = (item.points.first(), item.points.last())
                {
                    let x0 = a[0].min(b[0]);
                    let y0 = a[1].min(b[1]);
                    let x1 = a[0].max(b[0]);
                    let y1 = a[1].max(b[1]);
                    draw_thick_line(&mut out, [x0, y0], [x1, y0], radius, col);
                    draw_thick_line(&mut out, [x1, y0], [x1, y1], radius, col);
                    draw_thick_line(&mut out, [x1, y1], [x0, y1], radius, col);
                    draw_thick_line(&mut out, [x0, y1], [x0, y0], radius, col);
                }
            }
            ToolKind::Ellipse => {
                if item.points.len() >= 2
                    && let (Some(&a), Some(&b)) = (item.points.first(), item.points.last())
                {
                    let cx = (a[0] + b[0]) * 0.5;
                    let cy = (a[1] + b[1]) * 0.5;
                    let rx = (a[0] - b[0]).abs() * 0.5;
                    let ry = (a[1] - b[1]).abs() * 0.5;
                    if rx >= 1.0 && ry >= 1.0 {
                        let steps = ((rx + ry) * 2.0).clamp(32.0, 720.0) as usize;
                        for i in 0..steps {
                            let t0 = (i as f32 / steps as f32) * std::f32::consts::TAU;
                            let t1 = ((i + 1) as f32 / steps as f32) * std::f32::consts::TAU;
                            let p0 = [cx + rx * t0.cos(), cy + ry * t0.sin()];
                            let p1 = [cx + rx * t1.cos(), cy + ry * t1.sin()];
                            draw_thick_line(&mut out, p0, p1, radius, col);
                        }
                    }
                }
            }
            ToolKind::StepBadge => {
                if let Some(&p) = item.points.first() {
                    let r = 13.0f32;
                    draw_filled_circle(&mut out, p[0], p[1], r, col);
                    draw_circle_outline(&mut out, p[0], p[1], r, 1.5, Rgba([255, 255, 255, 255]));
                    let num_str = item.step_number.to_string();
                    draw_step_badge_text(
                        &mut out,
                        p[0],
                        p[1],
                        &num_str,
                        15.0,
                        Rgba([255, 255, 255, 255]),
                    );
                }
            }
            ToolKind::Text => {
                if let Some(&p) = item.points.first()
                    && !item.text.is_empty()
                {
                    let font_px = (item.stroke_width * 5.0).clamp(11.0, 48.0);
                    draw_rich_text(
                        &mut out,
                        p[0] + 1.5,
                        p[1] + 1.5,
                        font_px,
                        &item.text,
                        Rgba([0, 0, 0, 180]),
                    );
                    draw_rich_text(&mut out, p[0], p[1], font_px, &item.text, col);
                }
            }
            ToolKind::Pixelate | ToolKind::Blur | ToolKind::Spotlight | ToolKind::Select => {}
        }
    }

    out
}

/// Signed distance from point (px, py) to a rounded rectangle centered at (cx, cy)
/// with half-extents (hx, hy) and corner radius r. Negative inside, positive outside.
fn rounded_rect_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hx + r;
    let qy = (py - cy).abs() - hy + r;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    let outside = (ox * ox + oy * oy).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

/// Apply padding, background color, rounded corners, drop shadow, and border to an image.
pub fn apply_image_effects(img: &RgbaImage, fx: &ImageEffects) -> RgbaImage {
    if !fx.is_active() {
        return img.clone();
    }
    let w = img.width();
    let h = img.height();
    if w == 0 || h == 0 {
        return img.clone();
    }

    let shadow_margin: u32 = if fx.shadow_enabled { 20 } else { 0 };
    let pad = fx.padding.max(shadow_margin).min(120);
    let out_w = w.saturating_add(pad.saturating_mul(2));
    let out_h = h.saturating_add(pad.saturating_mul(2));
    let bg = Rgba(fx.bg_color);
    let mut out = RgbaImage::from_pixel(out_w, out_h, bg);

    let max_r = (w.min(h) as f32 * 0.5).max(0.0);
    let r = fx.corner_radius.clamp(0.0, max_r);
    let bw = fx.border_width.clamp(0.0, 24.0);
    let img_x0 = pad as f32;
    let img_y0 = pad as f32;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;
    let cx = img_x0 + hx;
    let cy = img_y0 + hy;

    // 1. Soft drop shadow behind the rounded image rectangle (skip strictly interior pixels)
    if fx.shadow_enabled {
        let shadow_y_off = 6.0_f32;
        let shadow_spread = 16.0_f32;
        let scy = cy + shadow_y_off;
        let s_min_x = (img_x0 - shadow_spread).floor().max(0.0) as u32;
        let s_max_x = (img_x0 + w as f32 + shadow_spread).ceil().min(out_w as f32) as u32;
        let s_min_y = (img_y0 + shadow_y_off - shadow_spread).floor().max(0.0) as u32;
        let s_max_y = (img_y0 + shadow_y_off + h as f32 + shadow_spread)
            .ceil()
            .min(out_h as f32) as u32;
        let inner_inset = r.ceil() as u32 + 1;
        let inner_x0 = pad.saturating_add(inner_inset);
        let inner_x1 = pad.saturating_add(w.saturating_sub(inner_inset));
        let inner_y0 = pad.saturating_add(inner_inset);
        let inner_y1 = pad.saturating_add(h.saturating_sub(inner_inset));
        for py in s_min_y..s_max_y {
            let fy = py as f32 + 0.5;
            let row_in_interior = py >= inner_y0 && py < inner_y1;
            for px in s_min_x..s_max_x {
                // Skip pixels completely covered by the foreground image body
                if row_in_interior && px >= inner_x0 && px < inner_x1 {
                    continue;
                }
                let fx_p = px as f32 + 0.5;
                let d = rounded_rect_sdf(fx_p, fy, cx, scy, hx, hy, r);
                if d < shadow_spread {
                    let norm = (d / shadow_spread).clamp(0.0, 1.0);
                    let falloff = (1.0 - norm) * (1.0 - norm);
                    let sa = (falloff * 115.0).round() as u8;
                    if sa > 0 {
                        blend_pixel(&mut out, px as i32, py as i32, Rgba([0, 0, 0, sa]));
                    }
                }
            }
        }
    }

    // 2. Copy image pixels clipped to anti-aliased rounded rect (row memcpy for interior, SDF only in 4 corners)
    let corner_span = if r <= 0.5 { 0 } else { r.ceil() as u32 + 1 };
    let cx_end = w.saturating_sub(corner_span);
    let cy_end = h.saturating_sub(corner_span);
    let src_raw = img.as_raw();
    let src_stride = (w as usize) * 4;
    let dst_stride = (out_w as usize) * 4;
    let pad_bytes = (pad as usize) * 4;
    let has_any_transparency = src_raw.chunks_exact(4).any(|p| matches!(p, [_, _, _, a] if *a < 255));
    for py in 0..h {
        let dst_y = pad.saturating_add(py);
        let in_corner_y = py < corner_span || py >= cy_end;
        if !has_any_transparency && !in_corner_y {
            let s0 = (py as usize) * src_stride;
            let d0 = (dst_y as usize) * dst_stride + pad_bytes;
            if let (Some(src_row), Some(dst_row)) = (
                src_raw.get(s0..s0 + src_stride),
                out.as_mut().get_mut(d0..d0 + src_stride),
            ) {
                dst_row.copy_from_slice(src_row);
                continue;
            }
        }
        if !has_any_transparency && in_corner_y && cx_end > corner_span {
            let mid_start = (corner_span as usize) * 4;
            let mid_len = ((cx_end - corner_span) as usize) * 4;
            let s0 = (py as usize) * src_stride + mid_start;
            let d0 = (dst_y as usize) * dst_stride + pad_bytes + mid_start;
            if let (Some(src_mid), Some(dst_mid)) = (
                src_raw.get(s0..s0 + mid_len),
                out.as_mut().get_mut(d0..d0 + mid_len),
            ) {
                dst_mid.copy_from_slice(src_mid);
            }
        }
        let fy = dst_y as f32 + 0.5;
        let x_start_end: &[(u32, u32)] = if !has_any_transparency && in_corner_y && cx_end > corner_span {
            &[(0, corner_span), (cx_end, w)]
        } else {
            &[(0, w)]
        };
        for &(x_lo, x_hi) in x_start_end {
            for px in x_lo..x_hi {
                let dst_x = pad.saturating_add(px);
                let src = *img.get_pixel(px, py);
                if !in_corner_y || (px >= corner_span && px < cx_end) {
                    blend_pixel(&mut out, dst_x as i32, dst_y as i32, src);
                } else {
                    let fx_p = dst_x as f32 + 0.5;
                    let d = rounded_rect_sdf(fx_p, fy, cx, cy, hx, hy, r);
                    if d <= -0.5 {
                        blend_pixel(&mut out, dst_x as i32, dst_y as i32, src);
                    } else if d < 0.5 {
                        let cov = (0.5 - d).clamp(0.0, 1.0);
                        let a = (src.0[3] as f32 * cov).round() as u8;
                        if a > 0 {
                            blend_pixel(
                                &mut out,
                                dst_x as i32,
                                dst_y as i32,
                                Rgba([src.0[0], src.0[1], src.0[2], a]),
                            );
                        }
                    }
                }
            }
        }
    }

    // 3. Anti-aliased rounded border around the image (skip strictly interior pixels)
    if bw > 0.25 {
        let bcol = fx.border_color;
        let half_b = bw * 0.5;
        let min_x = (pad as f32 - bw - 1.0).floor().max(0.0) as u32;
        let max_x = (pad as f32 + w as f32 + bw + 1.0).ceil().min(out_w as f32) as u32;
        let min_y = (pad as f32 - bw - 1.0).floor().max(0.0) as u32;
        let max_y = (pad as f32 + h as f32 + bw + 1.0).ceil().min(out_h as f32) as u32;
        let skip_inset = (r.max(0.0) + half_b + 2.0).ceil() as u32;
        let skip_x0 = pad.saturating_add(skip_inset);
        let skip_x1 = pad.saturating_add(w.saturating_sub(skip_inset));
        let skip_y0 = pad.saturating_add(skip_inset);
        let skip_y1 = pad.saturating_add(h.saturating_sub(skip_inset));
        for py in min_y..max_y {
            let fy = py as f32 + 0.5;
            let row_in_interior = py >= skip_y0 && py < skip_y1;
            for px in min_x..max_x {
                if row_in_interior && px >= skip_x0 && px < skip_x1 {
                    continue;
                }
                let fx_p = px as f32 + 0.5;
                let d = rounded_rect_sdf(fx_p, fy, cx, cy, hx, hy, r).abs();
                let cov = (half_b + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (bcol[3] as f32 * cov).round() as u8;
                    if a > 0 {
                        blend_pixel(
                            &mut out,
                            px as i32,
                            py as i32,
                            Rgba([bcol[0], bcol[1], bcol[2], a]),
                        );
                    }
                }
            }
        }
    }

    out
}

fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, src: Rgba<u8>) {
    if src.0[3] == 0 || x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    if src.0[3] == 255 {
        img.put_pixel(x as u32, y as u32, src);
        return;
    }
    let dst = img.get_pixel(x as u32, y as u32).0;
    let sa = src.0[3] as f32 / 255.0;
    let da = 1.0 - sa;
    let out = Rgba([
        (src.0[0] as f32 * sa + dst[0] as f32 * da).round() as u8,
        (src.0[1] as f32 * sa + dst[1] as f32 * da).round() as u8,
        (src.0[2] as f32 * sa + dst[2] as f32 * da).round() as u8,
        (dst[3] as f32 + (255.0 - dst[3] as f32) * sa).round() as u8,
    ]);
    img.put_pixel(x as u32, y as u32, out);
}

fn draw_filled_circle(img: &mut RgbaImage, cx: f32, cy: f32, r: f32, col: Rgba<u8>) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w <= 0 || h <= 0 || !cx.is_finite() || !cy.is_finite() || !r.is_finite() {
        return;
    }
    let min_x = ((cx - r - 1.0).floor() as i32).max(0);
    let max_x = ((cx + r + 1.0).ceil() as i32).min(w - 1);
    let min_y = ((cy - r - 1.0).floor() as i32).max(0);
    let max_y = ((cy + r + 1.0).ceil() as i32).min(h - 1);
    let r2 = r * r;
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let dx = px as f32 - cx;
            let dy = py as f32 - cy;
            if dx * dx + dy * dy <= r2 {
                blend_pixel(img, px, py, col);
            }
        }
    }
}

fn draw_circle_outline(
    img: &mut RgbaImage,
    cx: f32,
    cy: f32,
    r: f32,
    thickness: f32,
    col: Rgba<u8>,
) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w <= 0
        || h <= 0
        || !cx.is_finite()
        || !cy.is_finite()
        || !r.is_finite()
        || !thickness.is_finite()
    {
        return;
    }
    let min_x = ((cx - r - thickness - 1.0).floor() as i32).max(0);
    let max_x = ((cx + r + thickness + 1.0).ceil() as i32).min(w - 1);
    let min_y = ((cy - r - thickness - 1.0).floor() as i32).max(0);
    let max_y = ((cy + r + thickness + 1.0).ceil() as i32).min(h - 1);
    let inner = (r - thickness * 0.5).max(0.0);
    let outer = r + thickness * 0.5;
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let dist = ((px as f32 - cx).powi(2) + (py as f32 - cy).powi(2)).sqrt();
            if dist >= inner && dist <= outer {
                blend_pixel(img, px, py, col);
            }
        }
    }
}

fn draw_thick_line(img: &mut RgbaImage, a: [f32; 2], b: [f32; 2], radius: f32, col: Rgba<u8>) {
    if !a[0].is_finite()
        || !a[1].is_finite()
        || !b[0].is_finite()
        || !b[1].is_finite()
        || !radius.is_finite()
    {
        return;
    }
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = (dx * dx + dy * dy).sqrt();
    if !len.is_finite() {
        return;
    }
    if len < 0.001 {
        draw_filled_circle(img, a[0], a[1], radius, col);
        return;
    }
    let steps = (len * 1.5).ceil().clamp(1.0, 32_768.0) as i32;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let px = a[0] + dx * t;
        let py = a[1] + dy * t;
        draw_filled_circle(img, px, py, radius, col);
    }
}

fn draw_arrow_head_img(img: &mut RgbaImage, a: [f32; 2], b: [f32; 2], width: f32, col: Rgba<u8>) {
    if !a[0].is_finite()
        || !a[1].is_finite()
        || !b[0].is_finite()
        || !b[1].is_finite()
        || !width.is_finite()
    {
        return;
    }
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = (dx * dx + dy * dy).sqrt();
    if !len.is_finite() || len < 2.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;
    let head_len = (width * 4.0).clamp(10.0, 28.0).min(len * 0.65);
    let head_w = head_len * 0.55;
    let base_x = b[0] - ux * head_len;
    let base_y = b[1] - uy * head_len;
    let left = [base_x + px * head_w, base_y + py * head_w];
    let right = [base_x - px * head_w, base_y - py * head_w];
    fill_triangle(img, b, left, right, col);
}

fn fill_triangle(img: &mut RgbaImage, p0: [f32; 2], p1: [f32; 2], p2: [f32; 2], col: Rgba<u8>) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w <= 0 || h <= 0 {
        return;
    }
    let min_x = (p0[0].min(p1[0]).min(p2[0]).floor() as i32).max(0);
    let max_x = (p0[0].max(p1[0]).max(p2[0]).ceil() as i32).min(w - 1);
    let min_y = (p0[1].min(p1[1]).min(p2[1]).floor() as i32).max(0);
    let max_y = (p0[1].max(p1[1]).max(p2[1]).ceil() as i32).min(h - 1);

    let edge = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| -> f32 {
        (c[0] - a[0]) * (b[1] - a[1]) - (c[1] - a[1]) * (b[0] - a[0])
    };
    let area = edge(p0, p1, p2);
    if area.abs() < 0.001 {
        return;
    }
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let p = [x as f32 + 0.5, y as f32 + 0.5];
            let w0 = edge(p1, p2, p);
            let w1 = edge(p2, p0, p);
            let w2 = edge(p0, p1, p);
            if (area > 0.0 && w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0)
                || (area < 0.0 && w0 <= 0.0 && w1 <= 0.0 && w2 <= 0.0)
            {
                blend_pixel(img, x, y, col);
            }
        }
    }
}

fn system_ttf_font() -> Option<&'static FontArc> {
    static FONT_CACHE: OnceLock<Option<FontArc>> = OnceLock::new();
    FONT_CACHE
        .get_or_init(|| {
            let candidates: &[&str] = if cfg!(target_os = "windows") {
                &[
                    r"C:\Windows\Fonts\segoeui.ttf",
                    r"C:\Windows\Fonts\tahoma.ttf",
                    r"C:\Windows\Fonts\arial.ttf",
                ]
            } else if cfg!(target_os = "macos") {
                &[
                    "/System/Library/Fonts/SFNS.ttf",
                    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
                    "/Library/Fonts/Arial.ttf",
                ]
            } else {
                &[
                    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                    "/usr/share/fonts/TTF/DejaVuSans.ttf",
                ]
            };

            for path in candidates {
                if let Ok(bytes) = std::fs::read(path)
                    && let Ok(font) = FontArc::try_from_vec(bytes)
                {
                    return Some(font);
                }
            }
            None
        })
        .as_ref()
}

fn draw_step_badge_text(
    img: &mut RgbaImage,
    cx: f32,
    cy: f32,
    text: &str,
    font_px: f32,
    col: Rgba<u8>,
) {
    if let Some(font) = system_ttf_font() {
        let scale = PxScale::from(font_px);
        let scaled = font.as_scaled(scale);
        let mut total_w = 0.0f32;
        let mut prev_id = None;
        for ch in text.chars() {
            let gid = font.glyph_id(ch);
            if let Some(prev) = prev_id {
                total_w += scaled.kern(prev, gid);
            }
            total_w += scaled.h_advance(gid);
            prev_id = Some(gid);
        }
        let line_h = scaled.ascent() - scaled.descent();
        let start_x = cx - total_w * 0.5;
        let start_y = cy - line_h * 0.5;
        draw_ttf_line(img, font, scale, start_x, start_y, text, col);
        return;
    }

    let scale = 2;
    let text_w = (text.len() as f32) * 6.0 * (scale as f32) - (scale as f32);
    let text_h = 7.0 * (scale as f32);
    draw_bitmap_text(img, cx - text_w * 0.5, cy - text_h * 0.5, text, scale, col);
}

fn draw_rich_text(
    img: &mut RgbaImage,
    x: f32,
    y: f32,
    font_px: f32,
    text: &str,
    col: Rgba<u8>,
) {
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    if let Some(font) = system_ttf_font() {
        let scale = PxScale::from(font_px.clamp(8.0, 96.0));
        let scaled = font.as_scaled(scale);
        let line_step = (scaled.ascent() - scaled.descent() + scaled.line_gap()).max(font_px * 1.15);
        for (idx, line) in text.split('\n').enumerate() {
            draw_ttf_line(img, font, scale, x, y + (idx as f32) * line_step, line, col);
        }
        return;
    }

    let bitmap_scale = ((font_px / 6.0).round() as i32).clamp(2, 6);
    draw_bitmap_text(img, x, y, text, bitmap_scale, col);
}

fn draw_ttf_line(
    img: &mut RgbaImage,
    font: &FontArc,
    scale: PxScale,
    x: f32,
    y: f32,
    line: &str,
    col: Rgba<u8>,
) {
    let scaled = font.as_scaled(scale);
    let mut caret_x = x;
    let baseline_y = y + scaled.ascent();
    let mut prev_id = None;
    let base_alpha = col.0[3] as f32;

    for ch in line.chars() {
        let gid = font.glyph_id(ch);
        if let Some(prev) = prev_id {
            caret_x += scaled.kern(prev, gid);
        }
        let glyph = gid.with_scale_and_position(scale, ab_glyph::point(caret_x, baseline_y));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            let ox = bounds.min.x.floor() as i32;
            let oy = bounds.min.y.floor() as i32;
            outlined.draw(|gx, gy, cov| {
                let a = (cov.clamp(0.0, 1.0) * base_alpha).round() as u8;
                if a > 0 {
                    blend_pixel(
                        img,
                        ox + gx as i32,
                        oy + gy as i32,
                        Rgba([col.0[0], col.0[1], col.0[2], a]),
                    );
                }
            });
        }
        caret_x += scaled.h_advance(gid);
        prev_id = Some(gid);
    }
}

fn draw_bitmap_text(
    img: &mut RgbaImage,
    x: f32,
    y: f32,
    text: &str,
    scale: i32,
    col: Rgba<u8>,
) {
    let mut cx = x.round() as i32;
    let mut cy = y.round() as i32;
    let s = scale.max(1);
    for ch in text.chars() {
        if ch == '\n' {
            cx = x.round() as i32;
            cy += 8 * s;
            continue;
        }
        let glyph = glyph_5x7(ch);
        for (row_idx, &bits) in glyph.iter().enumerate() {
            for col_idx in 0..5 {
                if (bits >> (4 - col_idx)) & 1 == 1 {
                    for dy in 0..s {
                        for dx in 0..s {
                            blend_pixel(
                                img,
                                cx + col_idx * s + dx,
                                cy + (row_idx as i32) * s + dy,
                                col,
                            );
                        }
                    }
                }
            }
        }
        cx += 6 * s;
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageBuffer;

    #[test]
    fn test_annotation_history_undo_redo() {
        let mut hist = AnnotationHistory::new();
        assert!(!hist.undo());
        hist.push(AnnotationItem {
            kind: ToolKind::Rect,
            points: vec![[10.0, 10.0], [50.0, 50.0]],
            color: [255, 0, 0, 255],
            stroke_width: 3.0,
            text: String::new(),
            step_number: 0,
        });
        assert_eq!(hist.items.len(), 1);
        assert!(hist.undo());
        assert_eq!(hist.items.len(), 0);
        assert!(hist.redo());
        assert_eq!(hist.items.len(), 1);
    }

    #[test]
    fn test_render_annotations_draws_arrow_and_badge() {
        let base: RgbaImage = ImageBuffer::from_pixel(100, 100, Rgba([0, 0, 0, 255]));
        let items = vec![
            AnnotationItem {
                kind: ToolKind::Arrow,
                points: vec![[10.0, 10.0], [80.0, 10.0]],
                color: [255, 0, 0, 255],
                stroke_width: 3.0,
                text: String::new(),
                step_number: 0,
            },
            AnnotationItem {
                kind: ToolKind::StepBadge,
                points: vec![[50.0, 50.0]],
                color: [56, 189, 248, 255],
                stroke_width: 3.0,
                text: String::new(),
                step_number: 1,
            },
        ];
        let rendered = render_annotations_to_image(&base, &items);
        assert_eq!(rendered.get_pixel(20, 10).0, [255, 0, 0, 255]);
        assert_ne!(rendered.get_pixel(50, 50).0, [0, 0, 0, 255]);
    }

    #[test]
    fn test_render_annotations_edge_and_degenerate_inputs() {
        let base: RgbaImage = ImageBuffer::from_pixel(32, 32, Rgba([10, 20, 30, 255]));
        let items = vec![
            AnnotationItem {
                kind: ToolKind::Arrow,
                points: vec![],
                color: [255, 0, 0, 255],
                stroke_width: 3.0,
                text: String::new(),
                step_number: 0,
            },
            AnnotationItem {
                kind: ToolKind::Rect,
                points: vec![[5.0, 5.0]],
                color: [0, 255, 0, 255],
                stroke_width: 2.0,
                text: String::new(),
                step_number: 0,
            },
            AnnotationItem {
                kind: ToolKind::Ellipse,
                points: vec![[-100.0, -100.0], [500.0, 500.0]],
                color: [0, 0, 255, 255],
                stroke_width: 4.0,
                text: String::new(),
                step_number: 0,
            },
            AnnotationItem {
                kind: ToolKind::Text,
                points: vec![[2.0, 2.0]],
                color: [255, 255, 255, 255],
                stroke_width: 2.0,
                text: "A\nB".to_string(),
                step_number: 0,
            },
            AnnotationItem {
                kind: ToolKind::Text,
                points: vec![[4.0, 10.0]],
                color: [255, 220, 0, 255],
                stroke_width: 3.0,
                text: "Tiếng Việt\ncó dấu".to_string(),
                step_number: 0,
            },
            AnnotationItem {
                kind: ToolKind::Pixelate,
                points: vec![[f32::NAN, 0.0], [10.0, 10.0]],
                color: [0, 0, 0, 255],
                stroke_width: 2.0,
                text: String::new(),
                step_number: 0,
            },
        ];
        let rendered = render_annotations_to_image(&base, &items);
        assert_eq!(rendered.dimensions(), (32, 32));
    }

    #[test]
    fn test_spotlight_keeps_inside_bright_and_dims_outside() {
        let base: RgbaImage = ImageBuffer::from_pixel(60, 60, Rgba([200, 200, 200, 255]));
        let items = vec![AnnotationItem {
            kind: ToolKind::Spotlight,
            points: vec![[20.0, 20.0], [40.0, 40.0]],
            color: [56, 189, 248, 255],
            stroke_width: 2.0,
            text: String::new(),
            step_number: 0,
        }];
        let rendered = render_annotations_to_image(&base, &items);
        // Inside spotlight stays bright
        assert_eq!(rendered.get_pixel(30, 30).0[0], 200);
        // Outside spotlight is dimmed
        assert!(rendered.get_pixel(5, 5).0[0] < 120);
    }

    #[test]
    fn test_apply_image_effects_clean_card_expands_canvas() {
        let base: RgbaImage = ImageBuffer::from_pixel(100, 80, Rgba([255, 0, 0, 255]));
        let noop = apply_image_effects(&base, &ImageEffects::default());
        assert_eq!(noop.dimensions(), (100, 80));

        let fx = ImageEffects::clean_card();
        let out = apply_image_effects(&base, &fx);
        assert_eq!(out.dimensions(), (100 + fx.padding * 2, 80 + fx.padding * 2));
        // Center pixel stays red
        assert_eq!(out.get_pixel(out.width() / 2, out.height() / 2).0, [255, 0, 0, 255]);
        // Far top-left corner matches background color
        assert_eq!(out.get_pixel(0, 0).0, fx.bg_color);
    }
}
