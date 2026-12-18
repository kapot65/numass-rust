# iced_plot 0.6.0 (MIT)

Source: [upstream c2df34b](https://github.com/donkeyteethUX/iced_plot/tree/c2df34b946c9248593f905b96f82adc7439c2e40), from the crates.io release. Only `src`, license, README and the original manifest without examples/dev dependencies are included.

`src/plot_widget.rs`: track instances prepared this frame and evict stale GPU renderers in `Pipeline::trim`. Upstream keeps a renderer per historical widget ID, including its MSAA targets, buffers and pipelines. Switch back to crates.io when upstream handles eviction and the viewer's `replacing_batch_releases_gpu_resources` test passes with `--ignored`.
