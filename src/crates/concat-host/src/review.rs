// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Annotated frame rasterizer and review bundle exporter.

use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use concat_doc::model::{AnnotationShape, Entry, FrameAnnotation, Marker, ReviewTag, Sequence};
use concat_doc::{TICKS_PER_SECOND, Tick};
use serde::Serialize;
use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Rect, Stroke, Transform};

/// Summary of an exported review bundle (`review.json` plus annotated frame PNGs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewBundleReport {
    /// Directory containing the bundle.
    pub out_dir: PathBuf,
    /// Path to the written `review.json` manifest.
    pub json_path: PathBuf,
    /// Number of markers exported into the bundle.
    pub exported_markers: usize,
    /// Paths to the rendered annotated PNG frames.
    pub frame_paths: Vec<PathBuf>,
}

/// Draw normalized `[0.0..=1.0]` review annotations onto a straight-alpha RGBA8 frame buffer.
pub fn draw_annotations_on_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    annotations: &[FrameAnnotation],
) {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || annotations.is_empty() || rgba.len() != expected {
        return;
    }

    premultiply_rgba(rgba);
    if let Some(mut pixmap) = PixmapMut::from_bytes(rgba, width, height) {
        let wf = width as f32;
        let hf = height as f32;
        let min_dim = wf.min(hf);
        for ann in annotations {
            if !ann.width.is_finite() || ann.width <= 0.0 {
                continue;
            }
            let stroke_w = (ann.width * min_dim).max(1.0);
            let mut paint = Paint::default();
            paint.set_color(tiny_skia::Color::from_rgba8(
                ann.color.r,
                ann.color.g,
                ann.color.b,
                ann.color.a,
            ));
            paint.anti_alias = true;

            let stroke = Stroke {
                width: stroke_w,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };

            let path = match &ann.shape {
                AnnotationShape::Freehand { points } => {
                    let clean: Vec<[f32; 2]> = points
                        .iter()
                        .copied()
                        .filter(|p| p[0].is_finite() && p[1].is_finite())
                        .map(|p| [p[0].clamp(0.0, 1.0) * wf, p[1].clamp(0.0, 1.0) * hf])
                        .collect();
                    if clean.len() < 2 {
                        None
                    } else {
                        let mut pb = PathBuilder::new();
                        pb.move_to(clean[0][0], clean[0][1]);
                        for pt in &clean[1..] {
                            pb.line_to(pt[0], pt[1]);
                        }
                        pb.finish()
                    }
                }
                AnnotationShape::Rect { x, y, w, h } => {
                    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
                        None
                    } else {
                        let x0 = x.clamp(0.0, 1.0) * wf;
                        let y0 = y.clamp(0.0, 1.0) * hf;
                        let x1 = (x + w).clamp(0.0, 1.0) * wf;
                        let y1 = (y + h).clamp(0.0, 1.0) * hf;
                        let (l, r) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
                        let (t, b) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
                        Rect::from_ltrb(l, t, r, b).map(PathBuilder::from_rect)
                    }
                }
                AnnotationShape::Arrow { from, to } => {
                    if !from[0].is_finite()
                        || !from[1].is_finite()
                        || !to[0].is_finite()
                        || !to[1].is_finite()
                    {
                        None
                    } else {
                        let x0 = from[0].clamp(0.0, 1.0) * wf;
                        let y0 = from[1].clamp(0.0, 1.0) * hf;
                        let x1 = to[0].clamp(0.0, 1.0) * wf;
                        let y1 = to[1].clamp(0.0, 1.0) * hf;
                        let dx = x1 - x0;
                        let dy = y1 - y0;
                        let len = (dx * dx + dy * dy).sqrt();
                        if len < 1e-3 {
                            None
                        } else {
                            let mut pb = PathBuilder::new();
                            pb.move_to(x0, y0);
                            pb.line_to(x1, y1);
                            let angle = dy.atan2(dx);
                            let head = (stroke_w * 3.5).max(8.0).min(len * 0.5);
                            let spread = 0.5_f32;
                            pb.move_to(x1, y1);
                            pb.line_to(
                                x1 - head * (angle - spread).cos(),
                                y1 - head * (angle - spread).sin(),
                            );
                            pb.move_to(x1, y1);
                            pb.line_to(
                                x1 - head * (angle + spread).cos(),
                                y1 - head * (angle + spread).sin(),
                            );
                            pb.finish()
                        }
                    }
                }
            };

            if let Some(path) = path {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
    }
    unpremultiply_rgba(rgba);
}

fn premultiply_rgba(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a == 255 {
            continue;
        }
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            continue;
        }
        px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
        px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
        px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
    }
}

fn unpremultiply_rgba(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3] as u16;
        if a == 0 || a == 255 {
            continue;
        }
        px[0] = ((px[0] as u16 * 255 + a / 2) / a).min(255) as u8;
        px[1] = ((px[1] as u16 * 255 + a / 2) / a).min(255) as u8;
        px[2] = ((px[2] as u16 * 255 + a / 2) / a).min(255) as u8;
    }
}

/// Simplify a normalized freehand stroke with Ramer-Douglas-Peucker.
pub fn simplify_freehand(points: &[[f32; 2]], epsilon: f32) -> Vec<[f32; 2]> {
    let clean: Vec<[f32; 2]> = points
        .iter()
        .copied()
        .filter(|p| p[0].is_finite() && p[1].is_finite())
        .map(|p| [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)])
        .collect();
    if clean.len() <= 2 || !epsilon.is_finite() || epsilon <= 0.0 {
        return clean;
    }
    let mut keep = vec![false; clean.len()];
    keep[0] = true;
    keep[clean.len() - 1] = true;
    rdp(&clean, 0, clean.len() - 1, epsilon * epsilon, &mut keep);
    clean
        .into_iter()
        .zip(keep)
        .filter_map(|(pt, k)| k.then_some(pt))
        .collect()
}

fn rdp(pts: &[[f32; 2]], start: usize, end: usize, eps_sq: f32, keep: &mut [bool]) {
    if end <= start + 1 {
        return;
    }
    let a = pts[start];
    let b = pts[end];
    let mut max_dist_sq = 0.0_f32;
    let mut index = start;
    for (i, &p) in pts.iter().enumerate().take(end).skip(start + 1) {
        let d_sq = point_segment_dist_sq(p, a, b);
        if d_sq > max_dist_sq {
            max_dist_sq = d_sq;
            index = i;
        }
    }
    if max_dist_sq > eps_sq {
        keep[index] = true;
        rdp(pts, start, index, eps_sq, keep);
        rdp(pts, index, end, eps_sq, keep);
    }
}

fn point_segment_dist_sq(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-12 {
        let ex = p[0] - a[0];
        let ey = p[1] - a[1];
        return ex * ex + ey * ey;
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = a[0] + t * dx;
    let proj_y = a[1] + t * dy;
    let ex = p[0] - proj_x;
    let ey = p[1] - proj_y;
    ex * ex + ey * ey
}

#[derive(Serialize)]
struct ReviewBundleJson {
    sequence: String,
    source_ref: Option<String>,
    video_path: Option<String>,
    only_open: bool,
    markers: Vec<ReviewMarkerJson>,
}

#[derive(Serialize)]
struct ReviewMarkerJson {
    id: String,
    at_seconds: f64,
    len_seconds: f64,
    name: String,
    tag: Option<String>,
    resolved: bool,
    frame_path: String,
    annotations: Vec<ReviewAnnotationJson>,
}

#[derive(Serialize)]
struct ReviewAnnotationJson {
    kind: &'static str,
    bounds: [f32; 4],
    label: Option<String>,
}

fn tag_label(tag: &ReviewTag) -> String {
    match tag {
        ReviewTag::Fix => "fix".to_owned(),
        ReviewTag::Timing => "timing".to_owned(),
        ReviewTag::Visual => "visual".to_owned(),
        ReviewTag::Audio => "audio".to_owned(),
        ReviewTag::Custom(s) => s.clone(),
    }
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Export review markers and annotated PNG snapshots into `out_dir`.
pub fn export_review_bundle<F>(
    sequence: &Sequence,
    video_path: Option<&Path>,
    only_open: bool,
    out_dir: &Path,
    mut render_frame: F,
) -> Result<ReviewBundleReport, String>
where
    F: FnMut(Tick) -> Result<(u32, u32, Vec<u8>), String>,
{
    let mut op = concat_log::op!("review");
    let mut markers: Vec<&Marker> = sequence
        .markers
        .iter()
        .filter_map(Entry::known)
        .filter(|m| !only_open || !m.resolved)
        .collect();
    markers.sort_by_key(|m| m.at);

    let frames_dir = out_dir.join("frames");
    if let Err(e) = fs::create_dir_all(&frames_dir) {
        let msg = format!("{}: {e}", frames_dir.display());
        op.failed(&msg);
        return Err(msg);
    }

    op.step("render frames");
    let mut frame_paths = Vec::with_capacity(markers.len());
    let mut entries = Vec::with_capacity(markers.len());

    for (idx, marker) in markers.iter().enumerate() {
        let at_seconds = marker.at.get() as f64 / TICKS_PER_SECOND as f64;
        let len_seconds = marker.len.get() as f64 / TICKS_PER_SECOND as f64;
        let (width, height, mut rgba) = match render_frame(marker.at) {
            Ok(frame) => frame,
            Err(err) => {
                op.failed(&err);
                return Err(err);
            }
        };
        draw_annotations_on_rgba(&mut rgba, width, height, &marker.annotations);
        let file_name = format!("marker-{:02}-{at_seconds:.3}s.png", idx + 1);
        let frame_path = frames_dir.join(&file_name);
        if let Err(err) = write_png(&frame_path, width, height, &rgba) {
            op.failed(&err);
            return Err(err);
        }
        frame_paths.push(frame_path.clone());
        let annotations = marker
            .annotations
            .iter()
            .map(|ann| ReviewAnnotationJson {
                kind: match &ann.shape {
                    AnnotationShape::Freehand { .. } => "freehand",
                    AnnotationShape::Rect { .. } => "rect",
                    AnnotationShape::Arrow { .. } => "arrow",
                },
                bounds: ann.normalized_bounds(),
                label: ann.label.clone(),
            })
            .collect();
        entries.push(ReviewMarkerJson {
            id: marker.id.to_string(),
            at_seconds,
            len_seconds,
            name: marker.name.clone(),
            tag: marker.tag.as_ref().map(tag_label),
            resolved: marker.resolved,
            frame_path: format!("frames/{file_name}"),
            annotations,
        });
    }

    op.step("write json");
    let json_path = out_dir.join("review.json");
    let bundle = ReviewBundleJson {
        sequence: sequence.name.clone(),
        source_ref: sequence.source_ref.clone(),
        video_path: video_path.map(|p| p.display().to_string()),
        only_open,
        markers: entries,
    };
    let text = match serde_json::to_string_pretty(&bundle) {
        Ok(s) => s,
        Err(e) => {
            let msg = e.to_string();
            op.failed(&msg);
            return Err(msg);
        }
    };
    if let Err(e) = fs::write(&json_path, text) {
        let msg = format!("{}: {e}", json_path.display());
        op.failed(&msg);
        return Err(msg);
    }

    let exported_markers = markers.len();
    op.done(format_args!(
        "{exported_markers} markers, {} frames",
        frame_paths.len()
    ));

    Ok(ReviewBundleReport {
        out_dir: out_dir.to_path_buf(),
        json_path,
        exported_markers,
        frame_paths,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use concat_doc::TickDur;
    use concat_doc::model::{Color, Frame, MarkerId};

    #[test]
    fn draw_annotations_paints_pixels_and_ignores_degenerate_strokes() {
        let mut buf = vec![0u8; 64 * 64 * 4];
        for px in buf.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let annotations = vec![
            FrameAnnotation {
                shape: AnnotationShape::Rect {
                    x: 0.2,
                    y: 0.2,
                    w: 0.5,
                    h: 0.5,
                },
                color: Color::rgb(255, 0, 0),
                width: 0.03,
                label: None,
            },
            FrameAnnotation {
                shape: AnnotationShape::Freehand {
                    points: vec![[f32::NAN, 0.5]],
                },
                color: Color::rgb(0, 255, 0),
                width: 0.02,
                label: None,
            },
        ];
        draw_annotations_on_rgba(&mut buf, 64, 64, &annotations);
        assert!(buf.chunks_exact(4).any(|px| px[0] > 200 && px[1] == 0));
    }

    #[test]
    fn simplify_freehand_collapses_collinear_points() {
        let pts: Vec<[f32; 2]> = (0..=20).map(|i| [i as f32 / 20.0, 0.5]).collect();
        let simplified = simplify_freehand(&pts, 0.002);
        assert_eq!(simplified.len(), 2);
    }

    #[test]
    fn export_review_bundle_writes_json_and_pngs_filtering_resolved() {
        let tmp = tempfile::tempdir().unwrap();
        let mut seq = Sequence::new("Review", Frame::hd());
        seq.source_ref = Some("scenes/hero.html".into());
        let id1: MarkerId = concat_doc::commands::placeholder();
        seq.markers.push(Entry::Known(Marker {
            id: id1,
            at: Tick::new(2 * TICKS_PER_SECOND),
            len: TickDur::ZERO,
            name: "Fix glow".into(),
            color: Some(Color::rgb(255, 0, 0)),
            tag: Some(ReviewTag::Visual),
            resolved: false,
            annotations: vec![FrameAnnotation {
                shape: AnnotationShape::Rect {
                    x: 0.1,
                    y: 0.1,
                    w: 0.3,
                    h: 0.3,
                },
                color: Color::rgb(255, 0, 0),
                width: 0.02,
                label: Some("glow".into()),
            }],
            residual: Default::default(),
        }));
        let report = export_review_bundle(
            &seq,
            Some(Path::new("out/hero.mp4")),
            true,
            tmp.path(),
            |_| Ok((32, 32, vec![255u8; 32 * 32 * 4])),
        )
        .expect("export bundle");
        assert_eq!(report.exported_markers, 1);
        assert_eq!(report.frame_paths.len(), 1);
        assert!(report.json_path.is_file());
        assert!(report.frame_paths[0].is_file());
    }
}
