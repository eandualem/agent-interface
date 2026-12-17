//! Copyable sandbox repair guidance on the Orchestrator form.

use super::*;

/// Fixed check command shown in the sandbox warning's inline help on Linux.
/// It works from any folder and copies exactly as written.
const SANDBOX_CHECK: &str = "sysctl kernel.apparmor_restrict_unprivileged_userns";

/// One command block shown in the sandbox warning's inline help.
pub(super) struct CommandRow<'a> {
    pub id: &'static str,
    pub label: &'static str,
    pub command: &'a str,
}

impl Form {
    /// Copy one inline sandbox command and remember it for Copy/Copied feedback.
    pub(super) fn copy_sandbox_command(
        &mut self,
        id: &'static str,
        command: &str,
        cx: &mut Context<Self>,
    ) {
        if self.finished {
            return;
        }
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.to_owned()));
        self.copied_sandbox = Some(id);
        cx.notify();
    }
    /// The copyable command that runs Core's sandbox doctor from this app's Core executable.
    pub(super) fn sandbox_doctor(&self) -> Option<String> {
        self.core_command
            .as_ref()
            .map(|core| format!("{core} doctor"))
    }
    /// The copyable command that restarts Core from this app's Core executable.
    pub(super) fn sandbox_restart(&self) -> Option<String> {
        self.core_command
            .as_ref()
            .map(|core| format!("{core} service restart"))
    }
    /// One copyable command block inside the sandbox warning's inline help.
    pub(super) fn sandbox_command_row(
        &self,
        row: CommandRow<'_>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let CommandRow { id, label, command } = row;
        let (t, c) = (tokens(), colors());
        let copied = self.copied_sandbox == Some(id);
        let command = SharedString::from(command.to_owned());
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .child(ui::text(div().text_color(c.muted), &t.text.meta).child(label))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .p(px(t.space.s8))
                    .rounded(px(t.radius.row))
                    .bg(c.field)
                    .border(px(t.size.hairline))
                    .border_color(c.line_strong)
                    .child(
                        ui::text(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .font_family(t.font.mono.clone())
                                .text_color(c.text),
                            &t.text.row,
                        )
                        .child(command.clone()),
                    )
                    .child(
                        ui::button(
                            id,
                            if copied { "Copied" } else { "Copy" },
                            ui::Button::Secondary,
                        )
                        .flex_shrink_0()
                        .on_click(cx.listener(move |form, _, _, cx| {
                            form.copy_sandbox_command(id, command.as_ref(), cx);
                        })),
                    ),
            )
    }

    /// Inline, OS-specific sandbox repair guidance and copyable commands.
    pub(super) fn sandbox_help_details(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let guidance = if cfg!(target_os = "linux") {
            if linux_userns_restricted() {
                let mut text = String::from(
                    "This Linux machine restricts unprivileged user namespaces with AppArmor, which Core's sandbox needs. An administrator must allow them for the system, then restart Core and choose Try the sandbox again.",
                );
                if wsl_environment() {
                    text.push_str(" Inside WSL, apply these Linux steps inside your distribution.");
                }
                text
            } else {
                "Linux needs unprivileged user namespaces, kernel 6.12 or newer, and pasta for Core's sandbox. Run the doctor command to see what is missing.".to_owned()
            }
        } else if cfg!(target_os = "macos") {
            "macOS uses Seatbelt for Core's sandbox, which needs no setup. If it still refuses, run the doctor command to see what Core reports.".to_owned()
        } else {
            "Run the doctor command to see what Core's sandbox needs on this system.".to_owned()
        };
        let mut help = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .child(ui::text(div().text_color(c.muted), &t.text.body).child(guidance));
        if cfg!(target_os = "linux") {
            help = help.child(self.sandbox_command_row(
                CommandRow {
                    id: "sandbox-copy-check",
                    label: "Check AppArmor restriction",
                    command: SANDBOX_CHECK,
                },
                cx,
            ));
        }
        match (self.sandbox_doctor(), self.sandbox_restart()) {
            (Some(doctor), Some(restart)) => {
                help = help
                    .child(self.sandbox_command_row(
                        CommandRow {
                            id: "sandbox-copy-doctor",
                            label: "Check what Core needs",
                            command: &doctor,
                        },
                        cx,
                    ))
                    .child(self.sandbox_command_row(
                        CommandRow {
                            id: "sandbox-copy-restart",
                            label: "Restart Core after the change",
                            command: &restart,
                        },
                        cx,
                    ))
                    .child(
                        ui::text(div().text_color(c.muted), &t.text.body).child(
                            "Commands work from any folder; no cd is needed. The app never changes these settings.",
                        ),
                    );
            }
            _ => {
                help = help.child(
                    ui::text(div().text_color(c.muted), &t.text.body).child(
                        "This Core executable's path cannot be copied into a shell command on this system. Run Core's doctor and service restart commands manually.",
                    ),
                );
            }
        }
        help
    }
}
