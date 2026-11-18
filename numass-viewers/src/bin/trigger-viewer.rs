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
#[tokio::main]
async fn main() {
    use clap::Parser;
    use numass_viewers::trigger_viewer::TriggerViewer;

    #[derive(Parser, Debug)]
    #[clap(author, version, about, long_about = None)]
    struct Opt {
        /// point file location
        filepath: Option<std::path::PathBuf>,
        /// preprocess params serialized to json
        #[clap(long)]
        preprocess: Option<String>,
        /// print mode: light theme, bold text, thicker curves
        #[clap(long = "printmode")]
        printmode: bool,
    }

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
            let preprocess = if let Some(preprocess) = args.preprocess {
                serde_json::from_str(&preprocess).expect("cant parse preprocess param")
            } else {
                numass_processing::preprocess::PreprocessParams::default()
            };

            Ok(Box::new(TriggerViewer::init_with_point(
                filepath, preprocess,
            )))
        }),
    )
    .unwrap();
}
