//! The strips along the panes' inner edges that resize them.

use gpui::{App, ClickEvent, Context, Div, DragMoveEvent, Window, div, prelude::*, px};
use toca_core::layout as widths;

use crate::{
    layout::{self, WindowLayout},
    theme::Theme,
};

/// The list keeps at least this much of the window when a pane is dragged wider.
const LIST_ROOM: f32 = 320.;

#[derive(Clone, Copy)]
pub(super) enum Edge {
    Sidebar,
    Preview,
}

/// What a pane's edge carries while it's dragged. It draws nothing under the pointer: the pane
/// itself follows.
pub(super) struct Resizing(Edge);

impl Render for Resizing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The strip along a pane's inner edge that resizes it: dragged, the pane follows the pointer;
/// double-clicked, it goes back to its first width.
pub(super) fn resize_handle(edge: Edge, theme: &Theme) -> gpui::Stateful<Div> {
    let (id, group) = match edge {
        Edge::Sidebar => ("resize-sidebar", "resize-sidebar"),
        Edge::Preview => ("resize-preview", "resize-preview"),
    };
    let line = div().absolute().top_0().bottom_0().w(px(2.)).group_hover(group, |s| s.bg(theme.accent));
    let handle = div()
        .id(id)
        .group(group)
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(6.))
        .cursor_col_resize()
        .on_drag(Resizing(edge), |resizing, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| Resizing(resizing.0))
        })
        .on_click(move |event: &ClickEvent, _, cx: &mut App| {
            if event.click_count() == 2 {
                layout::change(cx, |saved| match edge {
                    Edge::Sidebar => saved.sidebar = widths::SIDEBAR,
                    Edge::Preview => saved.preview = widths::PREVIEW,
                });
                cx.refresh_windows();
            }
        });
    match edge {
        Edge::Sidebar => handle.right_0().child(line.right_0()),
        Edge::Preview => handle.left_0().child(line.left_0()),
    }
}

/// Moves the dragged edge to the pointer, leaving the list its room.
pub(super) fn follow(event: &DragMoveEvent<Resizing>, window: &Window, cx: &mut App) {
    let x = f32::from(event.event.position.x);
    let window_width = f32::from(window.viewport_size().width);
    let edge = event.drag(cx).0;
    let panes = cx.global_mut::<WindowLayout>();
    let preview = if panes.preview { panes.saved.preview } else { 0. };
    match edge {
        Edge::Sidebar => {
            let most = window_width - preview - LIST_ROOM;
            panes.saved.sidebar = widths::clamp_sidebar(x.min(most));
        }
        Edge::Preview => {
            let most = window_width - panes.saved.sidebar - LIST_ROOM;
            panes.saved.preview = widths::clamp_preview((window_width - x).min(most));
        }
    }
}
