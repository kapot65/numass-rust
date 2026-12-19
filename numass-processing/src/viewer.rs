//! # Viewer
//! Temporary module for viewer state and mode.
//! TODO: remove from numass-processing module
//!
use crate::{
    histogram::{HistogramParams, PointHistogram},
    postprocess::PostProcessParams,
    preprocess::{PreprocessParams, StaticPointParams},
    process::ProcessParams,
};
use serde::{Deserialize, Serialize};
use std::{
    hash::{Hash, Hasher},
    ops::Range,
    path::PathBuf,
    time::SystemTime,
};

#[derive(PartialEq, Clone, Debug, Serialize, Deserialize)]
pub struct ViewerState {
    #[serde(default)]
    pub preprocess: PreprocessParams,
    pub process: ProcessParams,
    pub post_process: PostProcessParams,
    pub histogram: HistogramParams,
    pub changed: bool,
}

impl Default for ViewerState {
    fn default() -> Self {
        Self {
            preprocess: PreprocessParams::default(),
            process: ProcessParams::default(),
            post_process: PostProcessParams::default(),
            histogram: HistogramParams {
                range: -50.0..100.0,
                bins: 300,
            },
            changed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToROOTOptions {
    pub filepath: PathBuf,
    pub preprocess: PreprocessParams,
    pub process: ProcessParams,
    pub postprocess: PostProcessParams,
}

impl Hash for ToROOTOptions {
    fn hash<H: Hasher>(&self, state: &mut H) {
        serde_json::to_string(self).unwrap().hash(state);
    }
}

impl ToROOTOptions {
    /// Query string для `GET /api/to-root`: `params=<json>`.
    pub fn to_query_string(&self) -> String {
        crate::query::to_query_string(self)
    }

    pub fn from_query_string(query: &str) -> Result<Self, String> {
        crate::query::from_query_string(query)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ViewerMode {
    FilteredEvents {
        filepath: PathBuf,
        range: Range<f32>,
        #[serde(default)]
        preprocess: PreprocessParams,
        process: ProcessParams,
        postprocess: PostProcessParams,
    },
    Waveforms {
        filepath: PathBuf,
        #[serde(default)]
        preprocess: PreprocessParams,
    },
    Bundles {
        filepath: PathBuf,
        #[serde(default)]
        preprocess: PreprocessParams,
        process: ProcessParams,
        postprocess: PostProcessParams,
    },
    Triggers {
        filepath: PathBuf,
        #[serde(default)]
        preprocess: PreprocessParams,
    },
}

impl ViewerMode {
    /// Query string окна вьювера: `params=<json>`, тот же вид, что у GET `/api`.
    pub fn to_query_string(&self) -> String {
        crate::query::to_query_string(self)
    }

    pub fn from_query_string(query: &str) -> Result<Self, String> {
        crate::query::from_query_string(query)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PointState {
    pub opened: bool,
    pub modified: Option<SystemTime>,
    pub histogram: Option<PointHistogram>,
    pub preprocess: Option<StaticPointParams>,
    pub counts: Option<usize>,
    /// Ошибка пайплайна (скриптовый шаг предобработки): вьювер показывает её
    /// пользователю вместо данных гистограммы.
    #[serde(default)]
    pub error: Option<String>,
}

pub const EMPTY_POINT: PointState = PointState {
    opened: false,
    histogram: None,
    preprocess: None,
    counts: None,
    modified: None,
    error: None,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postprocess::PostProcessParams;
    use crate::process::ProcessParams;

    #[test]
    fn to_root_options_roundtrip_query() {
        let options = ToROOTOptions {
            filepath: PathBuf::from("p4(30s)"),
            preprocess: PreprocessParams::default(),
            process: ProcessParams::default(),
            postprocess: PostProcessParams::default(),
        };
        let decoded = ToROOTOptions::from_query_string(&options.to_query_string()).unwrap();
        assert_eq!(
            serde_json::to_string(&options).unwrap(),
            serde_json::to_string(&decoded).unwrap()
        );
    }

    #[test]
    fn viewer_mode_rejects_unsupported_config_but_allows_omitted_preprocess() {
        let mut request = serde_json::json!({"Waveforms": {"filepath": "point"}});
        let query = crate::query::to_query_string(&request);
        assert!(matches!(
            ViewerMode::from_query_string(&query),
            Ok(ViewerMode::Waveforms { .. })
        ));

        request["Waveforms"]["postprocess"] = serde_json::json!({"steps": [{"UnknownStep": {}}]});
        let query = crate::query::to_query_string(&request);
        let error = ViewerMode::from_query_string(&query).unwrap_err();
        assert!(error.contains("postprocess"), "{error}");
    }

    #[test]
    fn viewer_mode_roundtrip_query() {
        let modes = [
            ViewerMode::FilteredEvents {
                filepath: PathBuf::from("p4(30s)(HV1=18300)"),
                range: -50.0..100.0,
                preprocess: PreprocessParams::default(),
                process: ProcessParams::default(),
                postprocess: PostProcessParams::default(),
            },
            ViewerMode::Waveforms {
                filepath: PathBuf::from("p4(30s)(HV1=18300)"),
                preprocess: PreprocessParams::default(),
            },
            ViewerMode::Bundles {
                filepath: PathBuf::from("p4(30s)(HV1=18300)"),
                preprocess: PreprocessParams::default(),
                process: ProcessParams::default(),
                postprocess: PostProcessParams::default(),
            },
            ViewerMode::Triggers {
                filepath: PathBuf::from("p4(30s)(HV1=18300)"),
                preprocess: PreprocessParams::default(),
            },
        ];

        for mode in modes {
            let query = mode.to_query_string();
            assert!(query.starts_with("params="), "{query}");
            let decoded = ViewerMode::from_query_string(&query).unwrap();
            assert_eq!(
                serde_json::to_string(&mode).unwrap(),
                serde_json::to_string(&decoded).unwrap()
            );
        }
    }
}
