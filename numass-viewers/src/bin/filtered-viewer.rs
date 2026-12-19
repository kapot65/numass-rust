#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_family = "unix")]
use tikv_jemallocator::Jemalloc;
#[cfg(target_family = "unix")]
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

#[cfg(target_arch = "wasm32")]
fn main() {
    panic!("this binary is not meant to be run in browser")
}

#[cfg(not(target_arch = "wasm32"))]
use clap::Parser;
#[cfg(not(target_arch = "wasm32"))]
use numass_processing::{
    postprocess::PostProcessParams, preprocess::PreprocessParams, process::ProcessParams,
};

#[cfg(not(target_arch = "wasm32"))]
#[derive(Parser, Debug)]
#[clap(author, version, about, long_about = None)]
struct Opt {
    /// point file location
    filepath: std::path::PathBuf,
    /// minimal amplitude in range
    #[clap(long, default_value_t = 0.0)]
    min: f32,
    /// maximal amplitude in range
    #[clap(long, default_value_t = 27.0)]
    max: f32,
    /// preprocess params serialized to json
    #[clap(long, value_parser = |s: &str| serde_json::from_str::<PreprocessParams>(s))]
    preprocess: Option<PreprocessParams>,
    /// process params serialized to json
    #[clap(long, value_parser = |s: &str| serde_json::from_str::<ProcessParams>(s))]
    process: Option<ProcessParams>,
    /// postprocess params serialized to json
    #[clap(long, value_parser = |s: &str| serde_json::from_str::<PostProcessParams>(s))]
    postprocess: Option<PostProcessParams>,
    /// print mode: light theme, bold text, thicker curves
    #[clap(long = "printmode")]
    printmode: bool,
}

#[cfg(not(target_arch = "wasm32"))]
#[tokio::main]
async fn main() {
    use egui_extras::install_image_loaders;
    use numass_viewers::filtered_viewer::FilteredViewer;

    let args = Opt::parse();
    let filepath = args.filepath;
    let range = args.min..args.max;

    let viewer = FilteredViewer::init_with_point(
        filepath.clone(),
        args.preprocess.unwrap_or_default(),
        args.process.unwrap_or_default(),
        args.postprocess.unwrap_or_default(),
        range,
    )
    .await;

    let native_options = eframe::NativeOptions::default();
    eframe::run_native(
        format!("filtered {filepath:?}").as_str(),
        native_options,
        Box::new(move |ctx| {
            install_image_loaders(&ctx.egui_ctx);
            numass_viewers::apply_print_mode(&ctx.egui_ctx, args.printmode);
            Ok(Box::new(viewer))
        }),
    )
    .unwrap();
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn unknown_postprocess_step_is_an_argument_error() {
        let error = Opt::try_parse_from([
            "filtered-viewer",
            "point",
            "--postprocess",
            r#"{"steps":[{"UnknownStep":{}}]}"#,
        ])
        .unwrap_err()
        .to_string();
        assert!(error.contains("--postprocess"), "{error}");
        assert!(error.contains("unknown variant `UnknownStep`"), "{error}");
    }

    #[test]
    fn json_options_can_be_omitted_but_not_malformed() {
        let args = ["filtered-viewer", "point"];
        assert!(Opt::try_parse_from(args).is_ok());
        for flag in ["--preprocess", "--process", "--postprocess"] {
            assert!(Opt::try_parse_from(args.into_iter().chain([flag, "{"])).is_err());
        }
    }
}
