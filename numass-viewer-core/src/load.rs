//! Shared point loading for desktop and browser viewers.
use std::path::Path;

use numass_processing::{
    debug_trace::{DebugTrace, trace_raw_frame},
    limits,
    numass::{NumassMeta, protos::rsb_event::Point},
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
    histogram_from(local_file(path), settings).await
}

#[cfg(not(target_arch = "wasm32"))]
fn local_file(path: &Path) -> impl FnOnce() -> Result<std::fs::File, String> + use<> {
    let path = path.to_owned();
    move || {
        std::fs::File::open(path)
            .map_err(|e| numass_processing::error::LoadPointError::from(e).to_string())
    }
}

/// Open and consume the stream on the blocking pool, including when the UI
/// cancels its task: the slot must outlive all allocations in the worker.
#[cfg(not(target_arch = "wasm32"))]
async fn with_point<R: std::io::Read + Unpin, T: Send + 'static>(
    open: impl FnOnce() -> Result<R, String> + Send + 'static,
    process: impl FnOnce(NumassMeta, Point) -> Result<T, String> + Send + 'static,
) -> Result<Option<T>, String> {
    let slot = limits::acquire().await;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        storage::read_acquired_point(open()?)
            .map_err(|e| e.to_string())?
            .map(|(meta, point)| process(meta, point))
            .transpose()
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn histogram_from<R: std::io::Read + Unpin>(
    open: impl FnOnce() -> Result<R, String> + Send + 'static,
    settings: &ViewerState,
) -> Result<Option<PointHistogramResult>, String> {
    let settings = settings.clone();
    with_point(open, move |meta, point| {
        let (events, point) = storage::process_loaded_point(
            Some(meta),
            point,
            &settings.preprocess,
            &settings.process,
            Some(&settings.post_process),
        )
        .map_err(|e| e.to_string())?;
        Ok(PointHistogramResult {
            histogram: numass_processing::utils::events_to_histogram(events, settings.histogram),
            point,
        })
    })
    .await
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
#[cfg(not(target_arch = "wasm32"))]
pub async fn sample_frame(path: &Path, settings: &ViewerState) -> Result<DebugTrace, String> {
    sample_frame_from(local_file(path), path, settings).await
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn sample_frame_from<R: std::io::Read + Unpin>(
    open: impl FnOnce() -> Result<R, String> + Send + 'static,
    path: &Path,
    settings: &ViewerState,
) -> Result<DebugTrace, String> {
    let name = path.to_owned();
    let settings = settings.clone();
    with_point(open, move |meta, point| {
        raw_frame(&name, &settings, &meta, point)
    })
    .await?
    .ok_or_else(|| not_a_point(path))
}

#[cfg(target_arch = "wasm32")]
pub async fn sample_frame(path: &Path, settings: &ViewerState) -> Result<DebugTrace, String> {
    use numass_processing::numass::Reply;
    let _slot = limits::acquire().await;
    let meta = storage::load_meta(path)
        .await
        .map_err(|err| err.to_string())?;
    let Some(meta @ NumassMeta::Reply(Reply::AcquirePoint { .. })) = meta else {
        return Err(not_a_point(path));
    };
    let point = storage::load_point(path)
        .await
        .map_err(|err| err.to_string())?;
    raw_frame(path, settings, &meta, point)
}

fn raw_frame(
    path: &Path,
    settings: &ViewerState,
    meta: &NumassMeta,
    point: Point,
) -> Result<DebugTrace, String> {
    let prepared = prepare_point(Some(meta), point, settings.preprocess.timestamps)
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
