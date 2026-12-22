//! The separate windows: playlist edit, album information, lyric search, conversion, installers, the first-use online notice.

use eframe::egui;

use super::*;

impl HiFiApp {
    pub(super) fn playlist_edit_window(&mut self, ctx: &egui::Context) {
        if !self.playlist_edit_open {
            return;
        }
        let tr = self.tr();
        let mut open = true;
        let mut save = false;
        let mut close = false;
        let count = self.playlist_edit_ids.len();
        let focus_title = self.playlist_edit_focus;
        self.playlist_edit_focus = false;
        egui::Window::new(tr.t("playlist_edit_title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(tr.t("playlist_edit_hint"));
                if count > 1 {
                    ui.label(tr.tf("playlist_edit_batch", count));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr.t("lyrics_manual_song"));
                    let title = ui.add(
                        egui::TextEdit::singleline(&mut self.playlist_edit_title)
                            .id(playlist_edit_title_id())
                            .desired_width(f32::INFINITY),
                    );
                    if focus_title {
                        title.request_focus();
                    }
                });
                if self.playlist_edit_title_mixed {
                    ui.label(
                        egui::RichText::new(tr.t("playlist_edit_mixed"))
                            .color(theme::TEXT_DIM())
                            .small(),
                    );
                }
                ui.horizontal(|ui| {
                    ui.label(tr.t("lyrics_manual_artist"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.playlist_edit_artist)
                            .id(playlist_edit_artist_id())
                            .desired_width(f32::INFINITY),
                    );
                });
                if self.playlist_edit_artist_mixed {
                    ui.label(
                        egui::RichText::new(tr.t("playlist_edit_mixed"))
                            .color(theme::TEXT_DIM())
                            .small(),
                    );
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(tr.t("playlist_edit_save")).clicked() {
                        save = true;
                    }
                    if ui.button(tr.t("playlist_edit_close")).clicked() {
                        close = true;
                    }
                });
            });
        if !open || close {
            self.playlist_edit_open = false;
        }
        if save {
            self.apply_playlist_edit();
        }
    }
    pub(super) fn album_meta_window(&mut self, ctx: &egui::Context) {
        if !self.album_meta_open {
            return;
        }
        let tr = self.tr();
        let mut open = true;
        let mut search = false;
        let mut apply = false;
        let mut pick: Option<usize> = None;
        egui::Window::new(tr.t("album_meta_title"))
            .collapsible(false)
            .resizable(true)
            .default_width(460.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(tr.t("album_meta_hint"));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr.t("album_meta_artist"));
                    ui.text_edit_singleline(&mut self.album_meta_artist);
                });
                ui.horizontal(|ui| {
                    ui.label(tr.t("album_meta_album"));
                    ui.text_edit_singleline(&mut self.album_meta_album);
                });
                if ui.button(tr.t("album_meta_search")).clicked() {
                    search = true;
                }
                if !self.album_meta_status.is_empty() {
                    ui.label(
                        egui::RichText::new(&self.album_meta_status)
                            .color(theme::TEXT_DIM())
                            .small(),
                    );
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for (index, hit) in self.album_meta_hits.iter().enumerate() {
                            let year = if hit.year.is_empty() {
                                String::new()
                            } else {
                                format!(" · {}", hit.year)
                            };
                            let label =
                                format!("{} — {}{} · {}", hit.artist, hit.album, year, hit.source);
                            if ui
                                .selectable_label(self.album_meta_selected == Some(index), label)
                                .clicked()
                            {
                                pick = Some(index);
                            }
                        }
                    });
                if let Some(index) = self.album_meta_selected {
                    if let Some(hit) = self.album_meta_hits.get(index) {
                        if !hit.tracks.is_empty() {
                            ui.label(tr.tf("album_meta_track_count", hit.tracks.len()));
                        }
                    }
                }
                ui.add_space(6.0);
                if ui.button(tr.t("album_meta_save")).clicked() {
                    apply = true;
                }
            });
        if !open {
            self.album_meta_open = false;
        }
        if search {
            self.start_album_meta_search();
        }
        if let Some(index) = pick {
            self.album_meta_selected = Some(index);
            self.request_album_tracks(index);
        }
        if apply {
            self.apply_album_meta();
        }
    }
    pub(super) fn lyrics_manual_window(&mut self, ctx: &egui::Context) {
        if !self.lyrics_manual_open {
            return;
        }
        let tr = self.tr();
        let mut open = true;
        let mut search = false;
        let mut close = false;
        egui::Window::new(tr.t("lyrics_manual_title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(tr.t("lyrics_manual_hint"));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr.t("lyrics_manual_song"));
                    ui.text_edit_singleline(&mut self.lyrics_manual_title);
                });
                ui.horizontal(|ui| {
                    ui.label(tr.t("lyrics_manual_artist"));
                    ui.text_edit_singleline(&mut self.lyrics_manual_artist);
                });
                let source_label = match self.lyrics_manual_source {
                    LyricsPick::Online(provider) => tr.t(provider.label_key()),
                    _ => tr.t("lyrics_source_auto"),
                };
                egui::ComboBox::from_label(tr.t("lyrics_manual_source"))
                    .selected_text(source_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.lyrics_manual_source,
                            LyricsPick::Auto,
                            tr.t("lyrics_source_auto"),
                        );
                        for provider in lyrics::LyricsProvider::ALL {
                            ui.selectable_value(
                                &mut self.lyrics_manual_source,
                                LyricsPick::Online(provider),
                                tr.t(provider.label_key()),
                            );
                        }
                    });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(tr.t("lyrics_manual_go")).clicked() {
                        search = true;
                    }
                    if ui.button(tr.t("lyrics_manual_close")).clicked() {
                        close = true;
                    }
                });
            });
        if !open || close {
            self.lyrics_manual_open = false;
        }
        if search {
            self.start_lyrics_manual();
        }
    }
    pub(super) fn convert_window(&mut self, ctx: &egui::Context) {
        if !self.convert_open {
            return;
        }
        let tr = self.tr();
        let mut open = true;
        let mut start = false;
        let mut pick = false;
        egui::Window::new(tr.t("convert_title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(tr.tf("convert_count", self.convert_jobs.len()));
                ui.add_space(6.0);
                egui::ComboBox::from_label(tr.t("convert_format"))
                    .selected_text(match self.convert_format {
                        crate::transcode::ConvertFormat::Flac => "FLAC",
                        crate::transcode::ConvertFormat::Wav => "WAV",
                        crate::transcode::ConvertFormat::Mp3 => "MP3",
                        crate::transcode::ConvertFormat::M4a => "M4A",
                        crate::transcode::ConvertFormat::Ogg => "OGG",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.convert_format,
                            crate::transcode::ConvertFormat::Flac,
                            "FLAC",
                        );
                        ui.selectable_value(
                            &mut self.convert_format,
                            crate::transcode::ConvertFormat::Wav,
                            "WAV",
                        );
                        ui.selectable_value(
                            &mut self.convert_format,
                            crate::transcode::ConvertFormat::Mp3,
                            "MP3",
                        );
                        ui.selectable_value(
                            &mut self.convert_format,
                            crate::transcode::ConvertFormat::M4a,
                            "M4A",
                        );
                        ui.selectable_value(
                            &mut self.convert_format,
                            crate::transcode::ConvertFormat::Ogg,
                            "OGG",
                        );
                    });
                let rate_label = if self.convert_rate == 0 {
                    tr.t("convert_keep")
                } else {
                    format!("{} Hz", self.convert_rate)
                };
                egui::ComboBox::from_label(tr.t("convert_rate"))
                    .selected_text(rate_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.convert_rate, 0, tr.t("convert_keep"));
                        for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
                            ui.selectable_value(&mut self.convert_rate, rate, format!("{rate} Hz"));
                        }
                    });
                let ch_label = match self.convert_channels {
                    1 => tr.t("convert_mono"),
                    2 => tr.t("convert_stereo"),
                    _ => tr.t("convert_keep"),
                };
                egui::ComboBox::from_label(tr.t("convert_channels"))
                    .selected_text(ch_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.convert_channels, 0, tr.t("convert_keep"));
                        ui.selectable_value(&mut self.convert_channels, 1, tr.t("convert_mono"));
                        ui.selectable_value(&mut self.convert_channels, 2, tr.t("convert_stereo"));
                    });
                if self.convert_format.lossy() {
                    egui::ComboBox::from_label(tr.t("convert_bitrate"))
                        .selected_text(format!("{} kbps", self.convert_bitrate))
                        .show_ui(ui, |ui| {
                            for rate in [128, 192, 256, 320] {
                                ui.selectable_value(
                                    &mut self.convert_bitrate,
                                    rate,
                                    format!("{rate} kbps"),
                                );
                            }
                        });
                } else {
                    egui::ComboBox::from_label(tr.t("convert_bits"))
                        .selected_text(format!("{} bit", self.convert_bits))
                        .show_ui(ui, |ui| {
                            for bits in [16, 24, 32] {
                                if bits == 32
                                    && self.convert_format == crate::transcode::ConvertFormat::Flac
                                {
                                    continue;
                                }
                                ui.selectable_value(
                                    &mut self.convert_bits,
                                    bits,
                                    format!("{bits} bit"),
                                );
                            }
                        });
                    if self.convert_format == crate::transcode::ConvertFormat::Flac
                        && self.convert_bits == 32
                    {
                        self.convert_bits = 24;
                    }
                }
                ui.add_space(4.0);
                let folder = self
                    .convert_dir
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| tr.t("convert_need_folder"));
                ui.label(folder);
                ui.horizontal(|ui| {
                    if ui.button(tr.t("convert_folder")).clicked() {
                        pick = true;
                    }
                    if ui.button(tr.t("convert_start")).clicked() {
                        start = true;
                    }
                });
            });
        if !open {
            self.convert_open = false;
        }
        if pick {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                self.convert_dir = Some(dir);
            }
        }
        if start {
            self.start_convert();
        }
    }
    /// Modal-ish prompt shown when Demucs is missing; installs on confirm.
    pub(super) fn install_window(&mut self, ctx: &egui::Context) {
        if !self.install_dialog || self.installer.is_some() {
            return;
        }
        let tr = self.tr();
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        egui::Window::new(tr.t("install_title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_max_width(430.0);
                ui.label(egui::RichText::new(tr.t("install_body")).color(theme::TEXT()));
                ui.add_space(6.0);
                if self.install_gpu_avail {
                    ui.checkbox(
                        &mut self.install_gpu,
                        egui::RichText::new(tr.t("install_gpu")).color(theme::TEXT_BRIGHT()),
                    );
                } else {
                    ui.label(
                        egui::RichText::new(tr.t("install_no_gpu"))
                            .color(theme::TEXT_DIM())
                            .small(),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(tr.t("install_go")).clicked() {
                        confirm = true;
                    }
                    if ui.button(tr.t("sep_cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        if confirm {
            if self.sofa_installer.is_some() {
                self.install_dialog = false;
                self.pending_separate = false;
                self.sep_failed(&self.tr().t("sofa_install_busy"));
                return;
            }
            match separate::install(self.install_gpu) {
                Ok(inst) => {
                    self.installer = Some(inst);
                    self.install_dialog = false;
                    self.status_line = self.tr().t("install_started");
                }
                Err(e) => {
                    self.install_dialog = false;
                    self.pending_separate = false;
                    self.sep_failed(&e);
                }
            }
        } else if cancel || !open {
            self.install_dialog = false;
            self.pending_separate = false;
        }
    }

    /// Prompt shown when SOFA is missing; installs on confirm.
    /// Prompt shown when SOFA is missing; installs on confirm.
    pub(super) fn sofa_install_window(&mut self, ctx: &egui::Context) {
        if !self.sofa_install_dialog || self.sofa_installer.is_some() {
            return;
        }
        let tr = self.tr();
        let mut open = true;
        let mut confirm = false;
        let mut cancel = false;
        egui::Window::new(tr.t("sofa_install_title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(egui::RichText::new(tr.t("sofa_install_body")).color(theme::TEXT()));
                ui.add_space(6.0);
                if self.sofa_install_gpu_avail {
                    ui.checkbox(
                        &mut self.sofa_install_gpu,
                        egui::RichText::new(tr.t("sofa_install_gpu")).color(theme::TEXT_BRIGHT()),
                    );
                } else {
                    ui.label(
                        egui::RichText::new(tr.t("sofa_install_no_gpu"))
                            .color(theme::TEXT_DIM())
                            .small(),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(tr.t("sofa_install_go")).clicked() {
                        confirm = true;
                    }
                    if ui.button(tr.t("sep_cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        if confirm {
            if self.installer.is_some() {
                self.sofa_install_dialog = false;
                self.pending_sofa_align = false;
                self.score_status = self.tr().t("sofa_install_busy");
                return;
            }
            match align::install_sofa(self.sofa_install_gpu) {
                Ok(installer) => {
                    self.sofa_installer = Some(installer);
                    self.sofa_install_dialog = false;
                    self.score_status = self.tr().t("sofa_install_started");
                }
                Err(err) => {
                    self.sofa_install_dialog = false;
                    self.pending_sofa_align = false;
                    self.score_status = format!("{}: {err}", self.tr().t("sofa_install_failed"));
                }
            }
        } else if cancel || !open {
            self.sofa_install_dialog = false;
            self.pending_sofa_align = false;
        }
    }
    /// Shown once, until confirmed: what the player looks up online and what
    /// it writes into music folders. No automatic lookup runs before that.
    pub(super) fn online_notice_window(&mut self, ctx: &egui::Context) {
        if self.online.notice_seen {
            return;
        }
        let tr = self.tr();
        let mut confirm = false;
        egui::Window::new(tr.t("online_notice_title"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(egui::RichText::new(tr.t("online_notice_body")).color(theme::TEXT()));
                ui.add_space(6.0);
                // Edits made here take effect when the notice is confirmed.
                if self.online_controls(ui) {
                    self.mark_settings();
                }
                ui.add_space(8.0);
                if ui.button(tr.t("online_notice_ok")).clicked() {
                    confirm = true;
                }
            });
        if confirm {
            self.online.notice_seen = true;
            self.online_settings_changed();
        }
    }
}
