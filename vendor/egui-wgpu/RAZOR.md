# egui-wgpu 0.38.0, vendored for Razor

Upstream: https://github.com/emilk/egui/tree/main/crates/egui-wgpu (MIT OR Apache-2.0). Patched in through `[patch.crates-io]` in the root Cargo.toml. Every change is marked with a `Razor:` comment.

Why: when the GPU device is lost (a driver reset on Baron's R7, or `RAZOR_FAULT=lost`), `Queue::write_buffer_with` returns `None` and upstream `Renderer::update_buffers` panics ("Failed to create staging buffer for index data"). The device-lost callback can arrive after the app's last check of the frame, so eframe paints at least one frame on the dead device before Razor closes the window and opens a new device (`crates/razor-app/src/wire/recover.rs`). That paint must not panic.

- `renderer.rs`: no staging buffer for the index or vertex data logs a warning, clears the slices and marks the frame lost (`Renderer::frame_lost`); `render` draws nothing for a lost frame.
- `winit.rs`: `Painter::paint_and_update_textures` skips acquiring, drawing and presenting a lost frame (textures marked for freeing are still freed).
- Comments: the few em dashes upstream are rewritten (repo rule: ASCII only).
