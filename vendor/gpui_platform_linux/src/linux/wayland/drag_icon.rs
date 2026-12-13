//! A picture for the compositor to move with the pointer while a file drag is outside every
//! window, where GPUI draws nothing. The app draws it, knowing what's dragged and how it should
//! look; here it's only put on the surface `wl_data_device.start_drag` takes for it.

use std::{
    cell::RefCell,
    fs::File,
    io::Write,
    os::fd::{AsFd, FromRawFd},
};

use wayland_client::{
    Proxy, QueueHandle,
    protocol::{wl_buffer, wl_compositor, wl_shm, wl_surface},
};

use super::WaylandClientStatePtr;

/// A picture for the next file drag to show beside the pointer.
pub struct DragIcon {
    /// How wide the picture is, in its own pixels.
    pub width: u32,
    /// How tall the picture is, in its own pixels.
    pub height: u32,
    /// Premultiplied ARGB, row after row, four bytes a pixel in the order `wl_shm`'s ARGB8888
    /// keeps them: blue, green, red, alpha.
    pub pixels: Vec<u8>,
    /// How many of the picture's pixels make a logical one. The width and height are multiples
    /// of it.
    pub scale: u32,
    /// Where the picture's top-left corner sits from the pointer, in logical pixels.
    pub offset: (i32, i32),
}

thread_local! {
    static NEXT: RefCell<Option<DragIcon>> = const { RefCell::new(None) };
}

/// Sets the picture the next file drag handed to the compositor shows beside the pointer. Set
/// as the drag is about to leave the window, from the callback that gives what it carries; the
/// drag takes it, and the one after shows none unless it's set again.
pub fn set_drag_icon(icon: Option<DragIcon>) {
    NEXT.with(|next| *next.borrow_mut() = icon);
}

pub(super) fn take() -> Option<DragIcon> {
    NEXT.with(|next| next.borrow_mut().take())
}

/// A picture on the surface the compositor moves with the pointer.
pub(super) struct IconSurface {
    surface: wl_surface::WlSurface,
    buffer: wl_buffer::WlBuffer,
    offset: (i32, i32),
}

impl IconSurface {
    pub(super) fn new(
        icon: DragIcon,
        compositor: &wl_compositor::WlCompositor,
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<WaylandClientStatePtr>,
    ) -> Option<Self> {
        let DragIcon {
            width,
            height,
            pixels,
            scale,
            offset,
        } = icon;
        let stride = width.checked_mul(4)?;
        let len = stride
            .checked_mul(height)
            .filter(|&len| i32::try_from(len).is_ok())?;
        let fits =
            width > 0 && height > 0 && scale > 0 && width % scale == 0 && height % scale == 0;
        if !fits || pixels.len() != len as usize {
            log::warn!(
                "drag icon of {width}×{height} at {scale}× with {} bytes left out",
                pixels.len()
            );
            return None;
        }
        // SAFETY: the name is NUL-terminated, and memfd_create gives a new descriptor or -1.
        let fd = unsafe { libc::memfd_create(c"gpui-drag-icon".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: the descriptor was just made, and nothing else holds it.
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(&pixels).ok()?;
        let pool = shm.create_pool(file.as_fd(), len as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            wl_shm::Format::Argb8888,
            qh,
            (),
        );
        pool.destroy();
        let surface = compositor.create_surface(qh, ());
        surface.set_buffer_scale(scale as i32);
        Some(Self {
            surface,
            buffer,
            offset,
        })
    }

    pub(super) fn surface(&self) -> &wl_surface::WlSurface {
        &self.surface
    }

    /// Puts the picture on its surface, once the drag has made it the drag's icon.
    pub(super) fn show(&self) {
        let (x, y) = self.offset;
        if self.surface.version() >= wl_surface::REQ_OFFSET_SINCE {
            self.surface.attach(Some(&self.buffer), 0, 0);
            self.surface.offset(x, y);
        } else {
            self.surface.attach(Some(&self.buffer), x, y);
        }
        self.surface.damage(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
    }

    pub(super) fn destroy(self) {
        self.surface.destroy();
        self.buffer.destroy();
    }
}
