mod app;
mod catalog;
mod charts;
mod export;
mod inspection;
mod parameters;
mod source;

use std::{borrow::Cow, path::PathBuf};

fn action_button<'a, M: 'a>(label: impl Into<Cow<'a, str>>) -> iced::widget::Button<'a, M> {
    use iced::widget::{button, text};
    button(text(label.into()).size(13).wrapping(text::Wrapping::None))
        .padding([5, 8])
        .clip(true)
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(clap::Parser)]
#[command(version, about = "Browse NUMASS spectra with Iced and wgpu")]
struct Options {
    #[arg(long, default_value = ".")]
    directory: PathBuf,
    /// Browse a read-only WebDAV directory instead of the local filesystem.
    #[arg(long, conflicts_with = "directory", value_name = "URL")]
    webdav: Option<String>,
    /// Use Basic authentication over HTTPS, reading NUMASS_WEBDAV_PASSWORD.
    #[arg(long, requires = "webdav")]
    webdav_user: Option<String>,
    #[arg(long)]
    printmode: bool,
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn webdav_is_an_alternative_to_a_local_directory() {
    use clap::Parser;
    let args = ["viewer", "--webdav", "http://localhost/files/"];
    assert!(Options::try_parse_from(args).is_ok());
    assert!(Options::try_parse_from(args.into_iter().chain(["--directory", "."])).is_err());
}

#[cfg(not(target_arch = "wasm32"))]
impl Options {
    fn source(&self) -> Result<(PathBuf, source::Source), String> {
        let Some(url) = &self.webdav else {
            return Ok((self.directory.clone(), source::Source::default()));
        };
        let password = self
            .webdav_user
            .as_ref()
            .map(|_| {
                std::env::var("NUMASS_WEBDAV_PASSWORD")
                    .map_err(|_| "Set NUMASS_WEBDAV_PASSWORD for --webdav-user")
            })
            .transpose()?;
        let credentials = self.webdav_user.as_deref().zip(password.as_deref());
        Ok((PathBuf::new(), source::Source::webdav(url, credentials)?))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> iced::Result {
    let (root, source, print) = {
        use clap::{CommandFactory, Parser};
        let opts = Options::parse();
        let (root, source) = opts.source().unwrap_or_else(|error| {
            Options::command()
                .error(clap::error::ErrorKind::ValueValidation, error)
                .exit()
        });
        (root, source, opts.printmode)
    };
    run(root, source, print, false)
}

#[cfg(target_arch = "wasm32")]
fn main() {
    console_error_panic_hook::set_once();
    wasm_bindgen_futures::spawn_local(async {
        let webgl = !iced::wgpu::util::is_browser_webgpu_supported().await;
        run(PathBuf::new(), source::Source::default(), false, webgl).expect("start NUMASS viewer");
    });
}

fn run(root: PathBuf, source: source::Source, print: bool, webgl: bool) -> iced::Result {
    numass_processing::print_mode::set(print);
    iced::application(
        move || {
            let (mut viewer, task) = app::Viewer::new(root.clone(), source.clone());
            viewer.canvas = webgl;
            (viewer, task)
        },
        app::Viewer::update,
        app::Viewer::view,
    )
    // On WebGL, resolving MSAA after a Canvas shrinks or disappears can leave
    // the previous waveform visible behind the empty-selection prompt.
    .antialiasing(!webgl)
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
