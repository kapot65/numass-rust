//! Inspection protocol shared by both binaries. Native sends these types
//! directly; the browser serializes them between the GUI and its worker.
use numass_processing::{histogram::PointHistogram, viewer::ViewerState};
use numass_viewer_core::inspection::{
    FramePreview, FrameView, Inspection, Selection,
    timeline::{Thumbnail, Timeline, TimelineQuery},
};
use std::ops::Range;

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub(super) enum Command {
    Locate(u64),
    Timeline {
        revision: u64,
        query: TimelineQuery,
    },
    Thumbnail {
        revision: u64,
        index: usize,
    },
    Frame(usize),
    Preview {
        revision: u64,
        index: usize,
        draft: Box<ViewerState>,
        run_luau: bool,
    },
    Process(Box<ViewerState>),
    Select(Option<Range<f32>>),
}

#[derive(Debug, Clone)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct Processed {
    pub histogram: PointHistogram,
    // Sent once per applied point, not on every spectrum selection.
    pub empty_frames: Vec<u32>,
}

#[derive(Debug, Clone)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub enum Event {
    #[cfg(target_arch = "wasm32")]
    Download {
        received: u64,
        total: Option<u64>,
    },
    Decode,
    Prepare,
    Ready(usize),
    Located(Option<usize>),
    Timeline {
        revision: u64,
        result: Result<Box<Timeline>, String>,
    },
    Thumbnail {
        revision: u64,
        index: usize,
        result: Result<Thumbnail, String>,
    },
    Processed(Result<Box<Processed>, String>),
    Selected(Selection),
    Frame(Box<FrameView>),
    Preview {
        revision: u64,
        result: Result<Box<FramePreview>, String>,
    },
    Failed(String),
}

impl Command {
    #[cfg_attr(
        target_arch = "wasm32",
        allow(dead_code, reason = "Executed in the worker binary, not the GUI")
    )]
    pub(super) fn execute(self, point: &mut Inspection) -> Result<Event, String> {
        Ok(match self {
            Self::Locate(origin) => Event::Located(point.locate(origin)),
            Self::Timeline { revision, query } => Event::Timeline {
                revision,
                result: point.timeline(&query).map(Box::new),
            },
            Self::Thumbnail { revision, index } => Event::Thumbnail {
                revision,
                index,
                result: point.thumbnail(index),
            },
            Self::Frame(index) => Event::Frame(Box::new(point.frame(index)?)),
            Self::Preview {
                revision,
                index,
                draft,
                run_luau,
            } => Event::Preview {
                revision,
                result: point.preview(index, &draft, run_luau).map(Box::new),
            },
            // A pipeline error is a reply, not a reason to drop the raw point.
            Self::Process(settings) => {
                Event::Processed(point.process(&settings).map(|histogram| {
                    Box::new(Processed {
                        histogram,
                        empty_frames: point.empty_frames(),
                    })
                }))
            }
            Self::Select(band) => Event::Selected(point.select(band)),
        })
    }
}

#[cfg(target_arch = "wasm32")]
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Open {
    pub path: std::path::PathBuf,
    pub timestamps: numass_processing::preprocess::TimestampParams,
}

// MessagePack preserves non-finite floats for validation in core; named fields
// keep defaults aligned when DebugTrace omits absent layers.
#[cfg(target_arch = "wasm32")]
pub(super) fn encode(value: &impl serde::Serialize) -> Result<Vec<u8>, String> {
    rmp_serde::to_vec_named(value).map_err(|e| format!("Encode inspection message: {e}"))
}

#[cfg(target_arch = "wasm32")]
pub(super) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    rmp_serde::from_slice(bytes).map_err(|e| format!("Invalid inspection message: {e}"))
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use numass_processing::preprocess::TimestampParams;

    #[test]
    fn process_preserves_nonfinite_values_and_nondefault_timestamps() {
        let mut settings = ViewerState::default();
        settings.preprocess.timestamps = TimestampParams::empty();
        settings.histogram.range = f32::NEG_INFINITY..f32::INFINITY;
        let bytes = encode(&Command::Process(Box::new(settings.clone()))).unwrap();
        let Command::Process(decoded) = decode(&bytes).unwrap() else {
            panic!("expected Process");
        };
        assert_eq!(*decoded, settings);
    }

    #[test]
    fn selection_preserves_physical_indices_and_separate_event_count() {
        let bytes = encode(&Event::Selected(Selection {
            frames: vec![0, 70_000],
            events: 12,
        }))
        .unwrap();
        let Event::Selected(selected) = decode(&bytes).unwrap() else {
            panic!("expected Selected");
        };
        assert_eq!(selected.frames, [0, 70_000]);
        assert_eq!(selected.events, 12);
    }
}
