//! Local filesystem on desktop; same-origin Leptos server functions in the browser.
//!
//! With default features, call [`list`], [`histogram`] and [`sample_frame`] on either
//! target. Browser paths are relative to the server directory; an empty path lists
//! its root. Only the Axum host needs the `server` feature. It does not change the
//! behavior of direct native calls.

#[cfg(not(target_arch = "wasm32"))]
use {
    numass_processing::{error::NumassError, storage::FSRepr},
    std::path::PathBuf,
};

#[cfg(not(target_arch = "wasm32"))]
pub use numass_viewer_core::load::{histogram, sample_frame};

#[cfg(not(target_arch = "wasm32"))]
pub async fn list(path: PathBuf) -> Result<FSRepr, NumassError> {
    FSRepr::ls(path).await
}

#[cfg(any(target_arch = "wasm32", feature = "server"))]
mod rpc;

pub mod luau;

#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
mod confined;
#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
mod server;
#[cfg(all(feature = "server", not(target_arch = "wasm32")))]
pub use server::router;

#[cfg(target_arch = "wasm32")]
pub use rpc::{histogram, list, list_with_limit, remote_luau, sample_frame};
