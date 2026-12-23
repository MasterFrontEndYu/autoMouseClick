use cpui::{IconName, Style, Theme, Ui};

use crate::theme;

/// A compact, app-drawn title bar with minimize and close only.
///
/// Dragging is implemented on the title area itself instead of `Container::drag_window`, so a
/// double click does not maximize the window.
pub fn show(ui: &mut Ui<'_>, theme: &Theme) {
    ui.container(
        Style::row()
            .w_fill()
            .h(36)
            .px(12)
            .gap(8)
            .items_center()
            .bg(theme.background),
    )
    .children(|ui| {
        let (_, drag_area) = ui
            .row()
            .w_fill()
            .h_fill()
            .gap(8)
            .items_center()
            .children_with_response(|ui| {
                ui.container(
                    Style::row()
                        .w(22)
                        .h(22)
                        .bg(theme::ACCENT)
                        .rounded(7)
                        .items_center()
                        .justify_center(),
                )
                .children(|ui| {
                    ui.icon(IconName::Mouse)
                        .size(13)
                        .text_color(theme::ACCENT_FOREGROUND);
                });

                ui.text("MouseClickTool")
                    .text_size(13)
                    .font_semibold()
                    .text_color(theme.foreground);
            });
        if drag_area.pressed() {
            ui.drag_window();
        }

        ui.row().gap(2).items_center().children(|ui| {
            if ui
                .button("最小化")
                .icon(IconName::Minus)
                .ghost()
                .small()
                .icon_only()
                .tooltip("最小化")
                .clicked()
            {
                ui.minimize_window();
            }

            if ui
                .button("关闭")
                .icon(IconName::Close)
                .ghost()
                .small()
                .icon_only()
                .tooltip("关闭")
                .clicked()
            {
                ui.request_close();
            }
        });
    });
}
