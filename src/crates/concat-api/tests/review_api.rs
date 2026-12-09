// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! Integration tests for review markers and review API methods.

use std::sync::Arc;

use concat_api::{
    AnnotationShape, Api, AppDirs, FrameAnnotation, MarkerFilter, Reply, Request, Response,
    ReviewTag, VideoSettings,
};

fn test_api(root: &std::path::Path) -> Api {
    let dirs = AppDirs {
        config: root.join("config"),
        data: root.join("data"),
    };
    Api::with_dirs(dirs, Arc::new(|_| {}))
}

fn ok_reply(response: Response) -> Reply {
    match response {
        Response::Result(reply) => reply,
        Response::Error(error) => panic!("unexpected API error: {}", error.message),
    }
}

#[cfg(feature = "schema")]
#[test]
fn contract_schema_exposes_review_and_marker_methods() {
    let schema = serde_json::to_string(&concat_api::contract_schema()).unwrap();
    for method in [
        "marker.list",
        "marker.add",
        "marker.update",
        "marker.remove",
        "review.ingest",
        "review.export",
    ] {
        assert!(
            schema.contains(method),
            "missing method in schema: {method}"
        );
    }
}

#[test]
fn headless_marker_crud_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let mut api = test_api(temp.path());
    let location = temp.path().join("projects");
    std::fs::create_dir_all(&location).unwrap();

    api.create(
        location.to_str().unwrap(),
        "review-test",
        VideoSettings::default(),
    )
    .unwrap();
    let project_path = api.recents()[0].path.clone();

    let added = match ok_reply(api.dispatch(Request::MarkerAdd {
        path: project_path.clone(),
        at: 1.5,
        len: Some(0.5),
        name: "Fix logo alignment".to_owned(),
        color: Some("#ff4444".to_owned()),
        tag: Some(ReviewTag::Visual),
        annotations: Some(vec![FrameAnnotation {
            shape: AnnotationShape::Rect {
                x: 0.1,
                y: 0.2,
                w: 0.3,
                h: 0.25,
            },
            color: "#ff4444".to_owned(),
            width: 0.005,
            label: Some("logo".to_owned()),
        }]),
    })) {
        Reply::Marker(m) => m,
        _ => panic!("expected Reply::Marker"),
    };
    assert_eq!(added.name, "Fix logo alignment");
    assert!(!added.resolved);
    assert_eq!(added.annotations.len(), 1);

    let open = match ok_reply(api.dispatch(Request::MarkerList {
        path: project_path.clone(),
        filter: Some(MarkerFilter::Open),
    })) {
        Reply::Markers(list) => list,
        _ => panic!("expected Reply::Markers"),
    };
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, added.id);

    let updated = match ok_reply(api.dispatch(Request::MarkerUpdate {
        path: project_path.clone(),
        marker: added.id.clone(),
        at: None,
        len: None,
        name: Some("Aligned".to_owned()),
        color: None,
        tag: None,
        resolved: Some(true),
        annotations: None,
    })) {
        Reply::Marker(m) => m,
        _ => panic!("expected Reply::Marker"),
    };
    assert!(updated.resolved);
    assert_eq!(updated.name, "Aligned");

    let open_after = match ok_reply(api.dispatch(Request::MarkerList {
        path: project_path.clone(),
        filter: Some(MarkerFilter::Open),
    })) {
        Reply::Markers(list) => list,
        _ => panic!("expected Reply::Markers"),
    };
    assert!(open_after.is_empty());

    let resolved_after = match ok_reply(api.dispatch(Request::MarkerList {
        path: project_path.clone(),
        filter: Some(MarkerFilter::Resolved),
    })) {
        Reply::Markers(list) => list,
        _ => panic!("expected Reply::Markers"),
    };
    assert_eq!(resolved_after.len(), 1);

    ok_reply(api.dispatch(Request::MarkerRemove {
        path: project_path.clone(),
        marker: added.id,
    }));

    let all_after = match ok_reply(api.dispatch(Request::MarkerList {
        path: project_path,
        filter: Some(MarkerFilter::All),
    })) {
        Reply::Markers(list) => list,
        _ => panic!("expected Reply::Markers"),
    };
    assert!(all_after.is_empty());
}
