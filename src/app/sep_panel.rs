//! The "separate / align" panel: stems, separation, alignment, exports.

use eframe::egui;

use super::*;

impl HiFiApp {
    pub(super) fn draw_sep_body(&mut self, ui: &mut egui::Ui) {
        let tr = self.tr();
        let bright = |s: &str| egui::RichText::new(s).color(theme::TEXT_BRIGHT());

        let sep_busy =
            self.sep_job.is_some() || self.installer.is_some() || self.sep_convert_rx.is_some();
        let mut sep_header = egui::CollapsingHeader::new(bright(&tr.t("sep_section")).strong())
            .id_salt("sep_section")
            .default_open(true);
        if sep_busy {
            sep_header = sep_header.open(Some(true));
        }
        sep_header
            .show(ui, |ui| {
                self.draw_sep_controls(ui);
            })
            .header_response
            .on_hover_text(tr.t("sep_hint"));

        fold_section(ui, "sep_viz", bright(&tr.t("viz_section")), true, |ui| {
            ui.label(bright(&tr.t("viz_section_tip")).small());
            if self.dsd_mode.wants_bitperfect() {
                ui.label(bright(&tr.t("viz_hidden_direct")).small());
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(bright(&tr.t("viz_view")).small())
                    .on_hover_text(tr.t("viz_section_tip"));
                let view_tip = match self.viz_mode {
                    VizModePersist::Spectrogram => tr.t("viz_section_tip"),
                    VizModePersist::Pitch => tr.t("viz_pitch_hint"),
                    VizModePersist::Staff => tr.t("viz_staff_hint"),
                };
                let view_label = match self.viz_mode {
                    VizModePersist::Spectrogram => tr.t("viz_spectrogram"),
                    VizModePersist::Pitch => tr.t("viz_pitch"),
                    VizModePersist::Staff => tr.t("viz_staff"),
                };
                egui::ComboBox::from_id_salt("viz_mode_combo")
                    .selected_text(bright(&view_label))
                    .width(88.0)
                    .show_ui(ui, |ui| {
                        for (mode, key, tip) in [
                            (
                                VizModePersist::Spectrogram,
                                "viz_spectrogram",
                                "viz_section_tip",
                            ),
                            (VizModePersist::Pitch, "viz_pitch", "viz_pitch_hint"),
                            (VizModePersist::Staff, "viz_staff", "viz_staff_hint"),
                        ] {
                            if ui
                                .selectable_label(self.viz_mode == mode, bright(&tr.t(key)))
                                .on_hover_text(tr.t(tip))
                                .clicked()
                            {
                                self.viz_mode = mode;
                                self.mark_settings();
                            }
                        }
                    })
                    .response
                    .on_hover_text(view_tip);
                ui.label(bright(&tr.t("viz_spec_range")).small())
                    .on_hover_text(tr.t("viz_spec_range_tip"));
                egui::ComboBox::from_id_salt("spec_range")
                    .selected_text(bright(&tr.t(self.spec_range.label_key())))
                    .width(80.0)
                    .show_ui(ui, |ui| {
                        for mode in [
                            SpecRangePersist::Auto,
                            SpecRangePersist::K20,
                            SpecRangePersist::K24,
                            SpecRangePersist::K48,
                            SpecRangePersist::K96,
                        ] {
                            if ui
                                .selectable_label(
                                    self.spec_range == mode,
                                    bright(&tr.t(mode.label_key())),
                                )
                                .clicked()
                            {
                                self.spec_range = mode;
                                self.mark_settings();
                            }
                        }
                    })
                    .response
                    .on_hover_text(tr.t("viz_spec_range_tip"));
            });
            if self.viz_mode == VizModePersist::Staff {
                fold_section(
                    ui,
                    "staff_options",
                    bright(&tr.t("staff_options")),
                    false,
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(bright(&tr.t("staff_label")).small());
                            let label_mode = if self.staff_jianpu {
                                2u8
                            } else if self.staff_notes {
                                1
                            } else {
                                0
                            };
                            let label_text = match label_mode {
                                1 => tr.t("viz_staff_notes"),
                                2 => tr.t("viz_staff_jianpu"),
                                _ => tr.t("staff_label_none"),
                            };
                            let label_tip = match label_mode {
                                1 => tr.t("viz_staff_notes_tip"),
                                2 => tr.t("viz_staff_jianpu_tip"),
                                _ => tr.t("staff_label"),
                            };
                            let mut next_label = label_mode;
                            egui::ComboBox::from_id_salt("staff_label_combo")
                                .selected_text(bright(&label_text))
                                .width(72.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut next_label,
                                        0,
                                        bright(&tr.t("staff_label_none")),
                                    );
                                    ui.selectable_value(
                                        &mut next_label,
                                        1,
                                        bright(&tr.t("viz_staff_notes")),
                                    )
                                    .on_hover_text(tr.t("viz_staff_notes_tip"));
                                    ui.selectable_value(
                                        &mut next_label,
                                        2,
                                        bright(&tr.t("viz_staff_jianpu")),
                                    )
                                    .on_hover_text(tr.t("viz_staff_jianpu_tip"));
                                })
                                .response
                                .on_hover_text(label_tip);
                            if next_label != label_mode {
                                self.staff_notes = next_label == 1;
                                self.staff_jianpu = next_label == 2;
                                self.mark_settings();
                            }
                            ui.label(bright(&tr.t("viz_staff_vibrato")).small())
                                .on_hover_text(tr.t("viz_staff_vibrato_tip"));
                            let vibrato_before = self.staff_vibrato_level;
                            let vibrato_text = if vibrato_before == 0 {
                                tr.t("viz_staff_vibrato_off")
                            } else {
                                vibrato_before.to_string()
                            };
                            egui::ComboBox::from_id_salt("staff_vibrato_combo")
                                .selected_text(bright(&vibrato_text))
                                .width(56.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.staff_vibrato_level,
                                        0,
                                        bright(&tr.t("viz_staff_vibrato_off")),
                                    )
                                    .on_hover_text(tr.t("viz_staff_vibrato_tip"));
                                    for level in 1..=crate::score::VibratoStrength::MAX_LEVEL {
                                        ui.selectable_value(
                                            &mut self.staff_vibrato_level,
                                            level,
                                            bright(&level.to_string()),
                                        )
                                        .on_hover_text(tr.t("viz_staff_vibrato_tip"));
                                    }
                                })
                                .response
                                .on_hover_text(tr.t("viz_staff_vibrato_tip"));
                            if self.staff_vibrato_level != vibrato_before {
                                self.mark_settings();
                            }
                            ui.label(bright(&tr.t("viz_staff_ledger_above")).small())
                                .on_hover_text(tr.t("viz_staff_ledger_above_tip"));
                            let above_before = self.staff_ledger_above;
                            egui::ComboBox::from_id_salt("staff_ledger_above")
                                .selected_text(bright(&above_before.to_string()))
                                .width(48.0)
                                .show_ui(ui, |ui| {
                                    for n in 0u8..=5 {
                                        ui.selectable_value(
                                            &mut self.staff_ledger_above,
                                            n,
                                            bright(&n.to_string()),
                                        )
                                        .on_hover_text(tr.t("viz_staff_ledger_above_tip"));
                                    }
                                })
                                .response
                                .on_hover_text(tr.t("viz_staff_ledger_above_tip"));
                            if self.staff_ledger_above != above_before {
                                self.mark_settings();
                            }
                            ui.label(bright(&tr.t("viz_staff_ledger_below")).small())
                                .on_hover_text(tr.t("viz_staff_ledger_below_tip"));
                            let below_before = self.staff_ledger_below;
                            egui::ComboBox::from_id_salt("staff_ledger_below")
                                .selected_text(bright(&below_before.to_string()))
                                .width(48.0)
                                .show_ui(ui, |ui| {
                                    for n in 0u8..=5 {
                                        ui.selectable_value(
                                            &mut self.staff_ledger_below,
                                            n,
                                            bright(&n.to_string()),
                                        )
                                        .on_hover_text(tr.t("viz_staff_ledger_below_tip"));
                                    }
                                })
                                .response
                                .on_hover_text(tr.t("viz_staff_ledger_below_tip"));
                            if self.staff_ledger_below != below_before {
                                self.mark_settings();
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .checkbox(&mut self.staff_lyrics, bright(&tr.t("staff_lyrics")))
                                .on_hover_text(tr.t("staff_lyrics_tip"))
                                .changed()
                            {
                                self.mark_settings();
                            }
                            if ui
                                .checkbox(
                                    &mut self.staff_pinyin_tone,
                                    bright(&tr.t("staff_pinyin")),
                                )
                                .on_hover_text(tr.t("staff_pinyin_tip"))
                                .changed()
                            {
                                self.mark_settings();
                            }
                        });
                        if self.staff_jianpu {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(bright(&tr.t("key_tonic")).small());
                                let selected = match self.staff_key_override_pc {
                                    None => tr.t("key_auto"),
                                    Some(pc) => format!(
                                        "{} · {}",
                                        pitch_class_name(pc),
                                        if self.staff_key_override_minor {
                                            tr.t("key_minor")
                                        } else {
                                            tr.t("key_major")
                                        }
                                    ),
                                };
                                egui::ComboBox::from_id_salt("staff_key_tonic")
                                    .selected_text(selected)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(
                                                self.staff_key_override_pc.is_none(),
                                                bright(&tr.t("key_auto")),
                                            )
                                            .clicked()
                                        {
                                            self.apply_track_key(None, false);
                                        }
                                        for pc in 0u8..12 {
                                            if ui
                                                .selectable_label(
                                                    self.staff_key_override_pc == Some(pc),
                                                    pitch_class_name(pc),
                                                )
                                                .clicked()
                                            {
                                                self.apply_track_key(
                                                    Some(pc),
                                                    self.staff_key_override_minor,
                                                );
                                            }
                                        }
                                    });
                                if self.staff_key_override_pc.is_some() {
                                    let mut minor = self.staff_key_override_minor;
                                    let mode_label = if minor {
                                        tr.t("key_minor")
                                    } else {
                                        tr.t("key_major")
                                    };
                                    egui::ComboBox::from_id_salt("staff_key_mode")
                                        .selected_text(bright(&mode_label))
                                        .width(72.0)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut minor,
                                                false,
                                                bright(&tr.t("key_major")),
                                            );
                                            ui.selectable_value(
                                                &mut minor,
                                                true,
                                                bright(&tr.t("key_minor")),
                                            );
                                        })
                                        .response
                                        .on_hover_text(tr.t("key_manual_hint"));
                                    if minor != self.staff_key_override_minor {
                                        self.apply_track_key(self.staff_key_override_pc, minor);
                                    }
                                }
                            });
                            if self.staff_key_override_pc.is_some() {
                                ui.label(bright(&tr.t("key_manual_hint")).small());
                            }
                        }
                    },
                );
                fold_section(
                    ui,
                    "score_tools",
                    bright(&tr.t("score_tools")),
                    true,
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let busy = self.score_job.is_some();
                            if ui
                                .add_enabled(
                                    !busy && self.score_track.is_some(),
                                    egui::Button::new(bright(&tr.t("score_save"))),
                                )
                                .on_hover_text(tr.t("score_save_vocals_tip"))
                                .clicked()
                            {
                                self.start_score_save();
                            }
                            let can_export =
                                !busy && self.score.as_ref().is_some_and(|score| score.has_notes());
                            if ui
                                .add_enabled(
                                    can_export,
                                    egui::Button::new(bright(&tr.t("score_export"))),
                                )
                                .on_hover_text(tr.t("score_export_tip"))
                                .clicked()
                            {
                                self.export_saved_staff();
                            }
                            if ui
                                .add_enabled(
                                    self.score_track.is_some(),
                                    egui::Button::new(bright(&tr.t("align_import"))),
                                )
                                .on_hover_text(tr.t("align_import_tip"))
                                .clicked()
                            {
                                self.import_align();
                            }
                            let installing_sofa = self.sofa_installer.is_some();
                            let aligning = self.align_job.is_some();
                            if ui
                                .add_enabled(
                                    !aligning && !installing_sofa && self.score_track.is_some(),
                                    egui::Button::new(bright(&tr.t("sofa_align"))),
                                )
                                .on_hover_text(tr.t("sofa_align_tip"))
                                .clicked()
                            {
                                self.start_sofa_align();
                            }
                            if aligning && ui.button(bright(&tr.t("sofa_cancel"))).clicked() {
                                if let Some(job) = self.align_job.as_ref() {
                                    job.cancel();
                                }
                            }
                            let can_study = can_export
                                && self
                                    .align
                                    .as_ref()
                                    .is_some_and(|align| align.has_syllables());
                            if ui
                                .add_enabled(
                                    can_study,
                                    egui::Button::new(bright(&tr.t("study_export"))),
                                )
                                .on_hover_text(tr.t("study_export_tip"))
                                .clicked()
                            {
                                self.export_study();
                            }
                        });
                        fold_section(
                            ui,
                            "sofa_paths",
                            bright(&tr.t("sofa_install")),
                            self.sofa_installer.is_some(),
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let installing_sofa = self.sofa_installer.is_some();
                                    if ui
                                        .add_enabled(
                                            !installing_sofa && self.installer.is_none(),
                                            egui::Button::new(bright(&tr.t("sofa_install"))),
                                        )
                                        .on_hover_text(tr.t("sofa_install_tip"))
                                        .clicked()
                                    {
                                        self.open_sofa_install(false);
                                    }
                                    if ui
                                        .button(bright(&tr.t("sofa_dir")))
                                        .on_hover_text(self.aligner.sofa_dir.display().to_string())
                                        .clicked()
                                    {
                                        self.choose_sofa_dir();
                                    }
                                    if ui
                                        .button(bright(&tr.t("sofa_model")))
                                        .on_hover_text(
                                            self.aligner.model_path.display().to_string(),
                                        )
                                        .clicked()
                                    {
                                        self.choose_sofa_model();
                                    }
                                    if installing_sofa
                                        && ui.button(bright(&tr.t("sofa_install_cancel"))).clicked()
                                    {
                                        if let Some(installer) = self.sofa_installer.as_ref() {
                                            installer.cancel();
                                        }
                                    }
                                });
                            },
                        );
                        fold_section(
                            ui,
                            "score_export_section",
                            bright(&tr.t("score_export_section")),
                            false,
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(bright(&tr.t("score_export_secs")).small())
                                        .on_hover_text(tr.t("score_export_secs_tip"));
                                    let secs_before = self.score_export_secs;
                                    egui::ComboBox::from_id_salt("score_export_secs")
                                        .selected_text(bright(&format!(
                                            "{} 秒",
                                            self.score_export_secs
                                        )))
                                        .width(72.0)
                                        .show_ui(ui, |ui| {
                                            for secs in score_export::ROW_SECS_MIN
                                                ..=score_export::ROW_SECS_MAX
                                            {
                                                ui.selectable_value(
                                                    &mut self.score_export_secs,
                                                    secs,
                                                    bright(&format!("{secs}")),
                                                )
                                                .on_hover_text(tr.t("score_export_secs_tip"));
                                            }
                                        })
                                        .response
                                        .on_hover_text(tr.t("score_export_secs_tip"));
                                    if self.score_export_secs != secs_before {
                                        self.mark_settings();
                                    }
                                    ui.label(bright(&tr.t("score_export_height")).small())
                                        .on_hover_text(tr.t("score_export_height_tip"));
                                    let height_before = self.score_export_height;
                                    egui::ComboBox::from_id_salt("score_export_height")
                                        .selected_text(bright(
                                            &self.score_export_height.to_string(),
                                        ))
                                        .width(64.0)
                                        .show_ui(ui, |ui| {
                                            for height in score_export::ROW_HEIGHT_CHOICES {
                                                ui.selectable_value(
                                                    &mut self.score_export_height,
                                                    height,
                                                    bright(&height.to_string()),
                                                )
                                                .on_hover_text(tr.t("score_export_height_tip"));
                                            }
                                        })
                                        .response
                                        .on_hover_text(tr.t("score_export_height_tip"));
                                    if self.score_export_height != height_before {
                                        self.mark_settings();
                                    }
                                    ui.label(bright(&tr.t("score_export_font")).small())
                                        .on_hover_text(tr.t("score_export_font_tip"));
                                    let font_shown = self.score_export_font.unwrap_or_else(|| {
                                        score_export::default_export_font(self.score_export_secs)
                                    });
                                    let font_before = self.score_export_font;
                                    egui::ComboBox::from_id_salt("score_export_font")
                                        .selected_text(bright(&format!("{font_shown:.0}")))
                                        .width(56.0)
                                        .show_ui(ui, |ui| {
                                            for size in score_export::EXPORT_FONT_CHOICES {
                                                ui.selectable_value(
                                                    &mut self.score_export_font,
                                                    Some(size),
                                                    bright(&format!("{size:.0}")),
                                                )
                                                .on_hover_text(tr.t("score_export_font_tip"));
                                            }
                                        })
                                        .response
                                        .on_hover_text(tr.t("score_export_font_tip"));
                                    if self.score_export_font != font_before {
                                        self.mark_settings();
                                    }
                                    ui.label(bright(&tr.t("score_export_time_font")).small())
                                        .on_hover_text(tr.t("score_export_time_font_tip"));
                                    let time_shown =
                                        self.score_export_time_font.unwrap_or_else(|| {
                                            score_export::default_time_font(self.score_export_secs)
                                        });
                                    let time_before = self.score_export_time_font;
                                    egui::ComboBox::from_id_salt("score_export_time_font")
                                        .selected_text(bright(&format!("{time_shown:.0}")))
                                        .width(56.0)
                                        .show_ui(ui, |ui| {
                                            for size in score_export::EXPORT_FONT_CHOICES {
                                                ui.selectable_value(
                                                    &mut self.score_export_time_font,
                                                    Some(size),
                                                    bright(&format!("{size:.0}")),
                                                )
                                                .on_hover_text(tr.t("score_export_time_font_tip"));
                                            }
                                        })
                                        .response
                                        .on_hover_text(tr.t("score_export_time_font_tip"));
                                    if self.score_export_time_font != time_before {
                                        self.mark_settings();
                                    }
                                    ui.label(bright(&tr.t("score_export_lyric_font")).small())
                                        .on_hover_text(tr.t("score_export_lyric_font_tip"));
                                    let lyric_shown = self
                                        .score_export_lyric_font
                                        .unwrap_or_else(score_export::default_lyric_font);
                                    let lyric_before = self.score_export_lyric_font;
                                    egui::ComboBox::from_id_salt("score_export_lyric_font")
                                        .selected_text(bright(&format!("{lyric_shown:.0}")))
                                        .width(56.0)
                                        .show_ui(ui, |ui| {
                                            for size in score_export::EXPORT_FONT_CHOICES {
                                                ui.selectable_value(
                                                    &mut self.score_export_lyric_font,
                                                    Some(size),
                                                    bright(&format!("{size:.0}")),
                                                )
                                                .on_hover_text(tr.t("score_export_lyric_font_tip"));
                                            }
                                        })
                                        .response
                                        .on_hover_text(tr.t("score_export_lyric_font_tip"));
                                    if self.score_export_lyric_font != lyric_before {
                                        self.mark_settings();
                                    }
                                });
                            },
                        );
                        let status = if self.score_status.is_empty() {
                            if self.score.as_ref().is_some_and(|score| score.has_notes()) {
                                tr.t("score_loaded")
                            } else {
                                tr.t("score_missing")
                            }
                        } else {
                            self.score_status.clone()
                        };
                        ui.label(bright(&status).small());
                        let selected_label = self.score_selected.and_then(|index| {
                            self.score
                                .as_ref()
                                .and_then(|score| score.notes.get(index))
                                .map(|note| note_name_from_midi(note.midi))
                        });
                        if let Some(label) = selected_label {
                            let mut down = false;
                            let mut up = false;
                            let mut reset = false;
                            ui.horizontal_wrapped(|ui| {
                                ui.label(bright(&label).small());
                                down = ui.button(bright(&tr.t("score_note_down"))).clicked();
                                up = ui.button(bright(&tr.t("score_note_up"))).clicked();
                                reset = ui.button(bright(&tr.t("score_note_reset"))).clicked();
                            });
                            if down {
                                self.nudge_selected_note(-1, false);
                            } else if up {
                                self.nudge_selected_note(1, false);
                            } else if reset {
                                self.nudge_selected_note(0, true);
                            }
                        } else if self.score.as_ref().is_some_and(|score| score.has_notes()) {
                            ui.label(bright(&tr.t("score_note_pick")).small());
                        }
                    },
                );
            }
            ui.horizontal(|ui| {
                let half = ((ui.available_width() - ui.spacing().item_spacing.x) / 2.0).max(90.0);
                ui.vertical(|ui| {
                    ui.set_width(half);
                    ui.label(bright(&tr.t("viz_f0_min")).size(12.0));
                    let mut f0_min = self.f0_min_hz;
                    if ui
                        .add(
                            egui::Slider::new(&mut f0_min, 30.0..=500.0)
                                .integer()
                                .suffix(" Hz"),
                        )
                        .changed()
                    {
                        self.f0_min_hz = f0_min;
                        self.apply_pitch();
                    }
                });
                ui.vertical(|ui| {
                    ui.set_width(half);
                    ui.label(bright(&tr.t("viz_f0_max")).size(12.0));
                    let mut f0_max = self.f0_max_hz;
                    if ui
                        .add(
                            egui::Slider::new(&mut f0_max, 500.0..=4000.0)
                                .integer()
                                .suffix(" Hz"),
                        )
                        .changed()
                    {
                        self.f0_max_hz = f0_max;
                        self.apply_pitch();
                    }
                });
            });
        });

        fold_section(
            ui,
            "sep_pitch",
            bright(&tr.t("pitch_section")),
            true,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(bright(&tr.t("pitch_voice")).small());
                    let matched = VOICE_PRESETS.iter().find(|preset| {
                        (self.f0_min_hz - preset.f_min).abs() < 0.5
                            && (self.f0_max_hz - preset.f_max).abs() < 0.5
                            && (self.pitch_params.window_ms - preset.window_ms).abs() < 0.5
                            && (self.pitch_params.min_conf - preset.min_conf).abs() < 0.005
                            && (self.pitch_params.jump_semitones - preset.jump_semitones).abs()
                                < 0.01
                    });
                    let selected_text = matched
                        .map(|preset| tr.t(preset.key))
                        .unwrap_or_else(|| tr.t("pitch_preset_custom"));
                    let mut chosen: Option<VoicePreset> = None;
                    egui::ComboBox::from_id_salt("pitch_voice_combo")
                        .selected_text(bright(&selected_text))
                        .width(88.0)
                        .show_ui(ui, |ui| {
                            for preset in VOICE_PRESETS {
                                let selected =
                                    matched.is_some_and(|current| current.key == preset.key);
                                let mut tip = if self.lang == Lang::En {
                                    format!(
                                        "F0 {:.0}–{:.0} Hz · staff {:.0}–{:.0} Hz",
                                        preset.f_min,
                                        preset.f_max,
                                        preset.staff_min_hz,
                                        preset.staff_max_hz
                                    )
                                } else {
                                    format!(
                                        "基频 {:.0}–{:.0} Hz · 五线谱 {:.0}–{:.0} Hz",
                                        preset.f_min,
                                        preset.f_max,
                                        preset.staff_min_hz,
                                        preset.staff_max_hz
                                    )
                                };
                                if preset.key == "pitch_preset_wide" {
                                    tip.push_str(" · ");
                                    tip.push_str(&tr.t("pitch_preset_wide_tip"));
                                }
                                if ui
                                    .selectable_label(selected, bright(&tr.t(preset.key)))
                                    .on_hover_text(tip)
                                    .clicked()
                                {
                                    chosen = Some(preset);
                                }
                            }
                        });
                    if let Some(preset) = chosen {
                        self.f0_min_hz = preset.f_min;
                        self.f0_max_hz = preset.f_max;
                        self.pitch_params.window_ms = preset.window_ms;
                        self.pitch_params.min_conf = preset.min_conf;
                        self.pitch_params.jump_semitones = preset.jump_semitones;
                        self.staff_min_hz = preset.staff_min_hz;
                        self.staff_max_hz = preset.staff_max_hz;
                        self.apply_pitch();
                    }
                });
                fold_section(
                    ui,
                    "pitch_advanced",
                    bright(&tr.t("pitch_advanced")),
                    false,
                    |ui| {
                        ui.scope(|ui| {
                            ui.horizontal(|ui| {
                                let half = ((ui.available_width() - ui.spacing().item_spacing.x)
                                    / 2.0)
                                    .max(90.0);
                                ui.vertical(|ui| {
                                    ui.set_width(half);
                                    ui.label(bright(&tr.t("pitch_window")).size(12.0))
                                        .on_hover_text(tr.t("pitch_window_tip"));
                                    let mut win_ms = self.pitch_params.window_ms;
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut win_ms, 20.0..=80.0)
                                                .integer()
                                                .suffix(" ms"),
                                        )
                                        .on_hover_text(tr.t("pitch_window_tip"))
                                        .changed()
                                    {
                                        self.pitch_params.window_ms = win_ms;
                                        self.apply_pitch();
                                    }
                                });
                                ui.vertical(|ui| {
                                    ui.set_width(half);
                                    ui.label(bright(&tr.t("pitch_conf")).size(12.0))
                                        .on_hover_text(tr.t("pitch_conf_tip"));
                                    let mut min_conf = self.pitch_params.min_conf;
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut min_conf, 0.15..=0.60)
                                                .fixed_decimals(2),
                                        )
                                        .on_hover_text(tr.t("pitch_conf_tip"))
                                        .changed()
                                    {
                                        self.pitch_params.min_conf = min_conf;
                                        self.apply_pitch();
                                    }
                                });
                            });
                            ui.horizontal(|ui| {
                                if ui
                                    .checkbox(
                                        &mut self.pitch_params.smooth,
                                        bright(&tr.t("pitch_smooth")),
                                    )
                                    .on_hover_text(tr.t("pitch_smooth_tip"))
                                    .changed()
                                {
                                    self.apply_pitch();
                                }
                                if ui
                                    .checkbox(
                                        &mut self.pitch_params.fold_octaves,
                                        bright(&tr.t("pitch_fold")),
                                    )
                                    .on_hover_text(tr.t("pitch_fold_tip"))
                                    .changed()
                                {
                                    self.apply_pitch();
                                }
                                if ui
                                    .checkbox(
                                        &mut self.pitch_params.hann,
                                        bright(&tr.t("pitch_hann")),
                                    )
                                    .on_hover_text(tr.t("pitch_hann_tip"))
                                    .changed()
                                {
                                    self.apply_pitch();
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label(bright(&tr.t("pitch_frames")).small())
                                    .on_hover_text(tr.t("pitch_frames_tip"));
                                let before = self.pitch_params.jump_frames;
                                egui::ComboBox::from_id_salt("pitch_frames_combo")
                                    .selected_text(bright(&before.to_string()))
                                    .width(56.0)
                                    .show_ui(ui, |ui| {
                                        for frames in 1u8..=9 {
                                            ui.selectable_value(
                                                &mut self.pitch_params.jump_frames,
                                                frames,
                                                bright(&frames.to_string()),
                                            )
                                            .on_hover_text(tr.t("pitch_frames_tip"));
                                        }
                                    });
                                if self.pitch_params.jump_frames != before {
                                    self.apply_pitch();
                                }
                            });
                            ui.label(bright(&tr.t("pitch_jump")).size(12.0))
                                .on_hover_text(tr.t("pitch_jump_tip"));
                            let mut jump = self.pitch_params.jump_semitones;
                            if ui
                                .add(
                                    egui::Slider::new(&mut jump, 2.0..=48.0)
                                        .step_by(0.5)
                                        .suffix(" st"),
                                )
                                .changed()
                            {
                                self.pitch_params.jump_semitones = jump;
                                self.apply_pitch();
                            }
                        });
                    },
                );
            },
        );
    }

    fn draw_sep_controls(&mut self, ui: &mut egui::Ui) {
        let tr = self.tr();
        let bright = |s: &str| egui::RichText::new(s).color(theme::TEXT_BRIGHT());

        let set = self.sep_stems.clone();
        let has = set.as_ref().is_some_and(|s| s.any());
        let status = if has {
            tr.t("sep_found")
        } else {
            tr.t("sep_none")
        };
        ui.label(bright(&status).small());
        if self.sep_base_path().is_some_and(|p| separate::is_dsd(&p)) {
            ui.label(bright(&tr.t("sep_dsd")).small());
        }

        let mut want: Option<StemKind> = None;
        let mut save_shifted = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(bright(&tr.t("sep_listen")).small());
            let selected = tr.t(self.stem_view.key());
            egui::ComboBox::from_id_salt("stem_view_combo")
                .selected_text(bright(&selected))
                .width(88.0)
                .show_ui(ui, |ui| {
                    for kind in [StemKind::Original, StemKind::Vocals, StemKind::Instrumental] {
                        let enabled = match kind {
                            StemKind::Original => true,
                            _ => set.as_ref().and_then(|s| s.path(kind)).is_some(),
                        };
                        if ui
                            .add_enabled(
                                enabled,
                                egui::SelectableLabel::new(
                                    self.stem_view == kind,
                                    bright(&tr.t(kind.key())),
                                ),
                            )
                            .clicked()
                        {
                            want = Some(kind);
                        }
                    }
                });
            let shift = self.engine.snapshot().pitch_semitones;
            let can_save = shift != 0
                && self.shift_save_rx.is_none()
                && set.as_ref().and_then(|s| s.instrumental.as_ref()).is_some();
            let save = ui.add_enabled(
                can_save,
                egui::Button::new(bright(&tr.t("transpose_save"))).small(),
            );
            let save = if can_save {
                save.on_hover_text(tr.t("transpose_save_tip"))
            } else {
                save.on_hover_text(tr.t("transpose_save_need"))
            };
            if save.clicked() {
                save_shifted = true;
            }
        });
        if let Some(kind) = want {
            self.switch_stem(kind);
        }
        if save_shifted {
            self.save_shifted_instrumental();
        }

        let shift = self.engine.snapshot().pitch_semitones;
        ui.horizontal_wrapped(|ui| {
            ui.label(bright(&tr.t("transpose")).small())
                .on_hover_text(tr.t("transpose_tip"));
            let mut next = shift;
            let label = if shift > 0 {
                format!("+{shift}")
            } else {
                shift.to_string()
            };
            egui::ComboBox::from_id_salt("transpose_combo")
                .selected_text(bright(&tr.tf("transpose_value", label)))
                .width(96.0)
                .show_ui(ui, |ui| {
                    for value in -12..=12 {
                        let text = if value > 0 {
                            format!("+{value}")
                        } else {
                            value.to_string()
                        };
                        ui.selectable_value(
                            &mut next,
                            value,
                            bright(&tr.tf("transpose_value", text)),
                        )
                        .on_hover_text(tr.t("transpose_tip"));
                    }
                });
            if next != shift {
                self.engine
                    .send(EngineCommand::SetPitchShift(next.clamp(-12, 12)));
            }
            if shift != 0
                && ui
                    .small_button(tr.t("transpose_reset"))
                    .on_hover_text(tr.t("transpose_tip"))
                    .clicked()
            {
                self.engine.send(EngineCommand::SetPitchShift(0));
            }
        });

        ui.add_space(2.0);
        fold_section(
            ui,
            "sep_hf",
            bright(&tr.t("sep_hf_section")),
            self.separator.keep_hf,
            |ui| {
                if ui
                    .checkbox(&mut self.separator.keep_hf, bright(&tr.t("sep_keep_hf")))
                    .on_hover_text(tr.t("sep_keep_hf_tip"))
                    .changed()
                {
                    self.mark_settings();
                    if self.separator.keep_hf {
                        self.start_hf_mix();
                    } else if self.stem_view == StemKind::Vocals {
                        self.switch_stem(StemKind::Vocals);
                    }
                }
                if self.separator.keep_hf {
                    ui.scope(|ui| {
                        ui.label(bright(&tr.t("sep_hf_cutoff")).size(12.0))
                            .on_hover_text(tr.t("sep_hf_cutoff_tip"));
                        let mut cutoff = self.separator.hf_cutoff_hz;
                        if ui
                            .add(
                                egui::Slider::new(&mut cutoff, 1_500.0..=16_000.0)
                                    .integer()
                                    .suffix(" Hz"),
                            )
                            .changed()
                        {
                            self.separator.hf_cutoff_hz = cutoff;
                            self.mark_settings();
                        }
                        ui.label(bright(&tr.t("sep_hf_amount")).size(12.0))
                            .on_hover_text(tr.t("sep_hf_amount_tip"));
                        let mut amount = self.separator.hf_amount;
                        if ui
                            .add(
                                egui::Slider::new(&mut amount, 0.0..=1.5)
                                    .step_by(0.05)
                                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                            )
                            .changed()
                        {
                            self.separator.hf_amount = amount;
                            self.mark_settings();
                        }
                        if ui
                            .button(bright(&tr.t("sep_hf_apply")))
                            .on_hover_text(tr.t("sep_hf_apply_tip"))
                            .clicked()
                        {
                            self.start_hf_mix();
                        }
                    });
                }
            },
        );

        if let Some(job) = self.sep_job.as_ref() {
            // Distinguish "downloading the model" from "separating": the
            // HuggingFace download also prints tqdm percentages, which used to
            // look like a very slow separation.
            let (progress, text) = if job.phase == separate::SepPhase::Download {
                (
                    (job.download_pct / 100.0).clamp(0.0, 1.0),
                    format!("{} {:.0}%", tr.t("sep_download_model"), job.download_pct),
                )
            } else if job.progress > 0.0 {
                (
                    (job.progress / 100.0).clamp(0.0, 1.0),
                    format!("{:.0}%", job.progress),
                )
            } else {
                (0.0, tr.t("sep_preparing"))
            };
            ui.add(egui::ProgressBar::new(progress).text(text));
            if job.phase == separate::SepPhase::Download {
                ui.label(bright(&tr.t("sep_download_hint")).small());
            }
            let secs = job.elapsed().as_secs();
            let elapsed = format!("{}:{:02}", secs / 60, secs % 60);
            ui.label(bright(&tr.tf("sep_elapsed", elapsed)).small());
            if ui.button(bright(&tr.t("sep_cancel"))).clicked() {
                job.cancel();
            }
        } else if let Some(inst) = self.installer.as_ref() {
            ui.add(
                egui::ProgressBar::new(0.0)
                    .animate(true)
                    .text(tr.t("install_running")),
            );
            let step = match inst.step {
                0 => tr.t("install_step_env"),
                1 => tr.t("install_step_torch"),
                2 => tr.t("install_step_demucs"),
                _ => tr.t("install_step_cuda"),
            };
            let line = if inst.last_line.is_empty() {
                step
            } else {
                format!("{step} · {}", inst.last_line)
            };
            let line: String = line.chars().take(90).collect();
            ui.label(bright(&line).small());
            let secs = inst.elapsed().as_secs();
            ui.label(
                bright(&tr.tf("sep_elapsed", format!("{}:{:02}", secs / 60, secs % 60))).small(),
            );
            if ui.button(bright(&tr.t("sep_cancel"))).clicked() {
                inst.cancel();
            }
        } else if self.sep_convert_rx.is_some() {
            ui.label(bright(&tr.t("sep_dsd_convert")).small());
        } else if ui
            .add_enabled(
                self.sep_base_path().is_some(),
                egui::Button::new(bright(&tr.t("sep_run"))),
            )
            .clicked()
        {
            self.start_separation();
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(bright(&tr.t("sep_model")).small())
                .on_hover_text(tr.t("sep_model_tip"));
            let before = self.separator.model.clone();
            egui::ComboBox::from_id_salt("sep_model_combo")
                .selected_text(bright(&before))
                .width(148.0)
                .show_ui(ui, |ui| {
                    for (name, key) in SEP_MODELS {
                        ui.selectable_value(
                            &mut self.separator.model,
                            (*name).to_string(),
                            bright(name),
                        )
                        .on_hover_text(tr.t(key));
                    }
                    if !SEP_MODELS.iter().any(|(n, _)| *n == before) {
                        ui.selectable_value(
                            &mut self.separator.model,
                            before.clone(),
                            bright(&before),
                        );
                    }
                });
            if self.separator.model != before {
                self.mark_settings();
            }
            if ui
                .small_button(bright(&tr.t("install_repair")))
                .on_hover_text(tr.t("install_repair_tip"))
                .clicked()
            {
                self.install_dialog = true;
                self.pending_separate = false;
                self.install_gpu_avail = separate::has_nvidia();
                self.install_gpu = self.install_gpu_avail;
            }
        });

        let vocals = set.as_ref().and_then(|s| s.vocals.as_ref()).cloned();
        fold_section(
            ui,
            "sep_export",
            bright(&tr.t("sep_export_section")),
            false,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            vocals.is_some(),
                            egui::Button::new(bright(&tr.t("sep_export"))),
                        )
                        .clicked()
                    {
                        self.export_vocals();
                    }
                    if ui.button(bright(&tr.t("sep_open_cache"))).clicked() {
                        let dir = separate::cache_root();
                        let _ = std::fs::create_dir_all(&dir);
                        Self::open_path_in_os(&dir);
                    }
                });
            },
        );
        fold_section(
            ui,
            "sep_advanced",
            bright(&tr.t("sep_advanced")),
            false,
            |ui| {
                ui.label(bright(&tr.t("sep_cmd")).small());
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.separator.cmd)
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    self.mark_settings();
                }
                if ui
                    .checkbox(&mut self.separator.sidecar, bright(&tr.t("sep_sidecar")))
                    .changed()
                {
                    self.sep_stems = None;
                    self.sep_base = None;
                    self.sep_key = None;
                    self.sep_cue_index = None;
                    self.sep_cue_start = 0.0;
                    self.sep_cue_end = None;
                    self.mark_settings();
                }
                let env = separate::venv_python()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "python (PATH)".into());
                ui.label(bright(&tr.tf("sep_env", env)).small());
                let gpu = match self.sep_gpu {
                    Some(true) => tr.t("sep_gpu_on"),
                    Some(false) => tr.t("sep_gpu_off"),
                    None => tr.t("sep_gpu_check"),
                };
                ui.label(bright(&gpu).small());
            },
        );
    }
}
