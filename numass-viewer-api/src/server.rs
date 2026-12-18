use std::path::PathBuf;

use axum::{
    Router,
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
    routing::post,
};
use numass_processing::storage::FSRepr;
use server_fn::{ServerFn, ServerFnError};

use crate::rpc::{Entry, RemoteHistogram, RemoteList, RemoteLuau, RemoteSampleFrame};

// The standalone server macro has no Axum extractor arguments. Scope the root
// to this request only; a call outside the router must never become a local read.
tokio::task_local! { pub(super) static ROOT: PathBuf; }

async fn with_root(State(root): State<PathBuf>, request: Request, next: Next) -> Response {
    ROOT.scope(root, next.run(request)).await
}

/// Only the viewer RPCs are mounted; no wildcard server-function dispatcher.
pub fn router(root: PathBuf) -> Router {
    Router::new()
        .route(RemoteLuau::PATH, post(RemoteLuau::run_on_server))
        .route(RemoteList::PATH, post(RemoteList::run_on_server))
        .route(RemoteHistogram::PATH, post(RemoteHistogram::run_on_server))
        .route(
            RemoteSampleFrame::PATH,
            post(RemoteSampleFrame::run_on_server),
        )
        .route_layer(middleware::from_fn_with_state(root, with_root))
}

pub(super) async fn listing(path: PathBuf) -> Result<Entry, ServerFnError> {
    let resolved = crate::confined::resolve(&path).await?;
    let repr = FSRepr::ls(resolved.path.clone())
        .await
        .map_err(|_| ServerFnError::new("cannot list viewer path"))?;
    Ok(entry(repr, path))
}

fn entry(repr: FSRepr, path: PathBuf) -> Entry {
    match repr {
        FSRepr::File { modified, .. } => Entry {
            path,
            modified,
            children: None,
        },
        FSRepr::Directory {
            modified, children, ..
        } => {
            let children = children
                .into_iter()
                .map(|child| {
                    let child = child.map_err(|_| "cannot read directory entry")?;
                    let name = child.to_filename();
                    let name = name
                        .file_name()
                        .and_then(|s| s.to_str())
                        .ok_or("invalid filename")?;
                    Ok(entry(child, path.join(name)))
                })
                .collect();
            Entry {
                path,
                modified,
                children: Some(children),
            }
        }
    }
}
