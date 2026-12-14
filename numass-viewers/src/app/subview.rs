use super::{PlotMode, ViewerState};
#[cfg(any(target_arch = "wasm32", test))]
use numass_processing::viewer::ViewerMode;
use std::ops::Range;

enum Subview {
    Filtered(Range<f32>),
    Waveforms,
    Triggers,
    Bundles,
}

impl Subview {
    fn filtered(mode: PlotMode, bounds: Range<f32>) -> Self {
        Self::Filtered(match mode {
            PlotMode::Histogram => bounds,
            PlotMode::PPT | PlotMode::PPV => 0.0..27.0,
        })
    }

    #[cfg(any(target_arch = "wasm32", test))]
    fn web_mode(&self, path: &str, params: &ViewerState) -> ViewerMode {
        let filepath = path.into();
        let preprocess = params.preprocess.clone();
        match self {
            Self::Filtered(range) => ViewerMode::FilteredEvents {
                filepath,
                preprocess,
                process: params.process.clone(),
                postprocess: params.post_process.clone(),
                range: range.clone(),
            },
            Self::Bundles => ViewerMode::Bundles {
                filepath,
                preprocess,
                process: params.process.clone(),
                postprocess: params.post_process.clone(),
            },
            Self::Waveforms => ViewerMode::Waveforms {
                filepath,
                preprocess,
            },
            Self::Triggers => ViewerMode::Triggers {
                filepath,
                preprocess,
            },
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn program(&self) -> &'static str {
        match self {
            Self::Waveforms => "point-viewer",
            Self::Triggers => "trigger-viewer",
            Self::Bundles => "bundle-viewer",
            Self::Filtered(_) => "filtered-viewer",
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn command(
        &self,
        path: &str,
        params: &ViewerState,
        printmode: bool,
    ) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(self.program());
        command
            .arg(path)
            .arg("--preprocess")
            .arg(serde_json::to_string(&params.preprocess).unwrap());
        if matches!(self, Self::Bundles | Self::Filtered(_)) {
            command
                .arg("--process")
                .arg(serde_json::to_string(&params.process).unwrap())
                .arg("--postprocess")
                .arg(serde_json::to_string(&params.post_process).unwrap());
        }
        if let Self::Filtered(range) = self {
            command
                .arg(format!("--min={}", range.start))
                .arg(format!("--max={}", range.end));
        }
        if printmode {
            command.arg("--printmode");
        }
        command
    }
}

pub(super) fn buttons(
    ui: &mut egui::Ui,
    marked: Option<&str>,
    params: &ViewerState,
    plot: PlotMode,
    bounds: Range<f32>,
) {
    for (view, label) in [
        (Subview::filtered(plot, bounds), "waveforms (in window)"),
        (Subview::Waveforms, "waveforms (all)"),
        (Subview::Triggers, "triggers"),
        (Subview::Bundles, "bundles"),
    ] {
        #[cfg(not(target_arch = "wasm32"))]
        let available = which::which(view.program()).is_ok();
        #[cfg(target_arch = "wasm32")]
        let available = true;

        let button = ui
            .add_enabled(marked.is_some() && available, egui::Button::new(label))
            .on_disabled_hover_ui(|ui| {
                #[cfg(not(target_arch = "wasm32"))]
                if !available {
                    ui.colored_label(
                        egui::Color32::RED,
                        format!("{} must be in PATH", view.program()),
                    );
                }
                if marked.is_none() {
                    ui.colored_label(egui::Color32::RED, "Open or mark exactly one file");
                }
            });
        if button.clicked()
            && let Some(path) = marked
        {
            #[cfg(not(target_arch = "wasm32"))]
            view.command(path, params, numass_processing::print_mode::enabled())
                .spawn()
                .unwrap();
            #[cfg(target_arch = "wasm32")]
            {
                let search = view.web_mode(path, params).to_query_string();
                eframe::web_sys::window()
                    .unwrap()
                    .open_with_url(&format!("/?{search}"))
                    .unwrap();
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn filtered_range_matches_on_web_and_native() {
        let params = ViewerState::default();
        for (mode, expected) in [
            (PlotMode::PPT, 0.0..27.0),
            (PlotMode::PPV, 0.0..27.0),
            (PlotMode::Histogram, -2.5..4.5),
        ] {
            let view = Subview::filtered(mode, -2.5..4.5);
            let query = view.web_mode("a point", &params).to_query_string();
            let ViewerMode::FilteredEvents { range, .. } =
                ViewerMode::from_query_string(&query).unwrap()
            else {
                panic!("wrong web viewer")
            };
            assert_eq!(range, expected);
            let cmd = view.command("a point", &params, false);
            let args: Vec<_> = cmd
                .as_std()
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect();
            assert!(args.contains(&format!("--min={}", expected.start).as_str()));
            assert!(args.contains(&format!("--max={}", expected.end).as_str()));
        }
    }

    #[test]
    fn native_launches_route_to_the_matching_binary_with_printmode() {
        let params = ViewerState::default();
        for (view, program) in [
            (Subview::Waveforms, "point-viewer"),
            (Subview::Triggers, "trigger-viewer"),
            (Subview::Bundles, "bundle-viewer"),
            (Subview::Filtered(-3.0..5.0), "filtered-viewer"),
        ] {
            for printmode in [true, false] {
                let cmd = view.command("a point", &params, printmode);
                let cmd = cmd.as_std();
                assert_eq!(cmd.get_program(), program);
                let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
                assert_eq!(args[0], "a point");
                assert_eq!(args[1], "--preprocess");
                assert_eq!(args[2], serde_json::to_string(&params.preprocess).unwrap());
                assert_eq!(args.contains(&"--printmode"), printmode);
                let pipeline = matches!(view, Subview::Bundles | Subview::Filtered(_));
                assert_eq!(args.contains(&"--process"), pipeline);
                assert_eq!(args.contains(&"--postprocess"), pipeline);
                if matches!(view, Subview::Filtered(_)) {
                    assert!(args.contains(&"--min=-3") && args.contains(&"--max=5"));
                }
            }
        }
    }
}
