//! Shared point loading for desktop and browser viewers.
use std::path::Path;

use numass_processing::{
    debug_trace::{DebugTrace, trace_raw_frame},
    limits,
    numass::{NumassMeta, Reply},
    prepare::prepare_point,
    preprocess::extract_waveforms,
    query::PointHistogramResult,
    storage,
    viewer::ViewerState,
};

fn not_a_point(path: &Path) -> String {
    format!("{} is not a point (expected AcquirePoint)", path.display())
}

/// Load a single point, treating other DataForge messages as an error.
pub async fn histogram(
    path: &Path,
    settings: &ViewerState,
) -> Result<PointHistogramResult, String> {
    histogram_if_point(path, settings)
        .await?
        .ok_or_else(|| not_a_point(path))
}

/// The file tree skips non-points but must still show read and pipeline errors.
#[cfg(not(target_arch = "wasm32"))]
pub async fn histogram_if_point(
    path: &Path,
    settings: &ViewerState,
) -> Result<Option<PointHistogramResult>, String> {
    use numass_processing::utils::events_to_histogram;

    // process_point owns the processing slot and streams the point from disk.
    let events = storage::process_point(
        path,
        &settings.preprocess,
        &settings.process,
        Some(&settings.post_process),
    )
    .await
    .map_err(|err| err.to_string())?;

    Ok(events.and_then(|(_, events)| {
        events.map(|(events, point)| PointHistogramResult {
            histogram: events_to_histogram(events, settings.histogram.clone()),
            point,
        })
    }))
}

/// The server runs the entire pipeline, including user scripts. JSON null means non-point.
#[cfg(target_arch = "wasm32")]
pub async fn histogram_if_point(
    path: &Path,
    settings: &ViewerState,
) -> Result<Option<PointHistogramResult>, String> {
    use numass_processing::{error::LoadPointError, query::PointHistogramQuery};

    let query = PointHistogramQuery {
        preprocess: settings.preprocess.clone(),
        process: settings.process.clone(),
        postprocess: Some(settings.post_process.clone()),
        histogram: settings.histogram.clone(),
    }
    .to_query_string();
    let response = gloo::net::http::Request::get(&format!(
        "{}?{query}",
        storage::api_url("api/process/histogram", path)
    ))
    .send()
    .await
    .map_err(|err| LoadPointError::Http(err.to_string()).to_string())?;

    let status = response.status();
    if status != 200 {
        let text = response.text().await.unwrap_or_default();
        return Err(
            LoadPointError::Http(format!("process/histogram: HTTP {status}: {text}")).to_string(),
        );
    }

    response
        .json()
        .await
        .map_err(|err| LoadPointError::Http(format!("json body: {err}")).to_string())
}

/// Trace one raw multi-channel frame. Only timestamp settings apply; no pipeline
/// steps or user scripts run on the browser's main thread.
pub async fn sample_frame(path: &Path, settings: &ViewerState) -> Result<DebugTrace, String> {
    let _slot = limits::acquire().await;
    let meta = storage::load_meta(path)
        .await
        .map_err(|err| err.to_string())?;
    if !matches!(meta, Some(NumassMeta::Reply(Reply::AcquirePoint { .. }))) {
        return Err(not_a_point(path));
    }
    let point = storage::load_point(path)
        .await
        .map_err(|err| err.to_string())?;
    let prepared = prepare_point(meta.as_ref(), point, settings.preprocess.timestamps)
        .map_err(|err| err.to_string())?;
    let frame = extract_waveforms(&prepared.point)
        .into_values()
        .find(|frame| frame.len() > 1)
        .ok_or_else(|| format!("{} has no multi-channel frame", path.display()))?;
    let mut trace = DebugTrace::default();
    trace_raw_frame(&frame, &mut trace);
    Ok(trace)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
