// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Transactional marker and sequence source reference commands.

use crate::id::TypedId;
use crate::model::{
    AnnotationShape, Color, Entry, FrameAnnotation, Marker, MarkerId, Residual, ReviewTag,
    SequenceId,
};
use crate::time::{Tick, TickDur};

use super::{CommandError, Ed, refuse};

fn sanitize_annotations(raw: &[FrameAnnotation]) -> Result<Vec<FrameAnnotation>, CommandError> {
    let mut out = Vec::with_capacity(raw.len());
    for ann in raw {
        if !ann.width.is_finite() || ann.width <= 0.0 {
            return refuse("Annotation width must be finite and greater than zero.");
        }
        let shape = match &ann.shape {
            AnnotationShape::Freehand { points } => {
                let mut clamped = Vec::with_capacity(points.len());
                for &[x, y] in points {
                    if !x.is_finite() || !y.is_finite() {
                        return refuse("Annotation coordinates must be finite.");
                    }
                    clamped.push([x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)]);
                }
                AnnotationShape::Freehand { points: clamped }
            }
            AnnotationShape::Rect { x, y, w, h } => {
                if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
                    return refuse("Annotation rectangle coordinates must be finite.");
                }
                let cx = x.clamp(0.0, 1.0);
                let cy = y.clamp(0.0, 1.0);
                let cw = w.clamp(0.0, 1.0 - cx);
                let ch = h.clamp(0.0, 1.0 - cy);
                AnnotationShape::Rect {
                    x: cx,
                    y: cy,
                    w: cw,
                    h: ch,
                }
            }
            AnnotationShape::Arrow { from, to } => {
                if !from[0].is_finite()
                    || !from[1].is_finite()
                    || !to[0].is_finite()
                    || !to[1].is_finite()
                {
                    return refuse("Annotation arrow coordinates must be finite.");
                }
                AnnotationShape::Arrow {
                    from: [from[0].clamp(0.0, 1.0), from[1].clamp(0.0, 1.0)],
                    to: [to[0].clamp(0.0, 1.0), to[1].clamp(0.0, 1.0)],
                }
            }
        };
        out.push(FrameAnnotation {
            shape,
            color: ann.color,
            width: ann.width,
            label: ann.label.clone(),
        });
    }
    Ok(out)
}

impl Ed<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn marker_add(
        &mut self,
        sequence: SequenceId,
        at: Tick,
        len: TickDur,
        name: &str,
        color: Option<Color>,
        tag: Option<ReviewTag>,
        annotations: &[FrameAnnotation],
    ) -> Result<(), CommandError> {
        if self.d.sequences.get(sequence).is_none() {
            return Err(CommandError::Gone {
                what: "sequence",
                id: sequence.any(),
            });
        }
        let clean = sanitize_annotations(annotations)?;
        let id: MarkerId = self.mint()?;
        let marker = Marker {
            id,
            at,
            len,
            name: name.to_owned(),
            color,
            tag,
            resolved: false,
            annotations: clean,
            residual: Residual::default(),
        };
        self.d
            .sequences
            .update(sequence, |seq| seq.markers.push(Entry::Known(marker)))?;
        self.out.created = Some(id.any());
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn marker_update(
        &mut self,
        sequence: SequenceId,
        marker: MarkerId,
        at: Option<Tick>,
        len: Option<TickDur>,
        name: Option<&str>,
        color: Option<Option<Color>>,
        tag: Option<Option<ReviewTag>>,
        resolved: Option<bool>,
        annotations: Option<&[FrameAnnotation]>,
    ) -> Result<(), CommandError> {
        let Some(seq) = self.d.sequences.get(sequence) else {
            return Err(CommandError::Gone {
                what: "sequence",
                id: sequence.any(),
            });
        };
        let Some(existing) = seq
            .markers
            .iter()
            .filter_map(Entry::known)
            .find(|m| m.id == marker)
        else {
            return Err(CommandError::Gone {
                what: "marker",
                id: marker.any(),
            });
        };
        let clean_annotations = match annotations {
            Some(raw) => Some(sanitize_annotations(raw)?),
            None => None,
        };
        let mut updated = existing.clone();
        if let Some(v) = at {
            updated.at = v;
        }
        if let Some(v) = len {
            updated.len = v;
        }
        if let Some(v) = name {
            updated.name = v.to_owned();
        }
        if let Some(v) = color {
            updated.color = v;
        }
        if let Some(v) = tag {
            updated.tag = v;
        }
        if let Some(v) = resolved {
            updated.resolved = v;
        }
        if let Some(v) = clean_annotations {
            updated.annotations = v;
        }
        if updated == *existing {
            return Ok(());
        }
        self.d.sequences.update(sequence, |seq| {
            for entry in &mut seq.markers {
                if let Entry::Known(m) = entry
                    && m.id == marker
                {
                    *m = updated;
                    break;
                }
            }
        })?;
        Ok(())
    }

    pub(crate) fn marker_remove(
        &mut self,
        sequence: SequenceId,
        marker: MarkerId,
    ) -> Result<(), CommandError> {
        let Some(seq) = self.d.sequences.get(sequence) else {
            return Err(CommandError::Gone {
                what: "sequence",
                id: sequence.any(),
            });
        };
        let exists = seq
            .markers
            .iter()
            .filter_map(Entry::known)
            .any(|m| m.id == marker);
        if !exists {
            return Err(CommandError::Gone {
                what: "marker",
                id: marker.any(),
            });
        }
        self.d.sequences.update(sequence, |seq| {
            seq.markers
                .retain(|entry| entry.known().is_none_or(|m| m.id != marker));
        })?;
        Ok(())
    }

    pub(crate) fn set_sequence_source_ref(
        &mut self,
        sequence: SequenceId,
        source_ref: Option<&str>,
    ) -> Result<(), CommandError> {
        let Some(seq) = self.d.sequences.get(sequence) else {
            return Err(CommandError::Gone {
                what: "sequence",
                id: sequence.any(),
            });
        };
        let next = source_ref.map(str::to_owned);
        if seq.source_ref == next {
            return Ok(());
        }
        self.d
            .sequences
            .update(sequence, |seq| seq.source_ref = next)?;
        Ok(())
    }
}
