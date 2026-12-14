use super::*;
use numass_processing::postprocess::PostProcessStep;

fn request() -> Arc<Applied> {
    Arc::new(Applied {
        root: "first".into(),
        params: ViewerState::default(),
    })
}

fn result(counts: usize) -> PointState {
    PointState {
        opened: true,
        counts: Some(counts),
        ..EMPTY_POINT
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[tokio::test]
async fn cache_hit_finishes_the_job_without_replacing_the_point() {
    let mut app = DataViewerApp::default();
    let applied = request();
    app.root
        .try_lock()
        .unwrap()
        .replace(Ok(super::super::FSRepr::new(applied.root.clone())));
    // Only metadata is needed on a hit; this is deliberately not a point file.
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let path = path.to_str().unwrap();
    let point = PointState {
        histogram: Some(applied.params.histogram.clone().into()),
        modified: Some(modified),
        ..result(42)
    };
    {
        let mut cache = app.state.lock();
        cache
            .entries
            .entry(path.into())
            .or_default()
            .set_opened(true);
        let job = cache.begin();
        cache.finish(job, path, applied, Some(point));
    }
    // A legacy editor flag is not part of the processing configuration.
    app.processing_params.changed = true;
    app.process();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while app.state.lock().status.lock().running {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let cache = app.state.lock();
    assert_eq!(cache.entries[path].point.counts, Some(42));
    assert!(!cache.entries[path].pending);
}

#[test]
fn superseded_job_cannot_publish_or_count_toward_current_progress() {
    let mut cache = PointCache::default();
    cache
        .entries
        .entry("a".into())
        .or_default()
        .set_opened(true);
    cache
        .entries
        .entry("b".into())
        .or_default()
        .set_opened(true);
    let old = cache.begin();
    let current = cache.begin();
    cache.finish(old.clone(), "b", request(), Some(result(1)));
    assert!(cache.entries["b"].point.counts.is_none());
    assert_eq!(current.lock().processed, 0);
    cache.finish(current.clone(), "a", request(), Some(result(2)));
    cache.finish(old, "a", request(), Some(result(1)));
    assert_eq!(cache.entries["a"].point.counts, Some(2));
    assert_eq!(current.lock().processed, 1);
    cache.finish(current.clone(), "b", request(), Some(result(3)));
    assert!(!current.lock().running);
}

#[test]
fn selection_changes_discard_pending_results_without_losing_progress() {
    let mut cache = PointCache::default();
    for name in ["closed", "reselected"] {
        cache
            .entries
            .entry(name.into())
            .or_default()
            .set_opened(true);
    }
    let job = cache.begin();
    for entry in cache.entries.values_mut() {
        entry.set_opened(false);
    }
    cache
        .entries
        .get_mut("reselected")
        .unwrap()
        .set_opened(true);
    for name in ["closed", "reselected"] {
        cache.finish(job.clone(), name, request(), Some(result(1)));
        assert!(cache.entries[name].point.counts.is_none());
    }
    assert!(!cache.entries["closed"].point.opened);
    assert!(cache.entries["reselected"].point.opened);
    assert!(!job.lock().running);
}

#[test]
fn clear_and_same_root_reopen_detach_old_work() {
    use super::super::FSRepr;
    for reopen in [true, false] {
        let mut app = DataViewerApp::default();
        let root = FSRepr::new("first".into());
        app.root.try_lock().unwrap().replace(Ok(root.clone()));
        let old_tree = Arc::clone(&app.root);
        let old_cache = Arc::clone(&app.state);
        app.current_path = Some("a".into());
        let job = {
            let mut cache = old_cache.lock();
            cache
                .entries
                .entry("a".into())
                .or_default()
                .set_opened(true);
            cache.begin()
        };
        if reopen {
            app.opening.lock().replace(Ok(root));
            app.apply_open();
            old_tree
                .try_lock()
                .unwrap()
                .replace(Ok(FSRepr::new("stale".into())));
            assert_eq!(app.storage_root_path(), Some("first".into()));
        } else {
            app.clear_points();
        }
        assert!(app.current_path.is_none());
        assert!(app.state.lock().entries.is_empty());
        assert!(!app.state.lock().status.lock().running);
        app.state
            .lock()
            .entries
            .entry("a".into())
            .or_default()
            .set_opened(true);
        old_cache
            .lock()
            .finish(job, "a", request(), Some(result(1)));
        assert!(app.state.lock().entries["a"].point.counts.is_none());
    }
}

#[test]
fn only_equal_known_revisions_match() {
    let old = Some(SystemTime::UNIX_EPOCH);
    let new = Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1));
    assert!(CachedPoint::matches_revision(old, old));
    for (cached, current) in [(new, old), (old, new), (old, None), (None, None)] {
        assert!(!CachedPoint::matches_revision(cached, current));
    }
}

#[test]
fn errors_and_empty_results_are_not_candidates() {
    let request = Applied {
        root: "first".into(),
        params: ViewerState::default(),
    };
    let mut cached = CachedPoint {
        point: PointState {
            modified: Some(SystemTime::UNIX_EPOCH),
            error: Some("failed".into()),
            ..EMPTY_POINT
        },
        applied: Some(Arc::new(request.clone())),
        ..Default::default()
    };
    assert_eq!(cached.candidate(&request), None);
    cached.point.error = None;
    assert_eq!(cached.candidate(&request), None);
}

#[test]
fn reuse_requires_the_config_applied_to_this_point() {
    let mut request = Applied {
        root: "first".into(),
        params: ViewerState::default(),
    };
    let cached = CachedPoint {
        point: PointState {
            opened: true,
            modified: Some(SystemTime::UNIX_EPOCH),
            histogram: Some(request.params.histogram.clone().into()),
            ..EMPTY_POINT
        },
        applied: Some(Arc::new(request.clone())),
        ..Default::default()
    };
    assert_eq!(cached.candidate(&request), Some(SystemTime::UNIX_EPOCH));
    request.params.histogram.bins += 1;
    assert_eq!(cached.candidate(&request), None);
    request.params = ViewerState::default();
    request.params.histogram.range.start += 1.0;
    assert_eq!(cached.candidate(&request), None);
    request.params = ViewerState::default();
    request.params.preprocess.steps.clear();
    assert_eq!(cached.candidate(&request), None);
    request.params = ViewerState::default();
    request.params.process.convert_to_kev = false;
    assert_eq!(cached.candidate(&request), None);
    request.params = ViewerState::default();
    request
        .params
        .post_process
        .steps
        .push(PostProcessStep::DropBadBlocks {});
    assert_eq!(cached.candidate(&request), None);
    request.params = ViewerState::default();
    request.root = "second".into();
    assert_eq!(cached.candidate(&request), None);
}
