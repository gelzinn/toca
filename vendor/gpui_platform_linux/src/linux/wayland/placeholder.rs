//! A window's first picture: its background, a single colour, put on the surface as soon as the
//! compositor first configures the window, so the window shows without waiting for the GPU to
//! draw its first frame. The app says what colour its windows start as; without one, a window
//! shows when its first frame is drawn, as before.

use std::cell::Cell;

use gpui::Rgba;
use wayland_client::protocol::wl_surface;
use wayland_protocols::wp::{
    single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
    viewporter::client::wp_viewport,
};

use super::WaylandClientStatePtr;

thread_local! {
    static COLOR: Cell<Option<Rgba>> = const { Cell::new(None) };
}

/// Sets the colour the app's windows show until their first frame is drawn: the background
/// the app paints them with. Only opaque windows whose decorations the compositor draws show
/// it, as any other window has see-through parts the colour would cover.
pub fn set_window_placeholder(color: Option<Rgba>) {
    COLOR.with(|cell| cell.set(color));
}

/// Whether a window can be shown in the placeholder colour: the app set one, and the compositor
/// can scale a single pixel to the window's size.
pub(super) fn can_show(
    viewport: Option<&wp_viewport::WpViewport>,
    manager: Option<&WpSinglePixelBufferManagerV1>,
) -> bool {
    COLOR.with(Cell::get).is_some() && viewport.is_some() && manager.is_some()
}

/// Shows the placeholder colour on the surface, at the window's size in logical pixels, when
/// the app set one and the compositor can scale a single pixel to it. Returns whether it did.
pub(super) fn show(
    surface: &wl_surface::WlSurface,
    viewport: Option<&wp_viewport::WpViewport>,
    manager: Option<&WpSinglePixelBufferManagerV1>,
    qh: &wayland_client::QueueHandle<WaylandClientStatePtr>,
    (width, height): (i32, i32),
) -> bool {
    let Some(color) = COLOR.with(Cell::get) else {
        return false;
    };
    let (Some(viewport), Some(manager)) = (viewport, manager) else {
        return false;
    };
    if width <= 0 || height <= 0 {
        return false;
    }
    let channel = |value: f32| (f64::from(value.clamp(0.0, 1.0)) * f64::from(u32::MAX)) as u32;
    // Alpha is premultiplied, and the window is opaque.
    let buffer = manager.create_u32_rgba_buffer(
        channel(color.r),
        channel(color.g),
        channel(color.b),
        u32::MAX,
        qh,
        (),
    );
    surface.attach(Some(&buffer), 0, 0);
    viewport.set_destination(width, height);
    surface.damage_buffer(0, 0, 1, 1);
    surface.commit();
    // A single-pixel buffer has no storage of the app's to reuse, so it can go once committed.
    buffer.destroy();
    true
}
