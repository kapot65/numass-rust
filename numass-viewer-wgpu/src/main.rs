mod app;
mod catalog;
mod charts;
mod export;
mod parameters;

use std::path::PathBuf;

#[cfg(not(target_arch = "wasm32"))]
#[derive(clap::Parser)]
#[command(version, about = "Browse NUMASS spectra with Iced and wgpu")]
struct Options {
    #[arg(long, default_value = ".")]
    directory: PathBuf,
    #[arg(long)]
    printmode: bool,
}

fn main() -> iced::Result {
    #[cfg(not(target_arch = "wasm32"))]
    let (root, print) = {
        use clap::Parser;
        let opts = Options::parse();
        (opts.directory, opts.printmode)
    };
    #[cfg(target_arch = "wasm32")]
    let (root, print) = {
        console_error_panic_hook::set_once();
        (PathBuf::new(), false)
    };
    numass_processing::print_mode::set(print);
    iced::application(
        move || app::Viewer::new(root.clone()),
        app::Viewer::update,
        app::Viewer::view,
    )
    .title("NUMASS · Data viewer")
    .subscription(app::Viewer::subscription)
    .theme(if print {
        iced::Theme::Light
    } else {
        iced::Theme::Dark
    })
    .window_size((1280.0, 800.0))
    .run()
}
