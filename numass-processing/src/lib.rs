pub extern crate numass;
#[cfg(feature = "polars")]
pub extern crate polars;
pub mod histogram;
pub mod viewer; // TODO: move to numass-processing with viewer feature

pub mod buffer;
#[cfg(feature = "egui")]
pub mod debug_egui;
#[cfg(feature = "plotly")]
pub mod debug_plotly;
pub mod debug_trace;
pub mod error;
pub mod limits;
pub mod palette;
pub mod postprocess;
pub mod prepare;
pub mod preprocess;
pub mod print_mode;
pub mod process;
pub mod script;
pub mod storage;
#[cfg(feature = "polars")]
pub mod to_polars;
#[cfg(feature = "polars")]
pub use to_polars::ToPolars;
#[cfg(feature = "python")]
mod python;
pub mod types;
pub mod utils;
#[cfg(feature = "egui")]
pub mod widgets;
// Мост Ctrl+C скриптового редактора на wasm (см. widgets::Script).
#[cfg(all(feature = "egui", target_arch = "wasm32"))]
mod web_copy;
#[cfg(feature = "stubgen")]
pub use python::stub_info;

mod constants;
pub mod query;
