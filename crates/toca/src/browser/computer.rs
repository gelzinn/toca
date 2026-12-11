//! The Computer view: every drive, with how full it is.

use super::*;

impl Browser {
    pub(super) fn render_computer(&self, computer: &Computer, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.global::<Theme>().clone();
        if computer.drives.is_empty() {
            let text = if computer.loading { "" } else { "No drives are mounted" };
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted)
                .child(text)
                .into_any_element();
        }
        let tiles = computer.drives.iter().enumerate().map(|(ix, drive)| {
            let selected = computer.selected == Some(ix);
            let fraction = drive.space.map_or(0., |s| s.fraction());
            // Nearly full is worth noticing from across the room, as on Windows.
            let bar = if fraction >= 0.9 { theme.error } else { theme.accent };
            let usage = match drive.space {
                Some(space) => format!("{} free of {}", fmt::size(space.free), fmt::size(space.total)),
                None => "Size unknown".to_string(),
            };
            let mut details = vec![drives::describe_fs(&drive.fs_type)];
            if let Some(label) = drive.label.as_ref().filter(|l| **l != drive.name) {
                details.insert(0, label.clone());
            }
            div()
                .id(("drive", ix))
                .w(px(320.))
                .p_3()
                .gap_3()
                .flex()
                .items_center()
                .rounded(theme.radius.max(px(4.)))
                .border_1()
                .cursor_pointer()
                .when(selected, |tile| tile.bg(theme.selection).border_color(theme.selection))
                .when(!selected, |tile| {
                    tile.bg(theme.surface).border_color(theme.border).hover(|tile| tile.bg(theme.hover))
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.focus.focus(window, cx);
                    this.select(ix, cx);
                    if event.modifiers().control {
                        this.open_selected_in_new_tab(cx);
                    } else if event.click_count() >= 2 {
                        this.open_selected(cx);
                    }
                }))
                .child(
                    div()
                        .w(px(36.))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .text_color(if selected { theme.accent } else { theme.muted })
                        .child(icons::glyph(icons::drive(drive), px(30.), &theme)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(drive.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.))
                                        .text_color(theme.muted)
                                        .child(details.join(" · ")),
                                ),
                        )
                        .child(
                            div()
                                .h(px(6.))
                                .w_full()
                                .rounded_full()
                                .bg(theme.border)
                                .child(div().h_full().w(relative(fraction)).rounded_full().bg(bar)),
                        )
                        .child(div().text_size(px(12.)).text_color(theme.muted).child(usage)),
                )
        });
        div()
            .id("drives")
            .flex_1()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_size(px(12.)).text_color(theme.muted).child("Drives"))
            .child(div().flex().flex_wrap().gap_3().children(tiles))
            .on_click(cx.listener(|this, _, _, cx| this.deselect(cx)))
            .into_any_element()
    }
}
