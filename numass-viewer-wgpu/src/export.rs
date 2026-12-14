use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use numass_processing::{
    histogram::PointHistogram, query::PointHistogramResult, viewer::ViewerState,
};

use crate::charts::Mode;

type Points = BTreeMap<PathBuf, Arc<PointHistogramResult>>;

/// Export one TSV from the caller's freshly applied selection, never the full cache.
pub async fn save(mode: Mode, points: Points, applied: Arc<ViewerState>) -> Result<String, String> {
    let content = tsv(mode, &points, &applied)?;
    let name = match mode {
        Mode::Ppt => "PPT.tsv".to_owned(),
        Mode::Ppv => "PPV.tsv".to_owned(),
        Mode::Histogram if points.len() > 1 => "merged.tsv".to_owned(),
        Mode::Histogram => {
            let label = points
                .keys()
                .next()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("histogram");
            format!("{label}.tsv")
        }
    };
    let Some(file) = rfd::AsyncFileDialog::new()
        .add_filter("Tab-separated values", &["tsv"])
        .set_file_name(name)
        .save_file()
        .await
    else {
        return Ok("Export cancelled".into());
    };
    file.write(content.as_bytes())
        .await
        .map_err(|err| format!("Cannot save TSV: {err}"))?;
    // On the web rfd cannot tell whether the user accepted the download.
    let status = if cfg!(target_arch = "wasm32") {
        "TSV download offered"
    } else {
        "TSV saved"
    };
    Ok(format!("{status} · points: {}", points.len()))
}

// events_all indexes the bin grid and sums into usize; to_csv indexes each
// channel and adds one to its u8 label. Check their preconditions up front.
fn validate(hist: &PointHistogram, mode: Mode) -> Result<(), &'static str> {
    if hist.x.is_empty()
        || !hist.step.is_finite()
        || hist.step <= 0.0
        || hist.x.iter().any(|x| !x.is_finite())
    {
        return Err("Invalid histogram grid");
    }
    if mode == Mode::Histogram && (hist.channels.is_empty() || hist.channels.contains_key(&u8::MAX))
    {
        return Err("Missing or invalid histogram channels");
    }
    let mut total = 0usize;
    for bins in hist.channels.values() {
        if bins.len() != hist.x.len() {
            return Err("Mismatched histogram length");
        }
        for &value in bins {
            if !value.is_finite() || value < 0.0 {
                return Err("Invalid bin count");
            }
            if mode != Mode::Histogram {
                if value >= usize::MAX as f32 {
                    return Err("Count overflow");
                }
                total = total.checked_add(value as usize).ok_or("Count overflow")?;
            }
        }
    }
    Ok(())
}

fn tsv(mode: Mode, points: &Points, applied: &ViewerState) -> Result<String, String> {
    if points.is_empty() {
        return Err("No points selected".into());
    }
    for (path, result) in points {
        validate(&result.histogram, mode).map_err(|err| format!("{err} for {path:?}"))?;
    }
    let mut output = match mode {
        Mode::Ppv => String::from("path\tvoltage\tcount_rate\tcounts\teffective_time\n"),
        Mode::Ppt => String::from("path\ttime\ttime_raw\tcount_rate\tcounts\teffective_time\n"),
        Mode::Histogram => return histogram_tsv(points),
    };
    for (path, result) in points {
        let measured = numass_viewer_core::measurement(result, applied);
        let rate = measured
            .rate()
            .filter(|r| r.is_finite())
            .ok_or_else(|| format!("Undefined count rate for {path:?}"))?;
        let axis = if mode == Mode::Ppt {
            let time = result.point.start_time;
            format!("{time:?}\t{}", time.and_utc().timestamp())
        } else {
            if !result.point.hv.is_finite() {
                return Err(format!("Invalid voltage for {path:?}"));
            }
            result.point.hv.to_string()
        };
        let label = path
            .to_str()
            .ok_or_else(|| format!("Non-UTF-8 path: {path:?}"))?;
        if label.contains(['\t', '\n', '\r', '"']) {
            output.push('"');
            output.push_str(&label.replace('"', "\"\""));
            output.push('"');
        } else {
            output.push_str(label);
        }
        output.push_str(&format!(
            "\t{axis}\t{rate}\t{}\t{}\n",
            measured.counts, measured.seconds
        ));
    }
    Ok(output)
}

fn histogram_tsv(points: &Points) -> Result<String, String> {
    let mut selected = points.iter();
    let (_, first) = selected.next().ok_or("No points selected")?;
    if points.len() == 1 {
        return Ok(first.histogram.to_csv('\t'));
    }
    let mut merged = first.histogram.clone();
    for (path, result) in selected {
        let hist = &result.histogram;
        if hist.x != merged.x
            || hist.step != merged.step
            || hist.channels.keys().ne(merged.channels.keys())
        {
            return Err(format!("Mismatched histogram for {path:?}"));
        }
        for (sums, counts) in merged.channels.values_mut().zip(hist.channels.values()) {
            for (sum, count) in sums.iter_mut().zip(counts) {
                *sum += count;
                if !sum.is_finite() {
                    return Err(format!("Histogram overflow for {path:?}"));
                }
            }
        }
    }
    Ok(merged.to_csv('\t'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use numass_processing::{
        postprocess::PostProcessStep,
        preprocess::StaticPointParams,
        types::{Time, second},
    };

    fn point() -> PointHistogramResult {
        let mut histogram = PointHistogram::new(0.0..2.0, 2);
        histogram.add(0, 0.5);
        histogram.add(2, 1.5);
        PointHistogramResult {
            histogram,
            point: StaticPointParams {
                hv: 17_500.5,
                start_time: chrono::DateTime::from_timestamp_millis(1250)
                    .unwrap()
                    .naive_utc(),
                acquisition_time: Time::new::<second>(5.0),
                frame_len: Time::default(),
                bad_blocks: [0].into(),
            },
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn save_returns_validation_error_before_prompting() {
        let mut state = ViewerState::default();
        state.post_process.steps.clear();
        let mut bad = point();
        bad.point.acquisition_time = Time::default();
        let points = Points::from([("zero".into(), Arc::new(bad))]);
        let error = save(Mode::Ppt, points, Arc::new(state)).await.unwrap_err();
        assert!(error.contains("zero"));
    }

    #[test]
    fn empty_selection_never_produces_a_header_only_file() {
        for mode in [Mode::Histogram, Mode::Ppv, Mode::Ppt] {
            assert!(tsv(mode, &Points::new(), &ViewerState::default()).is_err());
        }
    }

    #[test]
    fn histogram_rejects_empty_or_incompatible_data() {
        let state = ViewerState::default();
        let mut empty = point();
        empty.histogram.clear();
        let mut points = Points::from([("a".into(), Arc::new(empty))]);
        assert!(tsv(Mode::Histogram, &points, &state).is_err());
        points.insert("a".into(), Arc::new(point()));
        let mut shifted = point();
        shifted.histogram.x[0] += 0.1;
        let mut other_channel = point();
        other_channel.histogram.add(1, 0.5);
        let mut short = point();
        short.histogram.channels.insert(0, vec![1.0]);
        for bad in [shifted, other_channel, short] {
            points.insert("b".into(), Arc::new(bad));
            assert!(tsv(Mode::Histogram, &points, &state).is_err());
        }
    }

    #[test]
    fn malformed_counts_are_rejected_before_counting_or_formatting() {
        for counts in [vec![f32::NAN, 0.0], vec![0.0, 1.0, 2.0]] {
            let mut bad = point();
            bad.histogram.channels.insert(0, counts);
            let points = Points::from([("bad".into(), Arc::new(bad))]);
            for mode in [Mode::Ppt, Mode::Ppv, Mode::Histogram] {
                assert!(tsv(mode, &points, &ViewerState::default()).is_err());
            }
        }
    }

    #[test]
    fn count_and_channel_overflow_return_errors() {
        let state = ViewerState::default();
        let mut bad = point();
        bad.histogram.channels.insert(0, vec![f32::MAX, 1.0]);
        let mut points = Points::from([("a".into(), Arc::new(bad))]);
        assert!(tsv(Mode::Ppv, &points, &state).is_err());
        points.insert("b".into(), points[&PathBuf::from("a")].clone());
        assert!(tsv(Mode::Histogram, &points, &state).is_err());
        let mut bad = point();
        bad.histogram.add(u8::MAX, 0.5);
        let points = Points::from([("bad".into(), Arc::new(bad))]);
        assert!(tsv(Mode::Histogram, &points, &state).is_err());
    }

    #[test]
    fn histogram_uses_original_channel_labels_and_merges_selected_counts() {
        let state = ViewerState::default();
        let first = Arc::new(point());
        let mut points = Points::from([("one".into(), first.clone())]);
        assert_eq!(
            tsv(Mode::Histogram, &points, &state).unwrap(),
            first.histogram.to_csv('\t')
        );
        let mut other = point();
        other.histogram.add(2, 0.5);
        points.insert("two".into(), Arc::new(other));
        assert_eq!(
            tsv(Mode::Histogram, &points, &state).unwrap(),
            "bin\tch 1\tch 3\t\n0.5000\t2\t1\t\n1.5000\t0\t2\t\n"
        );
        assert_eq!(first.histogram.channels[&0], [1.0, 0.0]);
    }

    #[test]
    fn ppt_keeps_utc_time_and_epoch_seconds_without_dropping_blocks() {
        let mut state = ViewerState::default();
        state.post_process.steps.clear();
        let points = Points::from([("set/α\t\"1\"".into(), Arc::new(point()))]);
        assert_eq!(
            tsv(Mode::Ppt, &points, &state).unwrap(),
            "path\ttime\ttime_raw\tcount_rate\tcounts\teffective_time\n\
             \"set/α\t\"\"1\"\"\"\t1970-01-01T00:00:01.250\t1\t0.4\t2\t5\n"
        );
    }

    #[test]
    fn invalid_scatter_point_rejects_entire_selection() {
        let state = ViewerState::default();
        let mut bad = point();
        bad.point.hv = f32::NAN;
        let mut points =
            Points::from([("a".into(), Arc::new(point())), ("b".into(), Arc::new(bad))]);
        assert!(tsv(Mode::Ppv, &points, &state).is_err());
        for seconds in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::from_bits(1)] {
            let mut bad = point();
            bad.point.bad_blocks.clear();
            bad.point.acquisition_time = Time::new::<second>(seconds);
            points.insert("b".into(), Arc::new(bad));
            for mode in [Mode::Ppt, Mode::Ppv] {
                assert!(tsv(mode, &points, &state).unwrap_err().contains('b'));
            }
        }
    }

    #[test]
    fn ppv_preserves_relative_labels_and_uses_applied_duration() {
        let points = Points::from([
            ("a/point".into(), Arc::new(point())),
            ("b/point".into(), Arc::new(point())),
        ]);
        let mut state = ViewerState::default();
        state.post_process.steps = vec![PostProcessStep::DropBadBlocks {}];
        assert_eq!(
            tsv(Mode::Ppv, &points, &state).unwrap(),
            "path\tvoltage\tcount_rate\tcounts\teffective_time\n\
             a/point\t17500.5\t0.5\t2\t4\n\
             b/point\t17500.5\t0.5\t2\t4\n"
        );
    }
}
