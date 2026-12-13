# Vendored crates

Each is GPUI's own, copied from crates.io with a few lines changed, and `Cargo.toml` at the
root applies it through `[patch.crates-io]`. To update with GPUI: copy the new release over its
folder and make the same changes again.

## gpui_renderer_wgpu

GPUI's renderer for Linux (0.3.0), with one line changed in `src/wgpu_renderer.rs`: the surface
asks for `desired_maximum_frame_latency: 1` instead of `2`, so the swapchain holds two images
rather than three.

Every image is as large as the window, and a window's worth of pixels on the GPU costs about
4 bytes per pixel per image. With the depth buffer, GPUI keeps 16 bytes per pixel of the window;
with one image fewer it keeps 12. Measured with `nvidia-smi` on the headless sway of
`scripts/look`: 59 → 53 MiB at 1200×800, 187 → 155 MiB at 3840×2160. A file manager draws far
less than a frame's worth of work, so waiting for the previous frame costs nothing visible, and
input reaches the screen a frame sooner.

## gpui_platform_linux

GPUI's Linux platform (0.3.0), changed in `src/linux/wayland/client.rs`, with one file added:

- A file drag handed to the compositor ends at the next mouse button the app hears, when the
  compositor never said it had ended. Hyprland says nothing when the program the files are let
  go over never says it's done with them, and holds on to the drag until its source goes; no
  drag holds the pointer while the app hears its buttons. A drag that starts lets go of one
  still hanging too.
- A file drag shows a picture beside the pointer once it's out of the window, where GPUI shows
  nothing. `set_drag_icon`, in the new `src/linux/wayland/drag_icon.rs`, takes the picture as
  pixels the app draws (toca draws the chip it shows inside the window, in
  `crates/app/src/drag_icon.rs`), and the drag puts it on the surface `start_drag` takes for
  its icon, letting it go with the drag. `linux.rs`, `wayland.rs` and `gpui_platform_linux.rs`
  each gain a line to make `set_drag_icon` and `DragIcon` public.
