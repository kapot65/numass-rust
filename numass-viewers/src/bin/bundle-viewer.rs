#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#[cfg(target_arch = "wasm32")]
fn main() {
    panic!("this binary is not meant to be run in browser")
}

#[cfg(target_family = "unix")]
use tikv_jemallocator::Jemalloc;
#[cfg(target_family = "unix")]
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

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
    filepath: Option<std::path::PathBuf>,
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
    use numass_viewers::bundle_viewer::BundleViewer;

    let args = Opt::parse();

    let filepath = args
        .filepath
        .unwrap_or_else(|| rfd::FileDialog::new().pick_file().expect("no file choosen"));

    let native_options = eframe::NativeOptions::default();

    eframe::run_native(
        std::fs::canonicalize(&filepath).unwrap().to_str().unwrap(),
        native_options,
        Box::new(|_ctx| {
            numass_viewers::apply_print_mode(&_ctx.egui_ctx, args.printmode);
            Ok(Box::new(BundleViewer::init_with_point(
                filepath,
                args.preprocess.unwrap_or_default(),
                args.process.unwrap_or_default(),
                args.postprocess.unwrap_or_default(),
            )))
        }),
    )
    .unwrap();
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn unknown_postprocess_step_is_rejected_before_file_selection() {
        let error = Opt::try_parse_from([
            "bundle-viewer",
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
        assert!(Opt::try_parse_from(["bundle-viewer"]).is_ok());
        for flag in ["--preprocess", "--process", "--postprocess"] {
            assert!(Opt::try_parse_from(["bundle-viewer", flag, "{"]).is_err());
        }
    }
}
