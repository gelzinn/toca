# Vendored crates

`gpui_renderer_wgpu` is GPUI's renderer for Linux, copied from crates.io (0.3.0) with one line
changed in `src/wgpu_renderer.rs`: the surface asks for `desired_maximum_frame_latency: 1`
instead of `2`, so the swapchain holds two images rather than three.

Every image is as large as the window, and a window's worth of pixels on the GPU costs about
4 bytes per pixel per image. With the depth buffer, GPUI keeps 16 bytes per pixel of the window;
with one image fewer it keeps 12. Measured with `nvidia-smi` on the headless sway of
`scripts/look`: 59 → 53 MiB at 1200×800, 187 → 155 MiB at 3840×2160. A file manager draws far
less than a frame's worth of work, so waiting for the previous frame costs nothing visible, and
input reaches the screen a frame sooner.

To update with GPUI: copy the new release over this folder and change the same line again.
`Cargo.toml` at the root applies it through `[patch.crates-io]`.
