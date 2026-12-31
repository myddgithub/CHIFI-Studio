//! The settings panel: output, DSP, online switches, network, folders, cache.

use eframe::egui;

use super::*;
use crate::typography::{LineSpacing, TextArea, UiFontSize, DEFAULT_FONT};

impl HiFiApp {
    pub(super) fn draw_settings_panel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        snap_device: &str,
        snap_rate: u32,
    ) {
        let tr = self.tr();
        let bright = |s: &str| egui::RichText::new(s).color(theme::TEXT_BRIGHT());
        compact_panel_style(ui);
        egui::ScrollArea::vertical().show(ui, |ui| {
            compact_panel_style(ui);

            // DSP / EQ first (merged from former DSP tab).
            fold_section(ui, "settings_dsp", bright(&tr.t("dsp")), false, |ui| {
                self.draw_dsp_panel(ui);
            });

            fold_section(ui, "settings_theme", bright(&tr.t("theme")), false, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for id in ThemeId::all() {
                        let selected = self.theme_id == id;
                        if ui
                            .selectable_label(selected, bright(&tr.t(id.key())))
                            .clicked()
                        {
                            self.theme_id = id;
                            theme::apply(ctx, id);
                            self.mark_settings();
                        }
                    }
                });
            });

            fold_section(
                ui,
                "settings_page_fonts",
                bright(&tr.t("page_fonts")),
                false,
                |ui| {
                    self.draw_page_fonts_section(ui, ctx);
                },
            );

            fold_section(ui, "settings_output", bright(&tr.t("output")), true, |ui| {
            ui.label(
                bright(&tr.t(if cfg!(target_os = "macos") {
                    "mac_output_hint"
                } else {
                    "output_hint"
                }))
                .small(),
            );
            if self.output_dev_names.is_none() && self.output_dev_rx.is_none() {
                self.refresh_output_devices();
            }
            let using_default = self.output_device.trim().is_empty();
            if ui
                .selectable_label(using_default, bright(&tr.t("output_default")))
                .clicked()
                && !using_default
            {
                self.set_output_device(String::new());
            }
            if self.output_dev_rx.is_some() && self.output_dev_names.is_none() {
                ui.label(bright(&tr.t("output_listing")).small());
            }
            let names = self.output_dev_names.clone().unwrap_or_default();
            if self.output_dev_names.as_ref().is_some_and(|n| n.is_empty())
                && self.output_dev_rx.is_none()
            {
                ui.label(bright(&tr.t("output_none")).small());
            }
            for name in &names {
                let selected = self.output_device.eq_ignore_ascii_case(name);
                if ui.selectable_label(selected, bright(name)).clicked() && !selected {
                    self.set_output_device(name.clone());
                }
            }
            if !self.output_device.is_empty()
                && !names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(&self.output_device))
                && self.output_dev_names.is_some()
            {
                ui.label(
                    egui::RichText::new(tr.tf("output_saved_missing", &self.output_device))
                        .color(theme::TEXT_DIM())
                        .small(),
                );
            }
            if self.dsd_mode == crate::engine::dsd_out::DsdOutputMode::AsioNative {
                ui.label(
                    egui::RichText::new(tr.t("output_asio_busy"))
                        .color(theme::TEXT_DIM())
                        .small(),
                );
            }
            if ui.button(bright(&tr.t("output_refresh"))).clicked() {
                self.refresh_output_devices();
            }
            ui.label(bright(&format!("{snap_device} · {snap_rate} Hz")).small());
            #[cfg(target_os = "macos")]
            {
                let mut follow = self.follow_source_rate;
                if ui
                    .checkbox(&mut follow, bright(&tr.t("mac_follow_rate")))
                    .on_hover_text(tr.t("mac_follow_rate_tip"))
                    .changed()
                {
                    self.active_profile.clear();
                    self.follow_source_rate = follow;
                    self.engine
                        .send(EngineCommand::SetFollowSourceRate(follow));
                    self.mark_settings();
                }
                ui.label(bright(&tr.t("mac_max_rate")).small())
                    .on_hover_text(tr.t("mac_max_rate_tip"));
                ui.horizontal_wrapped(|ui| {
                    for &hz in crate::engine::mac_rate::MAC_RATE_CHOICES {
                        let selected = self.max_output_rate == hz;
                        let label = if hz % 1000 == 0 {
                            format!("{} kHz", hz / 1000)
                        } else {
                            format!("{:.1} kHz", hz as f32 / 1000.0)
                        };
                        if ui.selectable_label(selected, bright(&label)).clicked() && !selected {
                            self.active_profile.clear();
                            self.max_output_rate = hz;
                            self.engine.send(EngineCommand::SetMaxOutputRate(hz));
                            self.mark_settings();
                        }
                    }
                });
                let mut hog = self.prefer_exclusive;
                if ui
                    .checkbox(&mut hog, bright(&tr.t("mac_hog")))
                    .on_hover_text(tr.t("mac_hog_tip"))
                    .changed()
                {
                    self.active_profile.clear();
                    self.prefer_exclusive = hog;
                    self.engine.send(EngineCommand::SetPreferExclusive(hog));
                    self.mark_settings();
                }
                let mut want_direct = self.direct;
                if ui
                    .checkbox(&mut want_direct, bright(&tr.t("direct_output")))
                    .on_hover_text(tr.t("direct_tip"))
                    .changed()
                {
                    self.active_profile.clear();
                    self.direct = want_direct;
                    self.engine.send(EngineCommand::SetDirect(want_direct));
                    self.mark_settings();
                }
            }
            #[cfg(windows)]
            {
                let note = self.exclusive_note();
                let exclusive_tip = if note.is_empty() {
                    tr.t("exclusive_pcm_tip")
                } else {
                    format!("{note}\n{}", tr.t("exclusive_pcm_tip"))
                };
                let mut want_exclusive = self.prefer_exclusive;
                let exclusive_resp = ui
                    .checkbox(&mut want_exclusive, bright(&tr.t("prefer_exclusive")))
                    .on_hover_text(exclusive_tip);
                if exclusive_resp.changed() {
                    self.active_profile.clear();
                    self.prefer_exclusive = want_exclusive;
                    self.engine
                        .send(EngineCommand::SetPreferExclusive(want_exclusive));
                    self.mark_settings();
                }
                let mut want_direct = self.direct;
                let direct_resp = ui
                    .checkbox(&mut want_direct, bright(&tr.t("direct_output")))
                    .on_hover_text(tr.t("direct_tip"));
                if direct_resp.changed() {
                    self.active_profile.clear();
                    self.direct = want_direct;
                    self.engine.send(EngineCommand::SetDirect(want_direct));
                    self.mark_settings();
                }
            }

            ui.add_space(4.0);
            ui.label(bright(&tr.t("dsd_output")));
            ui.horizontal(|ui| {
                use crate::engine::dsd_out::DsdOutputMode;
                #[cfg(windows)]
                let modes: &[(DsdOutputMode, &str)] = &[
                    (DsdOutputMode::Pcm, ""),
                    (DsdOutputMode::Dop, "dsd_dop_hint"),
                    (DsdOutputMode::AsioNative, "dsd_asio_hint"),
                ];
                #[cfg(not(windows))]
                let modes: &[(DsdOutputMode, &str)] = &[(DsdOutputMode::Pcm, "dsd_mac_pcm_only")];
                for &(m, tip_key) in modes {
                    let selected = self.dsd_mode == m;
                    let mut resp = ui.selectable_label(selected, bright(&tr.t(m.key())));
                    if !tip_key.is_empty() {
                        resp = resp.on_hover_text(tr.t(tip_key));
                    }
                    if resp.clicked() {
                        if !selected {
                            self.active_profile.clear();
                        }
                        self.dsd_mode = m;
                        self.engine.send(EngineCommand::SetDsdMode(m));
                        if m == DsdOutputMode::AsioNative
                            && !crate::engine::asio_dsd::native_dsd_available()
                        {
                            self.status_line = tr.t("dsd_asio_stub");
                        }
                        self.mark_settings();
                    }
                }
            });
            #[cfg(windows)]
            if !crate::engine::asio_dsd::native_dsd_available() {
                ui.label(bright(&tr.t("dsd_asio_stub")).small());
            }
            #[cfg(windows)]
            {
                egui::CollapsingHeader::new(bright(&tr.t("asio_drivers")))
                    .default_open(false)
                    .show(ui, |ui| {
                        self.ensure_asio_cache();
                        let (cpal_asio, asio) = self.asio_cache.clone().unwrap_or_default();
                        if crate::engine::output::asio_feature_enabled() {
                            ui.label(bright(&tr.t("asio_build_yes")).small());
                            if crate::engine::asio_dsd::native_dsd_available() {
                                ui.label(bright(&tr.t("dsd_asio_ready")).small());
                            } else {
                                ui.label(bright(&tr.t("dsd_asio_stub")).small());
                            }
                            if !cpal_asio.is_empty() {
                                for n in &cpal_asio {
                                    ui.label(bright(&format!("· {n}")).small());
                                }
                            }
                        } else {
                            ui.label(bright(&tr.t("asio_build_no")).small());
                        }
                        if asio.is_empty() {
                            ui.label(bright(&tr.t("asio_none")).small());
                        } else {
                            for d in &asio {
                                ui.label(bright(&format!("· {}", d.name)).small());
                            }
                        }
                    });
            }

            });

            fold_section(
                ui,
                "settings_profiles",
                bright(&tr.t("profiles")),
                false,
                |ui| {
                    self.paint_profiles(ui);
                },
            );

            fold_section(
                ui,
                "settings_online",
                bright(&tr.t("online_section")),
                false,
                |ui| {
                    if self.online_controls(ui) {
                        self.online_settings_changed();
                    }
                },
            );

            fold_section(ui, "settings_network", bright(&tr.t("network")), false, |ui| {
            ui.horizontal(|ui| {
                let label = if self.upnp_scanning {
                    tr.t("upnp_scanning")
                } else {
                    tr.t("upnp_scan")
                };
                if ui
                    .add_enabled(!self.upnp_scanning, egui::Button::new(bright(&label)))
                    .on_hover_text(tr.t("network_hint"))
                    .clicked()
                {
                    self.start_upnp_scan();
                }
            });
            if !self.upnp_status.is_empty() {
                ui.label(bright(&self.upnp_status).small());
            }
            {
                let local = self.cast_target.is_none();
                if ui
                    .selectable_label(local, bright(&tr.t("cast_local")))
                    .clicked()
                    && !local
                {
                    self.choose_cast(None);
                }
            }
            if !self.upnp_devices.is_empty() {
                let mut open_loc: Option<String> = None;
                let mut push: Option<crate::cast::CastTarget> = None;
                for d in &self.upnp_devices {
                    let line = format!("[{}] {}", d.kind, d.name);
                    let can_browse = d.kind == "MediaServer" || d.kind == "RootDevice";
                    let is_renderer = d.kind == "MediaRenderer";
                    if can_browse {
                        if ui
                            .add_enabled(
                                !self.upnp_browse_busy,
                                egui::Button::new(bright(&format!("· {line}"))),
                            )
                            .on_hover_text(format!("{}\n{}", tr.t("upnp_open_hint"), d.location))
                            .clicked()
                        {
                            open_loc = Some(d.location.clone());
                        }
                    } else if is_renderer {
                        let selected = matches!(
                            &self.cast_target,
                            Some(crate::cast::CastTarget::Upnp { location, .. }) if location == &d.location
                        );
                        let label = format!("{} {}", tr.t("cast_to"), d.name);
                        if ui.selectable_label(selected, bright(&label)).clicked() && !selected {
                            push = Some(crate::cast::CastTarget::Upnp {
                                name: d.name.clone(),
                                location: d.location.clone(),
                            });
                        }
                    } else {
                        ui.label(bright(&format!("· {line}")).small())
                            .on_hover_text(&d.location);
                    }
                }
                if let Some(loc) = open_loc {
                    self.open_upnp_server(loc);
                }
                if let Some(target) = push {
                    self.choose_cast(Some(target));
                }
            }
            if !self.chromecast_devices.is_empty() {
                let mut push: Option<crate::cast::CastTarget> = None;
                for d in &self.chromecast_devices {
                    let selected = matches!(
                        &self.cast_target,
                        Some(crate::cast::CastTarget::Chromecast { host, port, .. })
                            if host == &d.host && *port == d.port
                    );
                    let label = format!("{} {} ({})", tr.t("cast_to"), d.name, d.host);
                    if ui.selectable_label(selected, bright(&label)).clicked() && !selected {
                        push = Some(crate::cast::CastTarget::Chromecast {
                            name: d.name.clone(),
                            host: d.host.clone(),
                            port: d.port,
                        });
                    }
                }
                if let Some(target) = push {
                    self.choose_cast(Some(target));
                }
            }
            if self.upnp_cd.is_some() {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.upnp_browse_stack.is_empty() && !self.upnp_browse_busy,
                            egui::Button::new(bright(&tr.t("upnp_back"))),
                        )
                        .clicked()
                    {
                        if let Some(pid) = self.upnp_browse_stack.pop() {
                            self.browse_upnp(pid, false);
                        }
                    }
                    ui.label(
                        bright(&format!("{} / {}", tr.t("upnp_folder"), self.upnp_browse_id))
                            .small(),
                    );
                });
                let mut browse_id: Option<String> = None;
                let mut play: Option<(String, String)> = None;
                for e in &self.upnp_entries {
                    if e.is_container {
                        if ui
                            .add_enabled(
                                !self.upnp_browse_busy,
                                egui::Button::new(bright(&format!("[ ] {}", e.title))),
                            )
                            .clicked()
                        {
                            browse_id = Some(e.id.clone());
                        }
                    } else if let Some(url) = &e.res_url {
                        if ui
                            .add_enabled(
                                !self.upnp_browse_busy,
                                egui::Button::new(bright(&format!("> {}", e.title))),
                            )
                            .clicked()
                        {
                            play = Some((url.clone(), e.title.clone()));
                        }
                    } else {
                        ui.label(bright(&format!("· {}", e.title)).small());
                    }
                }
                if let Some(id) = browse_id {
                    self.browse_upnp(id, true);
                }
                if let Some((url, title)) = play {
                    self.play_upnp_item(url, title);
                }
            }

            });

            fold_section(ui, "settings_library", bright(&tr.t("folders")), false, |ui| {
            ui.label(bright(&tr.tf("library", self.library.tracks.len())).small());
            ui.horizontal(|ui| {
                if ui
                    .button(bright(&tr.t("import_library")))
                    .on_hover_text(tr.t("import_library_tip"))
                    .clicked()
                {
                    self.import_library_dialog();
                }
                let clear_label = if self.confirm_clear_library {
                    tr.t("clear_library_confirm")
                } else {
                    tr.t("clear_library")
                };
                if ui.button(bright(&clear_label)).clicked() {
                    if self.confirm_clear_library {
                        self.confirm_clear_library = false;
                        self.library = Library::default();
                        self.invalidate_list_view();
                        self.selected = None;
                        self.marked.clear();
                        self.mark_anchor = None;
                        self.clear_cue();
                        self.lib_filter = LibFilter::All;
                        self.play_queue.clear();
                        self.playlist_rows.clear();
                        self.prime_following_track();
                        self.cover_textures.clear();
                        self.cover_decoded.clear();
                        self.cover_miss.clear();
                        self.cover_decode_miss.clear();
                        self.cover_resolve_inflight.clear();
                        self.cover_decode_inflight.clear();
                        self.status_line = self.tr().t("ready");
                        self.mark_persist();
                        self.flush_persist_if_dirty();
                    } else {
                        self.confirm_clear_library = true;
                        self.status_line = self.tr().t("clear_library_confirm_hint");
                    }
                }
                if self.confirm_clear_library
                    && ui.button(bright(&tr.t("sep_cancel"))).clicked()
                {
                    self.confirm_clear_library = false;
                }
            });

            });

            fold_section(
                ui,
                "settings_cache",
                bright(&tr.t("cache_section")),
                false,
                |ui| {
                    self.cache_controls(ui);
                },
            );

            fold_section(ui, "settings_about", bright(&tr.t("about")), false, |ui| {
                    ui.label(
                        bright(&format!("{} v{}", crate::brand::APP_TITLE, env!("CARGO_PKG_VERSION"))).small(),
                    );
                    ui.label(
                        bright(&format!(
                            "{}: {}",
                            tr.t("data_dir"),
                            crate::persist::data_dir().display()
                        ))
                        .small(),
                    );
                    ui.label(bright(&tr.t("shortcuts")).small());
                    // Only surface font status when still loading or failed.
                    let font_ok = self.font_status.contains("已加载")
                        || self.font_status.contains("CJK font loaded");
                    if !font_ok {
                        ui.label(bright(&self.font_status).small());
                    }
                });
        });
    }

    /// "Page & fonts": one proportional interface size, then line spacing and
    /// typeface for each reading area.
    fn draw_page_fonts_section(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let tr = self.tr();
        let bright = |s: &str| egui::RichText::new(s).color(theme::TEXT_BRIGHT());
        ui.label(
            egui::RichText::new(tr.t("page_fonts_hint"))
                .color(theme::TEXT_DIM())
                .small(),
        );

        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(bright(&tr.t("ui_font_size")).small());
            let current = self.typography.ui_size;
            for size in UiFontSize::ALL {
                if ui
                    .selectable_label(current == size, bright(&tr.t(size.label_key())).small())
                    .clicked()
                    && current != size
                {
                    self.typography.ui_size = size;
                    self.apply_typography(ctx);
                    self.mark_settings();
                }
            }
        });

        ui.add_space(4.0);
        ui.label(bright(&tr.t("line_spacing_group")).small().strong());
        for area in TextArea::ALL {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [92.0, 18.0],
                    egui::Label::new(bright(&tr.t(area.label_key())).small()),
                );
                let current = self.typography.spacing(area);
                for level in LineSpacing::ALL {
                    if ui
                        .selectable_label(
                            current == level,
                            bright(&tr.t(level.label_key())).small(),
                        )
                        .clicked()
                        && current != level
                    {
                        *self.typography.spacing_mut(area) = level;
                        self.mark_settings();
                    }
                }
            });
        }

        ui.add_space(4.0);
        ui.label(bright(&tr.t("area_fonts_group")).small().strong());
        let options = crate::fonts::area_font_options();
        for area in TextArea::ALL {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [92.0, 18.0],
                    egui::Label::new(bright(&tr.t(area.label_key())).small()),
                );
                let current = self.typography.font(area).to_string();
                let current_label = if current.is_empty() || current == DEFAULT_FONT {
                    tr.t("font_default")
                } else {
                    options
                        .iter()
                        .find(|option| option.id == current)
                        .map(|option| option.label.to_string())
                        .unwrap_or_else(|| tr.t("font_default"))
                };
                let mut changed: Option<String> = None;
                egui::ComboBox::from_id_salt(("area_font_combo", area.id()))
                    .width(210.0)
                    .selected_text(bright(&current_label).small())
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                current.is_empty() || current == DEFAULT_FONT,
                                bright(&tr.t("font_default")).small(),
                            )
                            .clicked()
                        {
                            changed = Some(DEFAULT_FONT.to_string());
                        }
                        for option in options {
                            if ui
                                .selectable_label(
                                    current == option.id,
                                    bright(option.label).small(),
                                )
                                .clicked()
                            {
                                changed = Some(option.id.to_string());
                            }
                        }
                    });
                if let Some(choice) = changed {
                    *self.typography.font_mut(area) = choice;
                    self.refresh_area_fonts(ctx);
                    self.mark_settings();
                }
            });
        }
    }
}
