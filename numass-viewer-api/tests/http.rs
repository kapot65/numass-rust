#![cfg(all(feature = "server", not(target_arch = "wasm32")))]

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use numass_processing::{query::PointHistogramResult, viewer::ViewerState};
use numass_viewer_api::router;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tower::ServiceExt;

async fn post(app: &Router, endpoint: &str, input: Value) -> (StatusCode, String) {
    let request = Request::post(format!("/api/viewer/{endpoint}"))
        .header("content-type", "application/json")
        .body(Body::from(input.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 << 20).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn luau_rejects_oversized_buffers_before_starting_a_process() {
    let app = router(fixtures());
    let (status, body) = post(
        &app,
        "luau",
        json!({
            "query":"Diagnostics", "text":"x".repeat(256 * 1024 + 1), "at":{"line":0,"column":0}
        }),
    )
    .await;
    assert!(status.is_server_error(), "{status}: {body}");
    assert!(body.contains("256 KiB"), "{body}");
}

#[tokio::test]
#[ignore = "requires NUMASS_WEB_LUAU_LSP and Linux bubblewrap"]
async fn live_web_luau_uses_numass_defs_and_independent_documents() {
    let app = router(fixtures());
    let ask = |query: &str, text: &str, column| {
        post(
            &app,
            "luau",
            json!({
                "query":query,"text":text,"at":{"line":0,"column":column}
            }),
        )
    };
    let (status, body) = ask("Complete", "return host.fi", 14).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    assert!(
        reply["Completions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["label"] == "fir" && s["from"]["column"] == 12 && s["to"]["column"] == 14),
        "{body}"
    );
    let (bad, good) = tokio::join!(
        ask("Diagnostics", "local x: number = 'oops'; return x", 0),
        ask("Diagnostics", "return static_params.hv", 0)
    );
    let reply: Value = serde_json::from_str(&bad.1).unwrap();
    let error = &reply["Diagnostics"][0];
    assert!(
        error["message"].as_str().unwrap().contains("number"),
        "{bad:?}"
    );
    assert_eq!(error["warning"], false);
    assert_eq!(good.1, r#"{"Diagnostics":[]}"#);
    let (_, body) = ask("Signature", "return static_params.hv", 0).await;
    assert_eq!(body, r#"{"Signature":null}"#);
}

const POINT: &str = "p1(10s)(HV1=5000)+overflow.df";

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../numass-processing/resources/test")
}

#[tokio::test]
async fn histogram_matches_local_for_custom_bins() {
    let root = fixtures();
    let app = router(root.clone());
    let mut settings = ViewerState::default();
    settings.histogram.bins = 127;
    let (status, body) = post(
        &app,
        "histogram",
        json!({"path":POINT, "settings":settings}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result: PointHistogramResult = serde_json::from_str(&body).unwrap();
    let local = numass_viewer_api::histogram(&root.join(POINT), &settings)
        .await
        .unwrap();
    assert_eq!(result.histogram.x.len(), 127);
    assert_eq!(result.histogram.x, local.histogram.x);
    assert_eq!(result.histogram.channels, local.histogram.channels);
    assert_eq!(result.point.hv, local.point.hv);
}

#[tokio::test]
async fn sample_frame_matches_local_trace() {
    let root = fixtures();
    let app = router(root.clone());
    let settings = ViewerState::default();
    let (status, body) = post(
        &app,
        "sample_frame",
        json!({"path":POINT, "settings":settings}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let trace: numass_processing::debug_trace::DebugTrace = serde_json::from_str(&body).unwrap();
    assert!(!trace.is_empty());
    assert_eq!(
        trace,
        numass_viewer_api::sample_frame(&root.join(POINT), &settings)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn all_routes_reject_untrusted_paths() {
    let root = tempfile::tempdir().unwrap();
    let app = router(root.path().to_owned());
    let outside = fixtures().canonicalize().unwrap();
    let paths = [
        outside.join(POINT),
        PathBuf::from("../outside"),
        PathBuf::from("missing.df"),
    ];
    #[cfg(unix)]
    let paths = {
        std::os::unix::fs::symlink(&outside, root.path().join("set")).unwrap();
        std::os::unix::fs::symlink(outside.join(POINT), root.path().join("link")).unwrap();
        paths
            .into_iter()
            .chain([PathBuf::from("set").join(POINT), PathBuf::from("link")])
    };
    for path in paths {
        for endpoint in ["list", "histogram", "sample_frame"] {
            let input = json!({"path":path, "settings":ViewerState::default(), "root":outside});
            let (status, body) = post(&app, endpoint, input).await;
            assert!(status.is_server_error(), "{endpoint} {path:?}: {status}");
            assert!(body.contains("viewer path"), "{endpoint}: {body}");
            assert!(!body.contains(root.path().to_str().unwrap()));
            assert!(!body.contains(outside.to_str().unwrap()));
        }
    }
}

#[tokio::test]
async fn root_listing_distinguishes_directories_from_files() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("set")).unwrap();
    std::fs::write(root.path().join(POINT), []).unwrap();
    let app = router(root.path().to_owned());
    let (status, body) = post(&app, "list", json!({"path":""})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let listing: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(listing["path"], "");
    assert_eq!(
        listing.get("processing_limit"),
        Some(&json!(numass_processing::limits::limit()))
    );
    let children = listing["children"].as_array().unwrap();
    assert!(
        children
            .iter()
            .any(|c| c["Ok"]["path"] == POINT && c["Ok"]["children"].is_null())
    );
    assert!(
        children
            .iter()
            .any(|c| c["Ok"]["path"] == "set" && c["Ok"]["children"] == json!([]))
    );
}

#[tokio::test]
async fn point_routes_require_a_regular_file() {
    let app = router(fixtures());
    for endpoint in ["histogram", "sample_frame"] {
        let (status, body) = post(
            &app,
            endpoint,
            json!({"path":"", "settings":ViewerState::default()}),
        )
        .await;
        assert!(status.is_server_error());
        assert!(body.contains("regular file"), "{body}");
    }
}

#[tokio::test]
async fn histogram_rejects_invalid_bin_counts_before_loading() {
    let app = router(fixtures());
    for bins in [0, numass_processing::histogram::MAX_BINS + 1] {
        let mut settings = ViewerState::default();
        settings.histogram.bins = bins;
        let (status, body) = post(
            &app,
            "histogram",
            json!({"path":"absent", "settings":settings}),
        )
        .await;
        assert!(status.is_server_error());
        assert!(body.contains("bins"), "{body}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn listing_refuses_symlink_escape() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
    let app = router(root.path().to_owned());
    let (status, body) = post(&app, "list", json!({"path":"escape"})).await;
    assert!(
        status.is_server_error(),
        "unexpected response: {status} {body}"
    );
    assert!(!body.contains(outside.path().to_str().unwrap()));
}

#[tokio::test]
async fn listing_is_relative_to_each_router_not_a_client_root() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let a = router(first.path().to_owned());
    let b = router(second.path().to_owned());
    for (root, name) in [(&first, "first.df"), (&second, "second.df")] {
        std::fs::create_dir(root.path().join("set")).unwrap();
        std::fs::write(root.path().join("set").join(name), []).unwrap();
    }
    for (app, name) in [(&a, "first.df"), (&b, "second.df"), (&a, "first.df")] {
        let input = json!({"path":"set", "root":second.path()});
        let (status, body) = post(app, "list", input).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let listing: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(listing["path"], "set");
        assert_eq!(listing["children"][0]["Ok"]["path"], format!("set/{name}"));
        assert!(!body.contains(first.path().to_str().unwrap()));
        assert!(!body.contains(second.path().to_str().unwrap()));
    }
}
