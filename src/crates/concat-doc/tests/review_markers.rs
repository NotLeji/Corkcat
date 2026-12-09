// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Integration tests for review markers, frame annotations, and sequence source_ref.

use concat_doc::file::{read, write};
use concat_doc::model::{
    AnnotationShape, Color, Entry, Frame, FrameAnnotation, Marker, MarkerId, Model, ReviewTag,
    Sequence, SequenceId,
};
use concat_doc::{Document, Origin, TICKS_PER_SECOND, Tick, TickDur};

#[test]
fn marker_review_fields_and_source_ref_round_trip() {
    let doc = Document::<Model>::new();
    let mut draft = doc.begin("add review marker", Origin(0));
    let seq_id: SequenceId = draft.mint().unwrap();
    let marker_id: MarkerId = draft.mint().unwrap();
    let annotation = FrameAnnotation {
        shape: AnnotationShape::Freehand {
            points: vec![[0.1, 0.2], [0.5, 0.2], [0.5, 0.6], [0.1, 0.6]],
        },
        color: Color::rgb(255, 51, 51),
        width: 0.004,
        label: Some("headline clipped".into()),
    };
    let bounds = annotation.normalized_bounds();
    assert!((bounds[0] - 0.1).abs() < 1e-6);
    assert!((bounds[1] - 0.2).abs() < 1e-6);
    assert!((bounds[2] - 0.4).abs() < 1e-6);
    assert!((bounds[3] - 0.4).abs() < 1e-6);

    let mut seq = Sequence::new("Review", Frame::hd());
    seq.source_ref = Some("scenes/intro.html".into());
    seq.markers.push(Entry::Known(Marker {
        id: marker_id,
        at: Tick::new(4 * TICKS_PER_SECOND),
        len: TickDur::new(2 * TICKS_PER_SECOND),
        name: "Text overlaps badge".into(),
        color: Some(Color::rgb(255, 51, 51)),
        tag: Some(ReviewTag::Visual),
        resolved: false,
        annotations: vec![annotation],
        residual: Default::default(),
    }));
    draft.sequences.insert(seq_id, seq).unwrap();
    draft.view.showing = Some(seq_id);
    draft.view.tabs.push(seq_id);

    let commit = draft.commit().expect("valid commit");
    let text = write(commit.document());
    let opened = read(text.as_bytes()).expect("reopen");
    assert!(
        opened.notes.is_empty(),
        "unexpected open notes: {:?}",
        opened.notes
    );

    let seq = opened.document.sequences.get(seq_id).unwrap();
    assert_eq!(seq.source_ref.as_deref(), Some("scenes/intro.html"));
    let marker = seq.markers[0].known().unwrap();
    assert_eq!(marker.tag, Some(ReviewTag::Visual));
    assert!(!marker.resolved);
    assert_eq!(marker.annotations.len(), 1);
    assert_eq!(
        marker.annotations[0].label.as_deref(),
        Some("headline clipped")
    );
}

#[test]
fn legacy_marker_without_review_fields_opens_cleanly() {
    let doc = Document::<Model>::new();
    let mut draft = doc.begin("legacy seq", Origin(0));
    let seq_id: SequenceId = draft.mint().unwrap();
    let marker_id: MarkerId = draft.mint().unwrap();
    let mut seq = Sequence::new("Legacy", Frame::hd());
    seq.markers.push(Entry::Known(Marker {
        id: marker_id,
        at: Tick::ZERO,
        len: TickDur::ZERO,
        name: "old note".into(),
        color: None,
        tag: None,
        resolved: false,
        annotations: Vec::new(),
        residual: Default::default(),
    }));
    draft.sequences.insert(seq_id, seq).unwrap();
    draft.view.showing = Some(seq_id);
    draft.view.tabs.push(seq_id);
    let commit = draft.commit().expect("valid commit");

    let text = write(commit.document());
    assert!(!text.contains("\"sourceRef\""));
    assert!(!text.contains("\"annotations\""));
    assert!(!text.contains("\"resolved\""));

    let opened = read(text.as_bytes()).expect("open legacy");
    assert!(opened.notes.is_empty());
    let seq = opened.document.sequences.get(seq_id).unwrap();
    assert_eq!(seq.source_ref, None);
    let marker = seq.markers[0].known().unwrap();
    assert_eq!(marker.tag, None);
    assert!(!marker.resolved);
    assert!(marker.annotations.is_empty());
}

#[test]
fn annotation_bounds_clamps_out_of_range_and_nan_coordinates() {
    let ann = FrameAnnotation {
        shape: AnnotationShape::Freehand {
            points: vec![[-0.2, 0.5], [1.4, f32::NAN], [0.8, 1.2]],
        },
        color: Color::rgb(255, 0, 0),
        width: 0.004,
        label: None,
    };
    let [x, y, w, h] = ann.normalized_bounds();
    assert!((0.0..=1.0).contains(&x));
    assert!((0.0..=1.0).contains(&y));
    assert!((0.0..=1.0).contains(&w));
    assert!((0.0..=1.0).contains(&h));
    assert!((x - 0.0).abs() < 1e-6);
    assert!((y - 0.5).abs() < 1e-6);
}

#[test]
fn marker_commands_add_update_remove_and_undo() {
    use concat_doc::commands::{self, Command};
    use concat_doc::{Budget, Entry as Step, History};

    let doc = Document::<Model>::new();
    let mut draft = doc.begin("init", Origin(0));
    let seq_id: SequenceId = draft.mint().unwrap();
    draft
        .sequences
        .insert(seq_id, Sequence::new("Main", Frame::hd()))
        .unwrap();
    draft.view.showing = Some(seq_id);
    draft.view.tabs.push(seq_id);
    let mut history: History<Model, Command, ()> = History::new(
        draft.commit().unwrap().document().clone(),
        Budget::default(),
    );

    let add_cmd = Command::MarkerAdd {
        sequence: seq_id,
        at: Tick::new(2 * TICKS_PER_SECOND),
        len: TickDur::ZERO,
        name: "circle misalignment".into(),
        color: Some(Color::rgb(255, 64, 64)),
        tag: Some(ReviewTag::Fix),
        annotations: vec![],
    };
    let added = commands::run(history.current(), &add_cmd, Origin(0))
        .expect("add marker")
        .commit
        .expect("commit produced");
    history
        .record(added, Step::new(vec![add_cmd], (), ()))
        .expect("record");

    let marker_id = history.current().sequences.get(seq_id).unwrap().markers[0]
        .known()
        .unwrap()
        .id;

    let upd_cmd = Command::MarkerUpdate {
        sequence: seq_id,
        marker: marker_id,
        at: None,
        len: None,
        name: None,
        color: None,
        tag: None,
        resolved: Some(true),
        annotations: None,
    };
    let updated = commands::run(history.current(), &upd_cmd, Origin(0))
        .expect("update marker")
        .commit
        .expect("commit produced");
    history
        .record(updated, Step::new(vec![upd_cmd], (), ()))
        .expect("record");
    assert!(
        history.current().sequences.get(seq_id).unwrap().markers[0]
            .known()
            .unwrap()
            .resolved
    );

    let rm_cmd = Command::MarkerRemove {
        sequence: seq_id,
        marker: marker_id,
    };
    let removed = commands::run(history.current(), &rm_cmd, Origin(0))
        .expect("remove marker")
        .commit
        .expect("commit produced");
    history
        .record(removed, Step::new(vec![rm_cmd], (), ()))
        .expect("record");
    assert!(
        history
            .current()
            .sequences
            .get(seq_id)
            .unwrap()
            .markers
            .is_empty()
    );

    history.undo().expect("undo remove");
    assert_eq!(
        history
            .current()
            .sequences
            .get(seq_id)
            .unwrap()
            .markers
            .len(),
        1
    );

    let ref_cmd = Command::SetSequenceSourceRef {
        sequence: seq_id,
        source_ref: Some("scenes/intro.html".into()),
    };
    let set_ref = commands::run(history.current(), &ref_cmd, Origin(0))
        .expect("set source_ref")
        .commit
        .expect("commit produced");
    history
        .record(set_ref, Step::new(vec![ref_cmd.clone()], (), ()))
        .expect("record");
    assert_eq!(
        history
            .current()
            .sequences
            .get(seq_id)
            .unwrap()
            .source_ref
            .as_deref(),
        Some("scenes/intro.html")
    );
    // Setting the same source_ref again must be a no-op (no commit).
    let noop = commands::run(history.current(), &ref_cmd, Origin(0)).expect("noop source_ref");
    assert!(noop.commit.is_none());
}
