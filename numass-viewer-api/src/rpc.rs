use std::{path::PathBuf, time::SystemTime};

use crate::luau::{Answer, Caret, Query};
use numass_processing::{
    debug_trace::DebugTrace,
    error::{LoadPointError, NumassError},
    query::PointHistogramResult,
    storage::FSRepr,
    viewer::ViewerState,
};
use serde::{Deserialize, Serialize};
use server_fn::{ServerFnError, codec::Json};
use server_fn_macro_default::server;

#[server(prefix = "/api/viewer", endpoint = "luau", input = Json)]
pub async fn remote_luau(query: Query, text: String, at: Caret) -> Result<Answer, ServerFnError> {
    crate::luau::web(query, text, at)
        .await
        .map_err(ServerFnError::new)
}

// FSRepr contains local loading state and non-serializable errors. None is a file;
// Some([]) is an empty or not-yet-expanded directory.
#[derive(Serialize, Deserialize)]
pub(super) struct Entry {
    pub path: PathBuf,
    pub modified: SystemTime,
    pub children: Option<Vec<Result<Entry, String>>>,
}

fn load_error(error: impl ToString) -> NumassError {
    LoadPointError::Http(error.to_string()).into()
}

impl From<Entry> for FSRepr {
    fn from(entry: Entry) -> Self {
        let Entry {
            path,
            modified,
            children,
        } = entry;
        match children {
            None => Self::File { path, modified },
            Some(children) => Self::Directory {
                path,
                modified,
                load_state: Default::default(),
                children: children
                    .into_iter()
                    .map(|child| child.map(Self::from).map_err(load_error))
                    .collect(),
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Listing {
    #[serde(flatten)]
    entry: Entry,
    processing_limit: Option<usize>,
}

#[server(prefix = "/api/viewer", endpoint = "list", input = Json)]
pub(super) async fn remote_list(path: PathBuf) -> Result<Listing, ServerFnError> {
    Ok(Listing {
        entry: crate::server::listing(path).await?,
        processing_limit: numass_processing::limits::limit(),
    })
}

#[server(prefix = "/api/viewer", endpoint = "histogram", input = Json)]
pub(super) async fn remote_histogram(
    path: PathBuf,
    settings: ViewerState,
) -> Result<PointHistogramResult, ServerFnError> {
    if !(1..=numass_processing::histogram::MAX_BINS).contains(&settings.histogram.bins) {
        return Err(ServerFnError::new("invalid number of histogram bins"));
    }
    let file = crate::confined::point(&path).await?;
    crate::histogram(&file.path, &settings)
        .await
        .map_err(|error| file.error(&path, error))
}

#[server(prefix = "/api/viewer", endpoint = "sample_frame", input = Json)]
pub(super) async fn remote_sample_frame(
    path: PathBuf,
    settings: ViewerState,
) -> Result<DebugTrace, ServerFnError> {
    let file = crate::confined::point(&path).await?;
    crate::sample_frame(&file.path, &settings)
        .await
        .map_err(|error| file.error(&path, error))
}

#[cfg(target_arch = "wasm32")]
pub async fn sample_frame(
    path: &std::path::Path,
    settings: &ViewerState,
) -> Result<DebugTrace, String> {
    remote_sample_frame(path.to_owned(), settings.clone())
        .await
        .map_err(|error| error.to_string())
}

#[cfg(target_arch = "wasm32")]
pub async fn histogram(
    path: &std::path::Path,
    settings: &ViewerState,
) -> Result<PointHistogramResult, String> {
    remote_histogram(path.to_owned(), settings.clone())
        .await
        .map_err(|error| error.to_string())
}

#[cfg(target_arch = "wasm32")]
pub async fn list(path: PathBuf) -> Result<FSRepr, NumassError> {
    list_with_limit(path).await.map(|(entry, _)| entry)
}

#[cfg(target_arch = "wasm32")]
pub async fn list_with_limit(path: PathBuf) -> Result<(FSRepr, Option<usize>), NumassError> {
    let listing = remote_list(path).await.map_err(load_error)?;
    Ok((listing.entry.into(), listing.processing_limit))
}
