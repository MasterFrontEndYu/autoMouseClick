use cpui::{FileDialog, IconName, Response, Style, Ui};

use crate::calendar_popup;
use crate::config::{ClickConfig, HOTKEYS, SCRIPT_MODES, TargetField};

/// The click-task configuration form. It has no card background of its own; only the title bar
/// divider in `main` separates the form from the window header.
pub struct ConfigPanel;

impl ConfigPanel {
    pub fn show(ui: &mut Ui<'_>, config: &mut ClickConfig) {
        let theme = ui.theme();

        // Consume file-dialog results on the frame the system dialog closes.
        if let Some(path) = ui
            .file_dialog_result("program-path-dialog")
            .and_then(|paths| paths.first())
        {
            config.program_path = path.display().to_string();
        }
        if let Some(path) = ui
            .file_dialog_result("script-file-dialog")
            .and_then(|paths| paths.first())
        {
            config.script_file = path.display().to_string();
        }

        ui.container(
            Style::column()
                .w_fill()
                .gap(10)
                .px(22)
                .pt(10)
                .pb(12)
                .bg(theme.background),
        )
        .children(|ui| {
            let target_field = config.target_field();
            let target_label = config.target_label();

            ui.form().children(|ui| {
                // 1. Interval + script mode (the select has no separate label).
                ui.field("间隔 (毫秒/ms)").children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text_input(&mut config.interval)
                            .small()
                            .w(146)
                            .icon(IconName::Timer);
                        ui.select(&mut config.script_mode, SCRIPT_MODES)
                            .small()
                            .w_fill();
                    });
                });

                // 2. Trigger date and time. The date opens CPUI's calendar in its own popup
                // window so it can extend below the compact main window; time stays CPUI's
                // 12-hour time_input.
                ui.field("定时触发 (Trigger)").children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        let date_label = config
                            .trigger_date
                            .map_or_else(|| "选择日期…".to_owned(), |date| date.to_string());
                        let date_button = field_button(ui, &date_label, IconName::Calendar, None);
                        if date_button.clicked() {
                            calendar_popup::open(ui, date_button.rect());
                        }
                        ui.time_input(&mut config.trigger_time).small().w(120);
                        ui.text("UTC")
                            .text_size(12)
                            .font_medium()
                            .text_color(theme.muted_foreground);
                    });
                });

                // 3. Count, or a path picker for the modes that need a file.
                ui.field(target_label).children(|ui| match target_field {
                    TargetField::Count => {
                        ui.number_input(&mut config.click_count, 1..=1_000_000)
                            .small()
                            .no_steppers()
                            .w_fill();
                    }
                    TargetField::ProgramPath => {
                        file_picker(ui, &config.program_path, &PROGRAM_FILE)
                    }
                    TargetField::ScriptFile => file_picker(ui, &config.script_file, &SCRIPT_FILE),
                });

                // 4. Hotkey + start button. The label follows the select immediately.
                ui.field("快捷键 (Hotkey)").children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.select(&mut config.hotkey, HOTKEYS).small().w(154);
                        ui.button(config.start_button_label())
                            .primary()
                            .small()
                            .icon(IconName::Play)
                            .w_fill();
                    });
                });
            });

            ui.row().gap(18).items_center().children(|ui| {
                ui.checkbox(&mut config.random_jitter, "随机扰动");
                ui.checkbox(&mut config.log, "记录日志");
            });
        });
    }
}

struct FilePickerSpec {
    dialog_key: &'static str,
    dialog_title: &'static str,
    empty_label: &'static str,
    filter_name: &'static str,
    extensions: &'static [&'static str],
}

const PROGRAM_FILE: FilePickerSpec = FilePickerSpec {
    dialog_key: "program-path-dialog",
    dialog_title: "选择要启动的程序",
    empty_label: "选择程序…",
    filter_name: "可执行文件",
    extensions: &["exe", "bat", "cmd", "com", "lnk"],
};

const SCRIPT_FILE: FilePickerSpec = FilePickerSpec {
    dialog_key: "script-file-dialog",
    dialog_title: "选择脚本文件",
    empty_label: "选择脚本文件…",
    filter_name: "MouseClickTool 脚本",
    extensions: &["msck"],
};

/// A full-width browse button. It shows the current selection and opens CPUI's file dialog when
/// clicked; there is no separate path text box in the row.
fn file_picker(ui: &mut Ui<'_>, value: &str, spec: &FilePickerSpec) {
    let label = if value.is_empty() {
        spec.empty_label.to_owned()
    } else {
        short_path(value)
    };
    let tooltip = (!value.is_empty()).then_some(value);
    let response = field_button(ui, &label, IconName::FolderOpen, tooltip);
    if response.clicked() {
        let dialog = FileDialog::open_file()
            .title(spec.dialog_title)
            .filter(spec.filter_name, spec.extensions)
            .filter("所有文件", &["*"]);
        ui.show_file_dialog(spec.dialog_key, dialog);
    }
}

/// An outlined, full-width field button whose content is aligned to the start. A transparent
/// foreground layer provides the left-aligned icon and label; the real CPUI button underneath
/// owns hover, focus, keyboard activation and the click.
fn field_button(ui: &mut Ui<'_>, label: &str, icon: IconName, tooltip: Option<&str>) -> Response {
    let theme = ui.theme();
    let horizontal_padding = theme.spacing * 1.25;
    let icon_gap = theme.spacing * 0.75;
    let icon_size = theme.font_size_sm + 2.0;

    ui.stack()
        .w_fill()
        .h(theme.control_height_sm)
        .children(|ui| {
            let button = ui.button("").small().outline().w_fill().aria_label(label);
            let button = match tooltip {
                Some(value) => button.tooltip(value),
                None => button,
            };
            let response = button.response();

            ui.container(
                Style::row()
                    .w_fill()
                    .h_fill()
                    .px(horizontal_padding)
                    .gap(icon_gap)
                    .items_center(),
            )
            .children(|ui| {
                ui.icon(icon)
                    .size(icon_size)
                    .text_color(theme.muted_foreground);
                ui.text(label)
                    .text_size(theme.font_size_sm)
                    .text_color(theme.foreground)
                    .truncate();
            });

            response
        })
}

/// Keeps a selected path readable inside the full-width browse button.
fn short_path(path: &str) -> String {
    const MAX_CHARS: usize = 46;
    let count = path.chars().count();
    if count <= MAX_CHARS {
        return path.to_owned();
    }

    let keep = MAX_CHARS - 1;
    let head = keep / 2;
    let tail = keep - head;
    let prefix: String = path.chars().take(head).collect();
    let suffix: String = path.chars().skip(count - tail).collect();
    format!("{prefix}…{suffix}")
}
