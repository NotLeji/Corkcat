// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Review markers, preview frame annotations, live media reload, and window
//! bridge handlers for `marker.*` and `review.*` RPCs.

use std::path::{Path, PathBuf};

use concat_doc::model::{
    self, AnnotationShape, Color, Entry, FrameAnnotation, Marker, MarkerId, ReviewTag,
};
use concat_doc::{TICKS_PER_SECOND, Tick, TickDur};
use concat_host::preview::FrameSpec;
use concat_host::review::{export_review_bundle, simplify_freehand};
use concat_host::watch::{MediaWatcher, WatchEvent, reload_media_in_place};
use slint::Color as SlintColor;

use super::*;

/// Window-side review UI state (never persisted in the document).
pub struct ReviewState {
    pub filter: String,
    pub selected_id: Option<String>,
    pub annotating: bool,
    pub tool: String,
    pub color: String,
    pub draft_points: Vec<[f32; 2]>,
    pub status_text: String,
    pub watcher: Option<MediaWatcher>,
}

impl Default for ReviewState {
    fn default() -> Self {
        Self {
            filter: "open".to_owned(),
            selected_id: None,
            annotating: false,
            tool: "freehand".to_owned(),
            color: "#ff3b30".to_owned(),
            draft_points: Vec::new(),
            status_text: String::new(),
            watcher: None,
        }
    }
}

/// Normalized hit radius (fraction of stage size) for the review eraser tool.
const ERASE_RADIUS: f32 = 0.025;

/// Shortest Euclidean distance from point `p` to line segment `a`..`b`.
fn point_to_segment_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len_sq = abx * abx + aby * aby;
    let t = if len_sq > 1e-12 {
        (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = p[0] - (a[0] + t * abx);
    let dy = p[1] - (a[1] + t * aby);
    (dx * dx + dy * dy).sqrt()
}

/// Returns `true` when `pt` falls within `radius` of `shape`'s stroke geometry.
pub fn annotation_hit_test(shape: &AnnotationShape, pt: [f32; 2], radius: f32) -> bool {
    match shape {
        AnnotationShape::Freehand { points } => {
            if points.is_empty() {
                return false;
            }
            if points.len() == 1 {
                return point_to_segment_dist(pt, points[0], points[0]) <= radius;
            }
            points
                .windows(2)
                .any(|seg| point_to_segment_dist(pt, seg[0], seg[1]) <= radius)
        }
        AnnotationShape::Rect { x, y, w, h } => {
            let tl = [*x, *y];
            let tr = [x + w, *y];
            let br = [x + w, y + h];
            let bl = [*x, y + h];
            [(tl, tr), (tr, br), (br, bl), (bl, tl)]
                .iter()
                .any(|&(a, b)| point_to_segment_dist(pt, a, b) <= radius)
        }
        AnnotationShape::Arrow { from, to } => point_to_segment_dist(pt, *from, *to) <= radius,
    }
}

/// Normalizes a stage pixel coordinate `(px, py)` inside `(rx, ry, rw, rh)`
/// and clamps it into the `[0.0, 1.0]` unit square.
pub fn clamp_stage_point(px: f32, py: f32, rx: f32, ry: f32, rw: f32, rh: f32) -> [f32; 2] {
    let nx = if rw > 0.0 { (px - rx) / rw } else { 0.0 };
    let ny = if rh > 0.0 { (py - ry) / rh } else { 0.0 };
    [nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0)]
}

/// Returns `true` when `marker_at` lies within one frame (`frame_ticks`) of `playhead`.
pub fn within_one_frame(playhead: Tick, marker_at: Tick, frame_ticks: i64) -> bool {
    (playhead.get() - marker_at.get()).abs() <= frame_ticks.max(1)
}

/// Finds the closest marker within one frame of `playhead`, if any.
pub fn find_nearby_marker(
    markers: &[Marker],
    playhead: Tick,
    frame_ticks: i64,
) -> Option<MarkerId> {
    markers
        .iter()
        .filter(|m| within_one_frame(playhead, m.at, frame_ticks))
        .min_by_key(|m| (playhead.get() - m.at.get()).abs())
        .map(|m| m.id)
}

/// Converts a normalized `[0..1, 0..1]` [`AnnotationShape`] into SVG path commands
/// in Slint's `0..1000` viewbox.
pub fn annotation_to_svg_commands(shape: &AnnotationShape) -> String {
    match shape {
        AnnotationShape::Freehand { points } => points_to_svg(points),
        AnnotationShape::Rect { x, y, w, h } => {
            let x0 = x.clamp(0.0, 1.0) * 1000.0;
            let y0 = y.clamp(0.0, 1.0) * 1000.0;
            let x1 = (x + w).clamp(0.0, 1.0) * 1000.0;
            let y1 = (y + h).clamp(0.0, 1.0) * 1000.0;
            format!("M {x0:.1} {y0:.1} L {x1:.1} {y0:.1} L {x1:.1} {y1:.1} L {x0:.1} {y1:.1} Z")
        }
        AnnotationShape::Arrow { from, to } => {
            let x0 = from[0].clamp(0.0, 1.0) * 1000.0;
            let y0 = from[1].clamp(0.0, 1.0) * 1000.0;
            let x1 = to[0].clamp(0.0, 1.0) * 1000.0;
            let y1 = to[1].clamp(0.0, 1.0) * 1000.0;
            let dx = x1 - x0;
            let dy = y1 - y0;
            let len = (dx * dx + dy * dy).sqrt().max(1.0);
            let ux = dx / len;
            let uy = dy / len;
            let head = 24.0_f32.min(len * 0.35);
            let wing = head * 0.55;
            let bx = x1 - ux * head;
            let by = y1 - uy * head;
            let lx = bx - uy * wing;
            let ly = by + ux * wing;
            let rx = bx + uy * wing;
            let ry = by - ux * wing;
            format!(
                "M {x0:.1} {y0:.1} L {x1:.1} {y1:.1} M {lx:.1} {ly:.1} L {x1:.1} {y1:.1} L {rx:.1} {ry:.1}"
            )
        }
    }
}

fn points_to_svg(points: &[[f32; 2]]) -> String {
    if points.len() < 2 {
        return String::new();
    }
    let mut out = String::with_capacity(points.len() * 16);
    for (idx, p) in points.iter().enumerate() {
        let x = p[0].clamp(0.0, 1.0) * 1000.0;
        let y = p[1].clamp(0.0, 1.0) * 1000.0;
        if idx == 0 {
            out.push_str(&format!("M {x:.1} {y:.1}"));
        } else {
            out.push_str(&format!(" L {x:.1} {y:.1}"));
        }
    }
    out
}

fn parse_tag(tag: &str) -> Option<ReviewTag> {
    match tag.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "fix" => Some(ReviewTag::Fix),
        "timing" => Some(ReviewTag::Timing),
        "visual" => Some(ReviewTag::Visual),
        "audio" => Some(ReviewTag::Audio),
        other => Some(ReviewTag::Custom(other.to_owned())),
    }
}

fn tag_text(tag: &Option<ReviewTag>) -> String {
    match tag {
        None => String::new(),
        Some(ReviewTag::Fix) => "fix".to_owned(),
        Some(ReviewTag::Timing) => "timing".to_owned(),
        Some(ReviewTag::Visual) => "visual".to_owned(),
        Some(ReviewTag::Audio) => "audio".to_owned(),
        Some(ReviewTag::Custom(s)) => s.clone(),
    }
}

fn parse_hex_color(hex: &str) -> Color {
    let [r, g, b, a] = concat_export::rgba::parse_hex(hex).unwrap_or([255, 59, 48, 255]);
    Color { r, g, b, a }
}

fn slint_color(color: Option<Color>) -> SlintColor {
    let c = color.unwrap_or(Color::rgb(255, 59, 48));
    SlintColor::from_argb_u8(c.a, c.r, c.g, c.b)
}

fn same_project_path(a: &str, b: &str) -> bool {
    let ca = std::fs::canonicalize(a).unwrap_or_else(|_| PathBuf::from(a));
    let cb = std::fs::canonicalize(b).unwrap_or_else(|_| PathBuf::from(b));
    ca == cb
}

impl Studio {
    fn frame_ticks(&self) -> i64 {
        let fps = f64::from(self.frame_rate()).max(1.0);
        ((TICKS_PER_SECOND as f64) / fps).round().max(1.0) as i64
    }

    fn active_markers(&self) -> Vec<Marker> {
        let Some(seq) = doc_view::sequence(self.doc()) else {
            return Vec::new();
        };
        let mut markers: Vec<Marker> = seq
            .markers
            .iter()
            .filter_map(Entry::known)
            .cloned()
            .collect();
        markers.sort_by_key(|m| m.at);
        markers
    }

    /// Publishes the review markers, filter state, and active frame overlay strokes
    /// into Slint's [`Review`] global.
    pub fn publish_review(&self, app: &App) {
        let review = app.global::<Review>();
        let fps = self.frame_rate().max(1.0);
        let markers = self.active_markers();
        let open_count = markers.iter().filter(|m| !m.resolved).count() as i32;
        let resolved_count = markers.iter().filter(|m| m.resolved).count() as i32;
        let total_count = markers.len() as i32;

        let to_item = |m: &Marker| {
            let at_sec = m.at.display_seconds() as f32;
            let len_sec = m.len.display_seconds() as f32;
            ReviewMarkerItem {
                id: m.id.to_string().into(),
                at: at_sec,
                len: len_sec,
                timecode: frames_timecode(at_sec, fps).into(),
                name: m.name.clone().into(),
                tag: tag_text(&m.tag).into(),
                color: slint_color(m.color),
                resolved: m.resolved,
                annotation_count: m.annotations.len() as i32,
            }
        };

        let all_items: Vec<ReviewMarkerItem> = markers.iter().map(to_item).collect();
        let filtered_items: Vec<ReviewMarkerItem> = markers
            .iter()
            .filter(|m| match self.review.filter.as_str() {
                "open" => !m.resolved,
                "resolved" => m.resolved,
                _ => true,
            })
            .map(to_item)
            .collect();

        let playhead_tick = doc_view::tick(f64::from(self.playhead));
        let frame_ticks = self.frame_ticks();
        let mut strokes: Vec<ReviewOverlayStroke> = Vec::new();
        if !self.playing {
            for marker in markers
                .iter()
                .filter(|m| within_one_frame(playhead_tick, m.at, frame_ticks))
            {
                for ann in &marker.annotations {
                    let commands = annotation_to_svg_commands(&ann.shape);
                    if !commands.is_empty() {
                        strokes.push(ReviewOverlayStroke {
                            commands: commands.into(),
                            color: SlintColor::from_argb_u8(
                                ann.color.a,
                                ann.color.r,
                                ann.color.g,
                                ann.color.b,
                            ),
                            width: ann.width,
                        });
                    }
                }
            }
        }

        let draft_commands = if self.review.tool != "eraser" && self.review.draft_points.len() >= 2
        {
            match self.review.tool.as_str() {
                "rect" => {
                    let first = self.review.draft_points[0];
                    let last = *self.review.draft_points.last().unwrap();
                    let x = first[0].min(last[0]);
                    let y = first[1].min(last[1]);
                    let w = (last[0] - first[0]).abs();
                    let h = (last[1] - first[1]).abs();
                    annotation_to_svg_commands(&AnnotationShape::Rect { x, y, w, h })
                }
                "arrow" => {
                    let first = self.review.draft_points[0];
                    let last = *self.review.draft_points.last().unwrap();
                    annotation_to_svg_commands(&AnnotationShape::Arrow {
                        from: first,
                        to: last,
                    })
                }
                _ => points_to_svg(&self.review.draft_points),
            }
        } else {
            String::new()
        };

        let active_marker = find_nearby_marker(&markers, playhead_tick, frame_ticks)
            .and_then(|id| markers.iter().find(|m| m.id == id));
        let active_frame_marker_id = active_marker.map(|m| m.id.to_string()).unwrap_or_default();
        let active_frame_note = active_marker.map(|m| m.name.clone()).unwrap_or_default();
        let active_frame_tag = active_marker
            .map(|m| tag_text(&m.tag))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "fix".to_owned());
        let active_frame_strokes = strokes.len() as i32;
        let brush = parse_hex_color(&self.review.color);

        let source_ref = doc_view::sequence(self.doc())
            .and_then(|s| s.source_ref.clone())
            .unwrap_or_default();

        review.set_all_markers(ModelRc::from(Rc::new(VecModel::from(all_items))));
        review.set_markers(ModelRc::from(Rc::new(VecModel::from(filtered_items))));
        review.set_open_count(open_count);
        review.set_resolved_count(resolved_count);
        review.set_total_count(total_count);
        review.set_filter(self.review.filter.clone().into());
        review.set_selected_id(self.review.selected_id.clone().unwrap_or_default().into());
        review.set_source_ref(source_ref.into());
        review.set_annotating(self.review.annotating);
        review.set_annotate_tool(self.review.tool.clone().into());
        review.set_annotate_color(self.review.color.clone().into());
        review.set_annotate_brush(SlintColor::from_argb_u8(brush.a, brush.r, brush.g, brush.b));
        review.set_active_frame_marker_id(active_frame_marker_id.into());
        review.set_active_frame_note(active_frame_note.into());
        review.set_active_frame_tag(active_frame_tag.into());
        review.set_active_frame_strokes(active_frame_strokes);
        review.set_overlay_strokes(ModelRc::from(Rc::new(VecModel::from(strokes))));
        review.set_draft_stroke_commands(draft_commands.into());
        review.set_status_text(self.review.status_text.clone().into());
    }

    /// Adds a review marker at the current playhead.
    pub fn review_add_marker(&mut self, name: &str, tag: &str) {
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let at = doc_view::tick(f64::from(self.playhead));
        let label = if name.trim().is_empty() {
            t("review.untitledMarker")
        } else {
            name.trim().to_owned()
        };
        let created = self.apply(Command::MarkerAdd {
            sequence,
            at,
            len: TickDur::ZERO,
            name: label,
            color: Some(parse_hex_color(&self.review.color)),
            tag: parse_tag(tag),
            annotations: Vec::new(),
        });
        if let Some(id) = created.and_then(|any| any.typed::<MarkerId>()) {
            self.review.selected_id = Some(id.to_string());
        }
    }

    /// Seeks the playhead to the named marker and selects it.
    pub fn review_jump_to(&mut self, id: &str) {
        let Ok(marker_id) = id.parse::<MarkerId>() else {
            return;
        };
        if let Some(marker) = self
            .active_markers()
            .into_iter()
            .find(|m| m.id == marker_id)
        {
            self.review.selected_id = Some(id.to_owned());
            self.seek(marker.at.display_seconds() as f32);
        }
    }

    /// Toggles the `resolved` flag on a marker.
    pub fn review_toggle_resolved(&mut self, id: &str) {
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let Ok(marker_id) = id.parse::<MarkerId>() else {
            return;
        };
        let Some(existing) = self
            .active_markers()
            .into_iter()
            .find(|m| m.id == marker_id)
        else {
            return;
        };
        self.apply(Command::MarkerUpdate {
            sequence,
            marker: marker_id,
            at: None,
            len: None,
            name: None,
            color: None,
            tag: None,
            resolved: Some(!existing.resolved),
            annotations: None,
        });
    }

    /// Updates a marker's note text.
    pub fn review_update_note(&mut self, id: &str, name: &str) {
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let Ok(marker_id) = id.parse::<MarkerId>() else {
            return;
        };
        self.apply(Command::MarkerUpdate {
            sequence,
            marker: marker_id,
            at: None,
            len: None,
            name: Some(name.to_owned()),
            color: None,
            tag: None,
            resolved: None,
            annotations: None,
        });
    }

    /// Updates a marker's review tag.
    pub fn review_set_tag(&mut self, id: &str, tag: &str) {
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let Ok(marker_id) = id.parse::<MarkerId>() else {
            return;
        };
        self.apply(Command::MarkerUpdate {
            sequence,
            marker: marker_id,
            at: None,
            len: None,
            name: None,
            color: None,
            tag: Some(parse_tag(tag)),
            resolved: None,
            annotations: None,
        });
    }

    /// Removes a marker by id.
    pub fn review_remove_marker(&mut self, id: &str) {
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let Ok(marker_id) = id.parse::<MarkerId>() else {
            return;
        };
        self.apply(Command::MarkerRemove {
            sequence,
            marker: marker_id,
        });
        if self.review.selected_id.as_deref() == Some(id) {
            self.review.selected_id = None;
        }
    }

    /// Clears all annotations on a marker.
    pub fn review_clear_annotations(&mut self, id: &str) {
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let Ok(marker_id) = id.parse::<MarkerId>() else {
            return;
        };
        self.apply(Command::MarkerUpdate {
            sequence,
            marker: marker_id,
            at: None,
            len: None,
            name: None,
            color: None,
            tag: None,
            resolved: None,
            annotations: Some(Vec::new()),
        });
    }

    /// Creates or updates the review comment at the current playhead frame.
    /// When a marker already exists within one frame (e.g. from drawing), its
    /// note and tag are updated in place instead of creating a duplicate.
    pub fn review_save_frame_comment(&mut self, name: &str, tag: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return;
        }
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let playhead_tick = doc_view::tick(f64::from(self.playhead));
        let markers = self.active_markers();
        if let Some(near_id) = find_nearby_marker(&markers, playhead_tick, self.frame_ticks()) {
            self.apply(Command::MarkerUpdate {
                sequence,
                marker: near_id,
                at: None,
                len: None,
                name: Some(trimmed.to_owned()),
                color: None,
                tag: Some(parse_tag(tag)),
                resolved: None,
                annotations: None,
            });
            self.review.selected_id = Some(near_id.to_string());
        } else {
            self.review_add_marker(trimmed, tag);
        }
    }

    /// Clears all frame annotations on markers at the current playhead frame.
    pub fn review_clear_active_frame_annotations(&mut self) {
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let playhead_tick = doc_view::tick(f64::from(self.playhead));
        let frame_ticks = self.frame_ticks();
        for marker in self
            .active_markers()
            .into_iter()
            .filter(|m| within_one_frame(playhead_tick, m.at, frame_ticks))
        {
            if marker.annotations.is_empty() {
                continue;
            }
            self.apply(Command::MarkerUpdate {
                sequence,
                marker: marker.id,
                at: None,
                len: None,
                name: None,
                color: None,
                tag: None,
                resolved: None,
                annotations: Some(Vec::new()),
            });
        }
    }

    /// Erases any frame annotations within [`ERASE_RADIUS`] of `pt` on markers
    /// at the current playhead frame.
    fn erase_annotations_at(&mut self, pt: [f32; 2]) {
        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let playhead_tick = doc_view::tick(f64::from(self.playhead));
        let frame_ticks = self.frame_ticks();
        for marker in self
            .active_markers()
            .into_iter()
            .filter(|m| within_one_frame(playhead_tick, m.at, frame_ticks))
        {
            if marker.annotations.is_empty() {
                continue;
            }
            let before = marker.annotations.len();
            let kept: Vec<FrameAnnotation> = marker
                .annotations
                .into_iter()
                .filter(|ann| !annotation_hit_test(&ann.shape, pt, ERASE_RADIUS))
                .collect();
            if kept.len() != before {
                self.apply(Command::MarkerUpdate {
                    sequence,
                    marker: marker.id,
                    at: None,
                    len: None,
                    name: None,
                    color: None,
                    tag: None,
                    resolved: None,
                    annotations: Some(kept),
                });
            }
        }
    }

    /// Begins a new frame annotation stroke (or erases strokes when the eraser
    /// tool is active) at normalized stage coordinates `(nx, ny)`.
    pub fn review_annotate_down(&mut self, nx: f32, ny: f32) {
        if !self.review.annotating || self.playing {
            return;
        }
        let pt = clamp_stage_point(nx, ny, 0.0, 0.0, 1.0, 1.0);
        self.review.draft_points.clear();
        self.review.draft_points.push(pt);
        if self.review.tool == "eraser" {
            self.erase_annotations_at(pt);
        }
    }

    /// Extends the active frame annotation stroke (or erases along the drag).
    pub fn review_annotate_move(&mut self, nx: f32, ny: f32) {
        if !self.review.annotating || self.review.draft_points.is_empty() {
            return;
        }
        let pt = clamp_stage_point(nx, ny, 0.0, 0.0, 1.0, 1.0);
        if self.review.tool == "eraser" {
            self.erase_annotations_at(pt);
            return;
        }
        if let Some(&last) = self.review.draft_points.last() {
            let dx = pt[0] - last[0];
            let dy = pt[1] - last[1];
            if dx * dx + dy * dy < 1e-6 {
                return;
            }
        }
        self.review.draft_points.push(pt);
    }

    /// Commits the finished frame annotation stroke onto a nearby marker (within
    /// 1 frame) or creates a new marker at the playhead.
    pub fn review_annotate_up(&mut self, nx: f32, ny: f32) {
        if !self.review.annotating || self.review.draft_points.is_empty() {
            return;
        }
        if self.review.tool == "eraser" {
            self.review.draft_points.clear();
            return;
        }
        let end = clamp_stage_point(nx, ny, 0.0, 0.0, 1.0, 1.0);
        self.review.draft_points.push(end);
        let pts = std::mem::take(&mut self.review.draft_points);
        if pts.len() < 2 {
            return;
        }

        let shape = match self.review.tool.as_str() {
            "rect" => {
                let first = pts[0];
                let last = *pts.last().unwrap();
                AnnotationShape::Rect {
                    x: first[0].min(last[0]),
                    y: first[1].min(last[1]),
                    w: (last[0] - first[0]).abs(),
                    h: (last[1] - first[1]).abs(),
                }
            }
            "arrow" => {
                let first = pts[0];
                let last = *pts.last().unwrap();
                AnnotationShape::Arrow {
                    from: first,
                    to: last,
                }
            }
            _ => AnnotationShape::Freehand {
                points: simplify_freehand(&pts, 0.002),
            },
        };

        let ann = FrameAnnotation {
            shape,
            color: parse_hex_color(&self.review.color),
            width: 0.004,
            label: None,
        };

        let Some(sequence) = self.doc().view.showing else {
            return;
        };
        let playhead_tick = doc_view::tick(f64::from(self.playhead));
        let markers = self.active_markers();
        if let Some(near_id) = find_nearby_marker(&markers, playhead_tick, self.frame_ticks()) {
            let mut updated = markers
                .into_iter()
                .find(|m| m.id == near_id)
                .map(|m| m.annotations)
                .unwrap_or_default();
            updated.push(ann);
            self.apply(Command::MarkerUpdate {
                sequence,
                marker: near_id,
                at: None,
                len: None,
                name: None,
                color: None,
                tag: None,
                resolved: None,
                annotations: Some(updated),
            });
            self.review.selected_id = Some(near_id.to_string());
        } else {
            let created = self.apply(Command::MarkerAdd {
                sequence,
                at: playhead_tick,
                len: TickDur::ZERO,
                name: t("review.annotatedFrame"),
                color: Some(parse_hex_color(&self.review.color)),
                tag: Some(ReviewTag::Visual),
                annotations: vec![ann],
            });
            if let Some(id) = created.and_then(|any| any.typed::<MarkerId>()) {
                self.review.selected_id = Some(id.to_string());
            }
        }
    }

    /// Renders annotated PNG snapshots and writes `review.json` into `<project>/review-bundle`.
    pub fn review_export_bundle(&mut self) {
        let Some(session) = self.session.as_ref() else {
            self.notify(&t("review.noOpenProject"), true);
            return;
        };
        let out_dir = PathBuf::from(session.path()).join("review-bundle");
        let only_open = self.review.filter == "open";
        match self.export_review_bundle_to(&out_dir, only_open) {
            Ok(report) => {
                let msg = format!(
                    "Exported {} marker(s) to {}",
                    report.exported_markers,
                    report.out_dir.display()
                );
                self.review.status_text = msg.clone();
                self.notify(&msg, false);
            }
            Err(err) => {
                self.review.status_text = err.clone();
                self.notify(&err, true);
            }
        }
    }

    fn export_review_bundle_to(
        &self,
        out_dir: &Path,
        only_open: bool,
    ) -> Result<concat_host::review::ReviewBundleReport, String> {
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| "no open project".to_owned())?;
        let doc = session.document();
        let showing = doc
            .view
            .showing
            .ok_or_else(|| "project has no active timeline".to_owned())?;
        let sequence = doc
            .sequences
            .get(showing)
            .ok_or_else(|| "active timeline not found".to_owned())?
            .clone();
        let video_path = doc
            .media
            .iter()
            .find(|(_, m)| m.kind == model::MediaKind::Video)
            .map(|(_, m)| PathBuf::from(&m.path));
        let settings = session.frame();
        let width = settings.width.get();
        let height = settings.height.get();
        let mut clips = session.flattened_clips();
        for title in self.host.titles.clips_live(&doc, width, height) {
            if let Some(held) = title.held {
                self.host
                    .monitor
                    .hold_sparse(Path::new(&title.clip.path), held);
            }
            clips.push(title.clip);
        }
        let clips = Arc::new(clips);
        export_review_bundle(
            &sequence,
            video_path.as_deref(),
            only_open,
            out_dir,
            |tick| {
                let time = tick.get() as f64 / TICKS_PER_SECOND as f64;
                let pixels = self.host.monitor.frame(
                    Arc::clone(&clips),
                    &settings,
                    FrameSpec {
                        time,
                        width,
                        height,
                        moving: false,
                        proxy: false,
                        color_space: concat_export::ColorSpace::of(&settings.color),
                        canvas: [
                            settings.canvas.r,
                            settings.canvas.g,
                            settings.canvas.b,
                            settings.canvas.a,
                        ],
                        nearest: false,
                    },
                )?;
                Ok((width, height, pixels))
            },
        )
    }

    /// Opens the latest log file in the OS file manager.
    pub fn review_show_latest_log(&mut self) {
        if let Some(path) = concat_host::logs::current() {
            if let Err(err) = opener::reveal(path) {
                self.notify(&format!("Could not reveal log: {err}"), true);
            }
        } else {
            self.notify(&t("review.noLogFile"), true);
        }
    }

    /// Starts watching external video files in the currently open project for
    /// completed re-renders.
    pub fn start_media_watcher(&mut self) {
        self.stop_media_watcher();
        let targets: Vec<(MediaId, PathBuf)> = self
            .doc()
            .media
            .iter()
            .filter(|(_, m)| m.kind == model::MediaKind::Video && !m.path.is_empty())
            .map(|(id, m)| (id, PathBuf::from(&m.path)))
            .collect();
        if targets.is_empty() {
            return;
        }
        self.review.watcher = Some(MediaWatcher::start(targets, |event| match event {
            WatchEvent::FileReady { media_id, path } => {
                let _ = slint::invoke_from_event_loop(move || {
                    crate::host::Shell::with(|shell, app| {
                        let mut studio = shell.studio.borrow_mut();
                        if let Some(session) = studio.session.as_mut() {
                            match reload_media_in_place(session, media_id, &path) {
                                Ok(outcome) => {
                                    studio.refresh_document();
                                    studio.host.monitor.forget_plan();
                                    studio.host.monitor.clear();
                                    studio.request_preview();
                                    let name = path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("media");
                                    studio.notify(
                                        &format!(
                                            "Reloaded {name} ({} markers kept)",
                                            outcome.markers_preserved
                                        ),
                                        false,
                                    );
                                }
                                Err(err) => {
                                    log::warn!("reload: failed for {}: {err}", path.display());
                                }
                            }
                        }
                        studio.publish(&app, &shell.models);
                    });
                });
            }
        }));
    }

    /// Stops any active media watcher (called on project close).
    pub fn stop_media_watcher(&mut self) {
        if let Some(watcher) = self.review.watcher.take() {
            watcher.stop();
        }
    }

    /// Handles a `marker.*` or `review.*` API request directly on the open
    /// window project, returning `Ok(None)` when the request targets a
    /// different project (so the headless `Api` can serve it).
    pub fn handle_review_rpc(
        &mut self,
        request: &concat_api::Request,
    ) -> Result<Option<concat_api::Reply>, concat_api::ApiError> {
        use concat_api::{
            ApiError, Done, MarkerFilter, MarkerInfo, Reply, Request, ReviewExportResult,
            ReviewIngestResult,
        };

        let open_path = match self.session.as_ref() {
            Some(s) => s.path().to_owned(),
            None => return Ok(None),
        };

        match request {
            Request::MarkerList { path, filter } => {
                if !same_project_path(&open_path, path) {
                    return Ok(None);
                }
                let filter = filter.unwrap_or_default();
                let list = self
                    .active_markers()
                    .into_iter()
                    .filter(|m| match filter {
                        MarkerFilter::Open => !m.resolved,
                        MarkerFilter::Resolved => m.resolved,
                        MarkerFilter::All => true,
                    })
                    .map(|m| MarkerInfo::of(&m))
                    .collect();
                Ok(Some(Reply::Markers(list)))
            }
            Request::MarkerAdd {
                path,
                at,
                len,
                name,
                color,
                tag,
                annotations,
            } => {
                if !same_project_path(&open_path, path) {
                    return Ok(None);
                }
                let sequence = self
                    .doc()
                    .view
                    .showing
                    .ok_or_else(|| ApiError::invalid("project has no active timeline"))?;
                let at_tick = Tick::from_display_seconds(at.max(0.0))
                    .ok_or_else(|| ApiError::invalid("at is out of range"))?;
                let len_dur = match len {
                    Some(s) => TickDur::from_display_seconds(s.max(0.0))
                        .ok_or_else(|| ApiError::invalid("len is out of range"))?,
                    None => TickDur::ZERO,
                };
                let color = color.as_deref().map(parse_hex_color);
                let tag = tag.as_ref().map(concat_api::ReviewTag::doc);
                let annotations = annotations
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .map(concat_api::FrameAnnotation::doc)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(ApiError::invalid)?;
                let created = self
                    .apply(Command::MarkerAdd {
                        sequence,
                        at: at_tick,
                        len: len_dur,
                        name: name.clone(),
                        color,
                        tag,
                        annotations,
                    })
                    .and_then(|any| any.typed::<MarkerId>())
                    .ok_or_else(|| ApiError::failed("marker creation failed"))?;
                let marker = self
                    .active_markers()
                    .into_iter()
                    .find(|m| m.id == created)
                    .ok_or_else(|| ApiError::failed("created marker not found"))?;
                Ok(Some(Reply::Marker(MarkerInfo::of(&marker))))
            }
            Request::MarkerUpdate {
                path,
                marker,
                at,
                len,
                name,
                color,
                tag,
                resolved,
                annotations,
            } => {
                if !same_project_path(&open_path, path) {
                    return Ok(None);
                }
                let sequence = self
                    .doc()
                    .view
                    .showing
                    .ok_or_else(|| ApiError::invalid("project has no active timeline"))?;
                let marker_id: MarkerId = marker
                    .parse()
                    .map_err(|e| ApiError::invalid(format!("invalid marker id: {e}")))?;
                let at_tick = at
                    .map(|s| {
                        Tick::from_display_seconds(s.max(0.0))
                            .ok_or_else(|| ApiError::invalid("at is out of range"))
                    })
                    .transpose()?;
                let len_dur = len
                    .map(|s| {
                        TickDur::from_display_seconds(s.max(0.0))
                            .ok_or_else(|| ApiError::invalid("len is out of range"))
                    })
                    .transpose()?;
                let color = color
                    .as_ref()
                    .map(|opt| opt.as_deref().map(parse_hex_color));
                let tag = tag
                    .as_ref()
                    .map(|opt| opt.as_ref().map(concat_api::ReviewTag::doc));
                let annotations = annotations
                    .as_ref()
                    .map(|list| {
                        list.iter()
                            .map(concat_api::FrameAnnotation::doc)
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()
                    .map_err(ApiError::invalid)?;
                self.apply(Command::MarkerUpdate {
                    sequence,
                    marker: marker_id,
                    at: at_tick,
                    len: len_dur,
                    name: name.clone(),
                    color,
                    tag,
                    resolved: *resolved,
                    annotations,
                });
                let updated = self
                    .active_markers()
                    .into_iter()
                    .find(|m| m.id == marker_id)
                    .ok_or_else(|| ApiError::failed("updated marker not found"))?;
                Ok(Some(Reply::Marker(MarkerInfo::of(&updated))))
            }
            Request::MarkerRemove { path, marker } => {
                if !same_project_path(&open_path, path) {
                    return Ok(None);
                }
                let sequence = self
                    .doc()
                    .view
                    .showing
                    .ok_or_else(|| ApiError::invalid("project has no active timeline"))?;
                let marker_id: MarkerId = marker
                    .parse()
                    .map_err(|e| ApiError::invalid(format!("invalid marker id: {e}")))?;
                self.apply(Command::MarkerRemove {
                    sequence,
                    marker: marker_id,
                });
                Ok(Some(Reply::Done(Done {})))
            }
            Request::ReviewExport {
                path,
                out_dir,
                only_open,
            } => {
                if !same_project_path(&open_path, path) {
                    return Ok(None);
                }
                let target = out_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(&open_path).join("review-bundle"));
                let report = self
                    .export_review_bundle_to(&target, only_open.unwrap_or(true))
                    .map_err(ApiError::failed)?;
                Ok(Some(Reply::ReviewExport(ReviewExportResult {
                    out_dir: report.out_dir.to_string_lossy().into_owned(),
                    json_path: report.json_path.to_string_lossy().into_owned(),
                    exported_markers: report.exported_markers,
                    frame_paths: report
                        .frame_paths
                        .into_iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect(),
                })))
            }
            Request::ReviewIngest {
                video_path,
                source_ref,
                project_name,
            } => {
                let matches_open = if let Some(want) = source_ref.as_deref() {
                    doc_view::sequence(self.doc()).and_then(|s| s.source_ref.as_deref())
                        == Some(want)
                } else {
                    let stem = Path::new(video_path)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
                    let want = project_name.as_deref().unwrap_or(stem);
                    !want.is_empty() && self.project_name.eq_ignore_ascii_case(want)
                };
                if !matches_open {
                    return Ok(None);
                }
                let probed = media::probe(video_path)
                    .map_err(ApiError::failed)?
                    .to_new_media();
                let sequence = self
                    .doc()
                    .view
                    .showing
                    .ok_or_else(|| ApiError::invalid("project has no active timeline"))?;
                let existing_clip: Option<ItemId> =
                    self.doc()
                        .lanes
                        .index()
                        .of(sequence)
                        .find_map(|(lane_id, _)| {
                            self.doc()
                                .items
                                .index()
                                .on_lane(lane_id)
                                .find_map(|(item_id, _, _)| {
                                    let item = self.doc().items.get(item_id)?;
                                    matches!(item.content, Content::Media(_)).then_some(item_id)
                                })
                        });
                let (media_id, clip_id) = if let Some(clip) = existing_clip {
                    self.apply(Command::ReplaceClipMedia {
                        item: clip,
                        file: probed,
                        enhanced: false,
                        copy_start: TickDur::ZERO,
                        source_start: Some(Tick::ZERO),
                    });
                    let media_id = self
                        .doc()
                        .items
                        .get(clip)
                        .and_then(|item| match &item.content {
                            Content::Media(cut) => Some(cut.media.to_string()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    (media_id, clip.to_string())
                } else {
                    let media_id = self
                        .apply(Command::AddMedia { media: probed })
                        .and_then(|any| any.typed::<MediaId>())
                        .ok_or_else(|| ApiError::failed("AddMedia did not return a media id"))?;
                    let clip_id = self
                        .apply(Command::AddClipAtFirstFree {
                            media: media_id,
                            start: Tick::ZERO,
                        })
                        .and_then(|any| any.typed::<ItemId>())
                        .ok_or_else(|| {
                            ApiError::failed("AddClipAtFirstFree did not return a clip id")
                        })?;
                    (media_id.to_string(), clip_id.to_string())
                };
                if let Some(src) = source_ref {
                    self.apply(Command::SetSequenceSourceRef {
                        sequence,
                        source_ref: Some(src.clone()),
                    });
                }
                self.host.monitor.forget_plan();
                self.host.monitor.clear();
                self.request_preview();
                self.start_media_watcher();
                let stored_source_ref =
                    doc_view::sequence(self.doc()).and_then(|s| s.source_ref.clone());
                Ok(Some(Reply::ReviewIngest(ReviewIngestResult {
                    project_path: open_path,
                    media_id,
                    clip_id,
                    created: false,
                    source_ref: stored_source_ref,
                })))
            }
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_stage_point_normalizes_and_clamps_to_unit_square() {
        assert_eq!(
            clamp_stage_point(50.0, 25.0, 0.0, 0.0, 100.0, 50.0),
            [0.5, 0.5]
        );
        assert_eq!(
            clamp_stage_point(-10.0, 999.0, 0.0, 0.0, 100.0, 50.0),
            [0.0, 1.0]
        );
    }

    #[test]
    fn find_nearby_marker_snaps_within_one_frame() {
        let frame = TICKS_PER_SECOND / 30;
        let playhead = Tick::new(frame * 10);
        let near = Tick::new(frame * 10 + frame / 2);
        let far = Tick::new(frame * 13);
        assert!(within_one_frame(playhead, near, frame));
        assert!(!within_one_frame(playhead, far, frame));
    }

    #[test]
    fn annotation_hit_test_matches_freehand_rect_and_arrow() {
        let freehand = AnnotationShape::Freehand {
            points: vec![[0.1, 0.1], [0.5, 0.1]],
        };
        assert!(annotation_hit_test(&freehand, [0.3, 0.11], 0.025));
        assert!(!annotation_hit_test(&freehand, [0.3, 0.2], 0.025));

        let rect = AnnotationShape::Rect {
            x: 0.2,
            y: 0.2,
            w: 0.4,
            h: 0.3,
        };
        assert!(annotation_hit_test(&rect, [0.2, 0.35], 0.025));
        assert!(!annotation_hit_test(&rect, [0.4, 0.35], 0.025));

        let arrow = AnnotationShape::Arrow {
            from: [0.1, 0.8],
            to: [0.9, 0.8],
        };
        assert!(annotation_hit_test(&arrow, [0.5, 0.81], 0.025));
        assert!(!annotation_hit_test(&arrow, [0.5, 0.5], 0.025));
    }
}
