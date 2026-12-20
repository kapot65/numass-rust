# iced_plot 0.6.0 (MIT)

`src/plot_state.rs`, `src/message.rs`, `src/plot_widget.rs`: distinguish pan/zoom from layout and autoscale, and let a replacement waveform restore the exact camera center and half extents. Axis limits would add padding and override double-click autoscale. Check the viewer's `charts::camera` headless tests before switching back to upstream.

`src/axes_labels.rs`: with the `canvas` feature, draw Y titles bottom-to-top in a narrow strip for both plot renderers. Tick labels stay horizontal. Check `canvas_shading_tracks_zoom` and `gpu_shading_tracks_zoom` before switching back to upstream.

`src/legend.rs`: use ↓ and → for the legend toggle. Iced's bundled Fira Sans lacks ▼ and ▶, and the browser build has no system font fallback. Check both states in WASM before switching back to upstream.

Source: [upstream c2df34b](https://github.com/donkeyteethUX/iced_plot/tree/c2df34b946c9248593f905b96f82adc7439c2e40), from the crates.io release. Only `src`, license, README and the original manifest without examples/dev dependencies are included.

`src/plot_widget.rs`: track instances prepared this frame and evict stale GPU renderers in `Pipeline::trim`. Upstream keeps a renderer per historical widget ID, including its MSAA targets, buffers and pipelines. Switch back to crates.io when upstream handles eviction and the viewer's `replacing_batch_releases_gpu_resources` test passes with `--ignored`.
