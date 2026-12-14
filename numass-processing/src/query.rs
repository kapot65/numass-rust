//! Query `params=<json>` для GET `/api` и режима вьювера.
//!
//! Голый `serde_qs` выкидывает пустые варианты (`Average`, `Invert`),
//! поэтому JSON передаётся одним значением. `serde_qs` только кодирует это значение.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{
    histogram::{HistogramParams, PointHistogram},
    postprocess::PostProcessParams,
    preprocess::{PreprocessParams, StaticPointParams},
    process::ProcessParams,
};

/// Preprocessing, event extraction, and optional postprocessing for `GET /api/process/hist/{path}`.
#[cfg_attr(feature = "stubgen", pyo3_stub_gen::derive::gen_stub_pyclass)]
#[cfg_attr(
    feature = "python",
    pyo3::pyclass(eq, module = "numass_processing", get_all, set_all, from_py_object)
)]
#[derive(PartialEq, Clone, Debug, Serialize, Deserialize, Default)]
pub struct HistParams {
    pub preprocess: PreprocessParams,
    pub process: ProcessParams,
    pub postprocess: Option<PostProcessParams>,
}

impl HistParams {
    /// Query string for `GET /api/process/hist/{path}`: `params=<json>`.
    ///
    /// The file path is the route wildcard. The JSON payload is the same single
    /// query value as the other GET `/api` routes.
    pub fn to_query_string(&self) -> String {
        to_query_string(self)
    }

    pub fn from_query_string(query: &str) -> Result<Self, String> {
        from_query_string(query)
    }
}

/// Параметры ручки `GET /api/process/histogram/{path}`: пайплайн + параметры
/// гистограммы. В отличие от [`HistParams`], ответ ручки — уже посчитанная
/// гистограмма, а не сырые события: веб-клиенту события не нужны.
#[derive(PartialEq, Clone, Debug, Serialize, Deserialize)]
pub struct PointHistogramQuery {
    pub preprocess: PreprocessParams,
    pub process: ProcessParams,
    pub postprocess: Option<PostProcessParams>,
    pub histogram: HistogramParams,
}

impl PointHistogramQuery {
    /// Query string for `GET /api/process/histogram/{path}`: `params=<json>`.
    pub fn to_query_string(&self) -> String {
        to_query_string(self)
    }

    pub fn from_query_string(query: &str) -> Result<Self, String> {
        from_query_string(query)
    }
}

/// Ответ ручки `GET /api/process/histogram/{path}` (JSON): посчитанная
/// на сервере гистограмма + статические параметры точки. `None` — файл не
/// точка (`AcquirePoint`), как `Ok(None)` у [`crate::storage::process_point`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PointHistogramResult {
    pub histogram: PointHistogram,
    pub point: StaticPointParams,
}

#[derive(Serialize, Deserialize)]
struct ParamsQuery {
    params: String,
}

pub(crate) fn to_query_string(value: &impl Serialize) -> String {
    serde_qs::to_string(&ParamsQuery {
        params: serde_json::to_string(value).expect("params value is JSON"),
    })
    .expect("params query string")
}

pub(crate) fn from_query_string<T: DeserializeOwned>(query: &str) -> Result<T, String> {
    let wrapper: ParamsQuery = serde_qs::from_str(query).map_err(|err| err.to_string())?;
    serde_json::from_str(&wrapper.params).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::LIKHOVID_DEFAULT;

    #[test]
    fn hist_params_roundtrip_serde_qs() {
        let params = HistParams {
            preprocess: PreprocessParams::default(),
            process: ProcessParams {
                algorithm: LIKHOVID_DEFAULT,
                convert_to_kev: false,
            },
            postprocess: Some(PostProcessParams::default()),
        };
        let decoded = HistParams::from_query_string(&params.to_query_string()).unwrap();
        assert_eq!(params, decoded);

        let params = HistParams {
            preprocess: PreprocessParams::trapezoid(),
            process: ProcessParams::default(),
            postprocess: None,
        };
        let decoded = HistParams::from_query_string(&params.to_query_string()).unwrap();
        assert_eq!(params, decoded);
    }

    /// Ручка `/api/process/histogram`: тот же вид query, что у HistParams, плюс
    /// параметры гистограммы идут в том же JSON.
    #[test]
    fn point_histogram_query_roundtrip_serde_qs() {
        let query = PointHistogramQuery {
            preprocess: PreprocessParams::trapezoid(),
            process: ProcessParams::default(),
            postprocess: Some(PostProcessParams::default()),
            histogram: HistogramParams {
                range: 0.0..1000.0,
                bins: 100,
            },
        };
        let decoded = PointHistogramQuery::from_query_string(&query.to_query_string()).unwrap();
        assert_eq!(query, decoded);
    }
}
