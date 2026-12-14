# Vendored crates

Each is GPUI's own, copied from crates.io with a few lines changed, and `Cargo.toml` at the
root applies it through `[patch.crates-io]`. To update with GPUI: copy the new release over its
folder and make the same changes again.

## gpui_renderer_wgpu

GPUI's renderer for Linux (0.3.0), changed so that a window draws sooner and with less memory:

- `src/wgpu_renderer.rs`: the surface asks for `desired_maximum_frame_latency: 1` instead of
  `2`, so the swapchain holds two images rather than three. Every image is as large as the
  window, and a window's worth of pixels on the GPU costs about 4 bytes per pixel per image.
  With the depth buffer, GPUI keeps 16 bytes per pixel of the window; with one image fewer it
  keeps 12. Measured with `nvidia-smi` on the headless sway of `scripts/look`: 59 → 53 MiB at
  1200×800, 187 → 155 MiB at 3840×2160. A file manager draws far less than a frame's worth of
  work, so waiting for the previous frame costs nothing visible, and input reaches the screen a
  frame sooner.
- `src/wgpu_context.rs` and `src/wgpu_renderer.rs`: the first window is drawn with Vulkan alone
  when it can be, OpenGL being loaded only for a window Vulkan can't draw (GPUI loads both for
  every window, and EGL costs about 30 ms). `WgpuContext::start_vulkan_instance` makes the
  Vulkan instance on a thread of its own, as loading the drivers takes tens of milliseconds
  (NVIDIA's about 70); the first window takes it from there, and
  `WgpuContext::when_vulkan_instance_ready` says when it can without waiting.
- `src/wgpu_renderer.rs`: the shaders are compiled, and the pipelines built, side by side, each
  on a thread of its own.
- `src/wgpu_atlas.rs`: `WgpuAtlas::without_gpu` makes an atlas that takes tiles before there's
  a GPU, uploading them once `attach` gives it one, and `WgpuRenderer::new_with_atlas` draws
  with it. GPUI lays out and paints a window as it opens, so a window shown before the GPU is
  ready paints into such an atlas.
- `src/cosmic_text_system.rs`: the system's fonts are loaded on a thread of their own (about
  20 ms with a few thousand installed), the first use of the text system waiting for them.

## gpui_platform_linux

GPUI's Linux platform (0.3.0), changed in `src/linux/wayland/client.rs` and
`src/linux/wayland/window.rs`, with two files added:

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
- A window shows as soon as the compositor first configures it, in the colour the app sets
  with `set_window_placeholder` (toca sets its theme's background), rather than once the GPU
  has drawn its first frame, which can take a hundred milliseconds the first time. The new
  `src/linux/wayland/placeholder.rs` puts a single-pixel buffer (`wp_single_pixel_buffer_v1`)
  on the surface, scaled to the window by the viewporter, and `window.rs` makes the first
  window's renderer only after that, as Vulkan and EGL take the surface over then and, with
  explicit sync, a buffer of the app's own is a protocol error from there on. Until the GPU is
  ready the window keeps handling events, showing the colour at the size each configure gives.
  Only an opaque window whose decorations the compositor draws is shown early; any other, and
  any window on a compositor without either protocol, shows when its first frame is drawn, as
  before. `linux.rs`, `wayland.rs` and `gpui_platform_linux.rs` each make
  `set_window_placeholder` public.
- A window whose decorations the compositor draws starts its renderer opaque. GPUI asks for
  those decorations and an opaque background as soon as the window exists; starting see-through
  built the renderer's pipelines a second time when it did.
