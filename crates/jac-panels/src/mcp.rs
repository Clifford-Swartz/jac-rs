use crate::context::PanelContext;
use egui::{Color32, CornerRadius, Margin, RichText, Stroke, Ui};
use jac_core::config::McpServerConfig;
use jac_core::types::{McpServerStatus, UiCommand};
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct McpPanel {
    show_add_form: bool,
    new_name: String,
    new_command: String,
    new_args: String,
    form_error: Option<String>,
    expanded_tools: HashSet<String>,
    confirm_remove: Option<(String, Instant)>,
}

fn quote_arg(s: &str) -> String {
    if s.contains(char::is_whitespace) && !(s.starts_with('"') && s.ends_with('"')) {
        format!("\"{s}\"")
    } else {
        s.to_string()
    }
}

fn format_full_cmd(command: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(quote_arg(command));
    for a in args {
        parts.push(quote_arg(a));
    }
    parts.join(" ")
}

impl McpPanel {
    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut PanelContext<'_>) {
        if let Some((_, armed_at)) = &self.confirm_remove {
            if armed_at.elapsed() > Duration::from_secs(4) {
                self.confirm_remove = None;
            }
        }
        let pal = ctx.pal;

        // Build effective list: prefer live statuses, fall back to config entries if statuses empty
        let fallback_statuses: Vec<McpServerStatus> = if ctx.mcp_statuses.is_empty() {
            let cfg = ctx.cfg.read();
            let mut rows: Vec<McpServerStatus> = cfg
                .mcp_servers
                .iter()
                .map(|(name, sc)| McpServerStatus {
                    name: name.clone(),
                    command: sc.command.clone(),
                    status: if sc.disabled {
                        "disabled".into()
                    } else {
                        "connecting".into()
                    },
                    error: None,
                    tools: Vec::new(),
                    disabled: sc.disabled,
                })
                .collect();
            rows.sort_by(|a, b| a.name.cmp(&b.name));
            rows
        } else {
            Vec::new()
        };

        let servers: &[McpServerStatus] = if !ctx.mcp_statuses.is_empty() {
            ctx.mcp_statuses
        } else {
            &fallback_statuses
        };

        let ready_n = servers
            .iter()
            .filter(|s| !s.disabled && s.status.eq_ignore_ascii_case("ready"))
            .count();
        let err_n = servers
            .iter()
            .filter(|s| !s.disabled && s.status.eq_ignore_ascii_case("error"))
            .count();
        let disabled_n = servers
            .iter()
            .filter(|s| s.disabled || s.status.eq_ignore_ascii_case("disabled"))
            .count();

        let mut toggle_server: Option<(String, bool)> = None;
        let mut arm_remove_server: Option<String> = None;
        let mut cancel_remove = false;
        let mut remove_server: Option<String> = None;
        let mut edit_server: Option<(String, String, Vec<String>)> = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .inner_margin(Margin::symmetric(24, 22))
                    .show(ui, |ui| {
                        ui.set_max_width(1020.0);

                        // ── Header ──────────────────────────────────────────────────
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("MODEL CONTEXT PROTOCOL")
                                        .monospace()
                                        .size(10.5)
                                        .color(pal.accent),
                                );
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("MCP Servers")
                                            .size(23.0)
                                            .strong()
                                            .color(pal.fg),
                                    );
                                    ui.add_space(8.0);
                                    status_chip(
                                        ui,
                                        &format!("{ready_n} ready"),
                                        pal.success,
                                        pal.surface,
                                    );
                                    if err_n > 0 {
                                        status_chip(
                                            ui,
                                            &format!("{err_n} error"),
                                            pal.error,
                                            pal.surface,
                                        );
                                    }
                                    if disabled_n > 0 {
                                        status_chip(
                                            ui,
                                            &format!("{disabled_n} disabled"),
                                            pal.dim,
                                            pal.surface,
                                        );
                                    }
                                });
                            });

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("↻ Reconnect All")
                                                    .size(12.0)
                                                    .color(pal.fg),
                                            )
                                            .fill(pal.surface)
                                            .stroke(Stroke::new(1.0, pal.border))
                                            .corner_radius(CornerRadius::same(7)),
                                        )
                                        .clicked()
                                    {
                                        let _ = ctx.cmd_tx.send(UiCommand::ReloadMcp);
                                    }

                                    let add_btn = egui::Button::new(
                                        RichText::new(if self.show_add_form {
                                            "× Close"
                                        } else {
                                            "+ Add server"
                                        })
                                        .size(12.0)
                                        .strong()
                                        .color(if self.show_add_form {
                                            pal.fg
                                        } else {
                                            Color32::WHITE
                                        }),
                                    )
                                    .fill(if self.show_add_form {
                                        pal.surface
                                    } else {
                                        pal.accent
                                    })
                                    .stroke(if self.show_add_form {
                                        Stroke::new(1.0, pal.border)
                                    } else {
                                        Stroke::NONE
                                    })
                                    .corner_radius(CornerRadius::same(7));

                                    if ui.add(add_btn).clicked() {
                                        self.show_add_form = !self.show_add_form;
                                        self.form_error = None;
                                    }
                                },
                            );
                        });

                        ui.add_space(16.0);

                        // ── Collapsible "+ Add server" Form ─────────────────────────
                        if self.show_add_form {
                            egui::Frame::NONE
                                .fill(pal.surface)
                                .stroke(Stroke::new(1.0, pal.accent.gamma_multiply(0.55)))
                                .corner_radius(CornerRadius::same(11))
                                .inner_margin(Margin::symmetric(16, 14))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("Add MCP Server")
                                            .size(14.5)
                                            .strong()
                                            .color(pal.fg),
                                    );
                                    ui.add_space(8.0);

                                    egui::Grid::new("mcp_add_server_grid")
                                        .num_columns(2)
                                        .spacing([12.0, 8.0])
                                        .show(ui, |ui| {
                                            ui.label(RichText::new("Name").size(12.0).color(pal.dim));
                                            ui.add(
                                                egui::TextEdit::singleline(&mut self.new_name)
                                                    .desired_width(340.0)
                                                    .hint_text("e.g. filesystem, github, kicad"),
                                            );
                                            ui.end_row();

                                            ui.label(
                                                RichText::new("Command").size(12.0).color(pal.dim),
                                            );
                                            ui.add(
                                                egui::TextEdit::singleline(&mut self.new_command)
                                                    .desired_width(340.0)
                                                    .hint_text("e.g. npx, python, uvx, node"),
                                            );
                                            ui.end_row();

                                            ui.label(
                                                RichText::new("Args\n(1 per line)")
                                                    .size(12.0)
                                                    .color(pal.dim),
                                            );
                                            ui.add(
                                                egui::TextEdit::multiline(&mut self.new_args)
                                                    .desired_rows(3)
                                                    .desired_width(420.0)
                                                    .code_editor()
                                                    .hint_text(
                                                        "-y\n@modelcontextprotocol/server-filesystem\nC:/Projects",
                                                    ),
                                            );
                                            ui.end_row();
                                        });

                                    if let Some(err) = &self.form_error {
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new(err).size(11.5).color(pal.error),
                                        );
                                    }

                                    ui.add_space(10.0);
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Save & Connect")
                                                        .size(12.0)
                                                        .strong()
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(pal.accent)
                                                .stroke(Stroke::NONE)
                                                .corner_radius(CornerRadius::same(7)),
                                            )
                                            .clicked()
                                        {
                                            let name = self.new_name.trim().to_string();
                                            let command = self.new_command.trim().to_string();
                                            if name.is_empty() {
                                                self.form_error =
                                                    Some("Server name is required.".into());
                                            } else if command.is_empty() {
                                                self.form_error =
                                                    Some("Command executable is required.".into());
                                            } else {
                                                let args: Vec<String> = self
                                                    .new_args
                                                    .lines()
                                                    .map(str::trim)
                                                    .filter(|l| !l.is_empty())
                                                    .map(String::from)
                                                    .collect();
                                                let updated_cfg = {
                                                    let mut cfg = ctx.cfg.write();
                                                    let existing_env = cfg
                                                        .mcp_servers
                                                        .get(&name)
                                                        .and_then(|s| s.env.clone());
                                                    cfg.mcp_servers.insert(
                                                        name,
                                                        McpServerConfig {
                                                            command,
                                                            args,
                                                            env: existing_env,
                                                            disabled: false,
                                                        },
                                                    );
                                                    cfg.clone()
                                                };
                                                let _ = ctx.cmd_tx.send(UiCommand::SaveConfig(
                                                    Box::new(updated_cfg),
                                                ));
                                                let _ = ctx.cmd_tx.send(UiCommand::ReloadMcp);

                                                self.new_name.clear();
                                                self.new_command.clear();
                                                self.new_args.clear();
                                                self.form_error = None;
                                                self.show_add_form = false;
                                            }
                                        }

                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("Cancel")
                                                        .size(12.0)
                                                        .color(pal.dim),
                                                )
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::new(1.0, pal.border))
                                                .corner_radius(CornerRadius::same(7)),
                                            )
                                            .clicked()
                                        {
                                            self.show_add_form = false;
                                            self.form_error = None;
                                        }
                                    });
                                });
                            ui.add_space(14.0);
                        }

                        // ── Server List ─────────────────────────────────────────────
                        if servers.is_empty() {
                            egui::Frame::NONE
                                .fill(pal.tool_bg)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(CornerRadius::same(11))
                                .inner_margin(Margin::symmetric(18, 24))
                                .show(ui, |ui| {
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("No MCP servers configured.")
                                                .size(14.0)
                                                .color(pal.dim),
                                        );
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new(
                                                "Click \"+ Add server\" above to register a stdio MCP server in ~/.jac/config.json.",
                                            )
                                            .size(12.0)
                                            .color(pal.dim),
                                        );
                                    });
                                });
                        } else {
                            let cfg_cmd_map: std::collections::HashMap<String, (String, Vec<String>)> = {
                                let cfg = ctx.cfg.read();
                                cfg.mcp_servers
                                    .iter()
                                    .map(|(k, v)| (k.clone(), (v.command.clone(), v.args.clone())))
                                    .collect()
                            };

                            for srv in servers {
                                let is_disabled = srv.disabled
                                    || srv.status.eq_ignore_ascii_case("disabled");
                                let (pill_label, pill_col) = if is_disabled {
                                    ("disabled", pal.dim)
                                } else if srv.status.eq_ignore_ascii_case("ready") {
                                    ("ready", pal.success)
                                } else if srv.status.eq_ignore_ascii_case("error") {
                                    ("error", pal.error)
                                } else {
                                    (srv.status.as_str(), pal.amber)
                                };

                                egui::Frame::NONE
                                    .fill(pal.surface)
                                    .stroke(Stroke::new(1.0, pal.border))
                                    .corner_radius(CornerRadius::same(11))
                                    .inner_margin(Margin::symmetric(15, 13))
                                    .show(ui, |ui| {
                                        // Top row: name + status pill + actions
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&srv.name)
                                                    .size(14.5)
                                                    .strong()
                                                    .color(if is_disabled { pal.dim } else { pal.fg }),
                                            );
                                            ui.add_space(6.0);
                                            status_chip(ui, pill_label, pill_col, pal.surface);

                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let is_confirming = self
                                                        .confirm_remove
                                                        .as_ref()
                                                        .is_some_and(|(n, _)| n == &srv.name);
                                                    if is_confirming {
                                                        if ui
                                                            .add(
                                                                egui::Button::new(
                                                                    RichText::new("×")
                                                                        .size(11.5)
                                                                        .color(pal.dim),
                                                                )
                                                                .fill(pal.tool_bg)
                                                                .stroke(Stroke::new(1.0, pal.border))
                                                                .corner_radius(CornerRadius::same(6)),
                                                            )
                                                            .on_hover_text("Cancel remove")
                                                            .clicked()
                                                        {
                                                            cancel_remove = true;
                                                        }
                                                        if ui
                                                            .add(
                                                                egui::Button::new(
                                                                    RichText::new("Confirm?")
                                                                        .size(11.5)
                                                                        .strong()
                                                                        .color(Color32::WHITE),
                                                                )
                                                                .fill(pal.error)
                                                                .stroke(Stroke::NONE)
                                                                .corner_radius(CornerRadius::same(6)),
                                                            )
                                                            .clicked()
                                                        {
                                                            remove_server = Some(srv.name.clone());
                                                        }
                                                    } else if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new("Remove")
                                                                    .size(11.5)
                                                                    .color(pal.error),
                                                            )
                                                            .fill(Color32::TRANSPARENT)
                                                            .stroke(Stroke::new(
                                                                1.0,
                                                                pal.error.gamma_multiply(0.38),
                                                            ))
                                                            .corner_radius(CornerRadius::same(6)),
                                                        )
                                                        .clicked()
                                                    {
                                                        arm_remove_server = Some(srv.name.clone());
                                                    }

                                                    let toggle_lbl = if is_disabled {
                                                        "Enable"
                                                    } else {
                                                        "Disable"
                                                    };
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new(toggle_lbl)
                                                                    .size(11.5)
                                                                    .color(if is_disabled {
                                                                        pal.success
                                                                    } else {
                                                                        pal.dim
                                                                    }),
                                                            )
                                                            .fill(pal.tool_bg)
                                                            .stroke(Stroke::new(1.0, pal.border))
                                                            .corner_radius(CornerRadius::same(6)),
                                                        )
                                                        .clicked()
                                                    {
                                                        toggle_server =
                                                            Some((srv.name.clone(), !is_disabled));
                                                    }

                                                    if let Some((cmd, args)) = cfg_cmd_map.get(&srv.name) {
                                                        if ui
                                                            .add(
                                                                egui::Button::new(
                                                                    RichText::new("Edit")
                                                                        .size(11.5)
                                                                        .color(pal.dim),
                                                                )
                                                                .fill(Color32::TRANSPARENT)
                                                                .stroke(Stroke::new(1.0, pal.border))
                                                                .corner_radius(CornerRadius::same(6)),
                                                            )
                                                            .clicked()
                                                        {
                                                            edit_server = Some((
                                                                srv.name.clone(),
                                                                cmd.clone(),
                                                                args.clone(),
                                                            ));
                                                        }
                                                    }
                                                },
                                            );
                                        });

                                        // Command line
                                        ui.add_space(5.0);
                                        let full_cmd = match cfg_cmd_map.get(&srv.name) {
                                            Some((cmd, args)) => format_full_cmd(cmd, args),
                                            None => srv.command.clone(),
                                        };
                                        ui.label(
                                            RichText::new(full_cmd)
                                                .monospace()
                                                .size(11.0)
                                                .color(pal.dim),
                                        );

                                        // Error text
                                        if let Some(err) = &srv.error {
                                            if !err.trim().is_empty() {
                                                ui.add_space(7.0);
                                                egui::Frame::NONE
                                                    .fill(
                                                        pal.error
                                                            .gamma_multiply(0.10)
                                                            .lerp_to_gamma(pal.tool_bg, 0.55),
                                                    )
                                                    .stroke(Stroke::new(
                                                        1.0,
                                                        pal.error.gamma_multiply(0.45),
                                                    ))
                                                    .corner_radius(CornerRadius::same(7))
                                                    .inner_margin(Margin::symmetric(10, 7))
                                                    .show(ui, |ui| {
                                                        ui.set_min_width(ui.available_width());
                                                        ui.label(
                                                            RichText::new(err)
                                                                .monospace()
                                                                .size(11.0)
                                                                .color(pal.error),
                                                        );
                                                    });
                                            }
                                        }

                                        // Collapsible tool list
                                        ui.add_space(8.0);
                                        let expanded = self.expanded_tools.contains(&srv.name);
                                        let arrow = if expanded { "▾" } else { "▸" };
                                        let tool_hdr = format!(
                                            "{arrow} {} tool{}",
                                            srv.tools.len(),
                                            if srv.tools.len() == 1 { "" } else { "s" }
                                        );
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(tool_hdr)
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(if srv.tools.is_empty() {
                                                            pal.dim
                                                        } else {
                                                            pal.accent
                                                        }),
                                                )
                                                .fill(Color32::TRANSPARENT)
                                                .stroke(Stroke::NONE),
                                            )
                                            .clicked()
                                        {
                                            if expanded {
                                                self.expanded_tools.remove(&srv.name);
                                            } else {
                                                self.expanded_tools.insert(srv.name.clone());
                                            }
                                        }

                                        if expanded {
                                            ui.add_space(4.0);
                                            egui::Frame::NONE
                                                .fill(pal.tool_bg)
                                                .stroke(Stroke::new(1.0, pal.border))
                                                .corner_radius(CornerRadius::same(8))
                                                .inner_margin(Margin::symmetric(10, 8))
                                                .show(ui, |ui| {
                                                    ui.set_min_width(ui.available_width());
                                                    if srv.tools.is_empty() {
                                                        ui.label(
                                                            RichText::new("No tools exposed.")
                                                                .monospace()
                                                                .size(11.0)
                                                                .color(pal.dim),
                                                        );
                                                    } else {
                                                        ui.horizontal_wrapped(|ui| {
                                                            for tool in &srv.tools {
                                                                egui::Frame::NONE
                                                                    .fill(pal.surface)
                                                                    .stroke(Stroke::new(
                                                                        1.0, pal.border,
                                                                    ))
                                                                    .corner_radius(
                                                                        CornerRadius::same(5),
                                                                    )
                                                                    .inner_margin(
                                                                        Margin::symmetric(7, 3),
                                                                    )
                                                                    .show(ui, |ui| {
                                                                        ui.label(
                                                                            RichText::new(tool)
                                                                                .monospace()
                                                                                .size(10.5)
                                                                                .color(pal.fg),
                                                                        );
                                                                    });
                                                            }
                                                        });
                                                    }
                                                });
                                        }
                                    });

                                ui.add_space(10.0);
                            }
                        }
                    });
            });

        // Apply deferred mutations cleanly outside borrows
        if let Some((name, new_disabled)) = toggle_server {
            let updated_cfg = {
                let mut cfg = ctx.cfg.write();
                if let Some(sc) = cfg.mcp_servers.get_mut(&name) {
                    sc.disabled = new_disabled;
                }
                cfg.clone()
            };
            let _ = ctx
                .cmd_tx
                .send(UiCommand::SaveConfig(Box::new(updated_cfg)));
            let _ = ctx.cmd_tx.send(UiCommand::ReloadMcp);
        }

        if let Some((name, cmd, args)) = edit_server {
            self.new_name = name;
            self.new_command = cmd;
            self.new_args = args.join("\n");
            self.form_error = None;
            self.show_add_form = true;
        }

        if cancel_remove {
            self.confirm_remove = None;
        }
        if let Some(name) = arm_remove_server {
            self.confirm_remove = Some((name, Instant::now()));
        }

        if let Some(name) = remove_server {
            self.confirm_remove = None;
            let updated_cfg = {
                let mut cfg = ctx.cfg.write();
                cfg.mcp_servers.remove(&name);
                cfg.clone()
            };
            self.expanded_tools.remove(&name);
            let _ = ctx
                .cmd_tx
                .send(UiCommand::SaveConfig(Box::new(updated_cfg)));
            let _ = ctx.cmd_tx.send(UiCommand::ReloadMcp);
        }
    }
}

fn status_chip(ui: &mut Ui, label: &str, color: Color32, surface: Color32) {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.13).lerp_to_gamma(surface, 0.45))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.45)))
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new(format!("● {}", label.to_uppercase()))
                    .monospace()
                    .size(9.5)
                    .color(color),
            );
        });
}
