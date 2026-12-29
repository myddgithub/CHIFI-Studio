//! Drawing helpers for the player: cover, spectrum, spectrogram, pitch
//! contour, staff and meters. They take only what they draw, so the panels in
//! `app.rs` stay about state and layout.

use eframe::egui;
use std::path::Path;

use crate::align::AlignFile;
use crate::score_export;
use crate::separate;
use crate::theme;

pub(super) fn draw_cover_square(
    ui: &mut egui::Ui,
    side: f32,
    tex: Option<&egui::TextureHandle>,
    no_cover: &str,
) {
    // Always reserve the full square. `Image::fit_to_exact_size` keeps the
    // texture's aspect ratio, so a wide booklet scan used to shrink the cover
    // area and push the lyrics/waveform up, leaving a large blank below.
    let cover_size = egui::vec2(side, side);
    let (rect, _) = ui.allocate_exact_size(cover_size, egui::Sense::hover());
    ui.painter().rect_filled(rect, 2.0, theme::BG_RAISED());
    if let Some(tex) = tex {
        // Keep the square slot but letterbox the artwork: scale to fit, never
        // stretch. Tall/wide covers stay in proportion and the lyrics stay put.
        let tex_size = tex.size_vec2();
        if tex_size.x > 0.0 && tex_size.y > 0.0 {
            let scale = (rect.width() / tex_size.x).min(rect.height() / tex_size.y);
            let draw_rect = egui::Rect::from_center_size(
                rect.center(),
                egui::vec2(tex_size.x * scale, tex_size.y * scale),
            );
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter()
                .image(tex.id(), draw_rect, uv, egui::Color32::WHITE);
        }
    } else {
        ui.painter()
            .rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, theme::BORDER()));
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            no_cover,
            egui::FontId::proportional(16.0),
            theme::TEXT_DIM(),
        );
    }
}

/// Fill upper-half rect with full image visible (contain): scale to fit width or
/// height, letterbox/pillarbox the rest — never crop.
pub(super) fn draw_cover_fill(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    tex: Option<&egui::TextureHandle>,
    no_cover: &str,
) {
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, theme::BG_RAISED());
    if let Some(tex) = tex {
        let tex_size = tex.size_vec2();
        if tex_size.x > 0.0 && tex_size.y > 0.0 {
            let scale = (rect.width() / tex_size.x).min(rect.height() / tex_size.y);
            let draw_w = tex_size.x * scale;
            let draw_h = tex_size.y * scale;
            let draw_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(draw_w, draw_h));
            let mut mesh = egui::Mesh::with_texture(tex.id());
            mesh.add_rect_with_uv(
                draw_rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
            ui.painter()
                .with_clip_rect(rect)
                .add(egui::Shape::mesh(mesh));
        }
    } else {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            no_cover,
            egui::FontId::proportional(16.0),
            theme::TEXT_DIM(),
        );
    }
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, theme::BORDER()));
}

/// Live 2D spectrum analyzer (frequency bars) with a log Hz axis along the bottom.
pub(super) fn draw_spectrum_bars(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    bars: &[f32],
    sample_rate: u32,
    inset_l: f32,
    ceiling_hz: Option<f32>,
) {
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 2.0, theme::BG_RAISED());
    let pad = 4.0_f32;
    let label_h = 14.0_f32;
    // Left gutter for the dB scale. `inset_l` matches the waveform/spectrogram
    // axes so all three plots start on the same vertical line.
    let axis_w = (inset_l - pad).max(6.0);
    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.left() + pad + axis_w, rect.top() + 2.0),
        egui::pos2(rect.right() - pad, rect.bottom() - label_h),
    );
    if bars.is_empty() || inner.width() < 4.0 || inner.height() < 4.0 {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Spectrum",
            egui::FontId::proportional(11.0),
            theme::TEXT_DIM(),
        );
        painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, theme::BORDER()));
        return;
    }
    let n = bars.len();
    let fft_n = crate::engine::spectrogram::live_spectrum_fft_n(sample_rate);
    let view = crate::engine::spectrogram::freq_view(
        sample_rate,
        fft_n,
        crate::engine::spectrogram::SPECTRUM_CURVE,
        ceiling_hz,
    );
    let n_show = ((view.t_cap * n as f32).round() as usize).clamp(1, n);
    let gap = 1.0_f32;
    let bar_w =
        ((inner.width() - gap * (n_show.saturating_sub(1) as f32)) / n_show as f32).max(1.0);
    for (i, &v) in bars.iter().take(n_show).enumerate() {
        let h = (v.clamp(0.0, 1.0) * inner.height()).max(1.0);
        let x = inner.left() + i as f32 * (bar_w + gap);
        let bar = egui::Rect::from_min_max(
            egui::pos2(x, inner.bottom() - h),
            egui::pos2(x + bar_w, inner.bottom()),
        );
        let (r, g, b) = crate::engine::spectrogram::mag_to_rgb(v);
        let color =
            egui::Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8);
        painter.rect_filled(bar, 0.0, color);
    }
    // Level axis in dB. The bars are normalized from -75 dB (bottom) to 0 dB
    // (top), so the ticks sit on a linear-in-dB scale.
    for db in [0.0_f32, -30.0, -60.0] {
        let t = ((db + 75.0) / 75.0).clamp(0.0, 1.0);
        let y = inner.bottom() - t * inner.height();
        painter.hline(
            inner.x_range(),
            y,
            egui::Stroke::new(1.0_f32, theme::BORDER().gamma_multiply(0.35)),
        );
        painter.text(
            egui::pos2(inner.left() - 3.0, (y - 1.0).max(inner.top() + 1.0)),
            egui::Align2::RIGHT_BOTTOM,
            format!("{db:.0}"),
            viz_axis_font(),
            theme::TEXT_DIM(),
        );
    }
    painter.text(
        egui::pos2(rect.left() + pad, inner.top() + 1.0),
        egui::Align2::LEFT_TOP,
        "dB",
        viz_axis_font(),
        theme::TEXT_DIM(),
    );
    draw_horizontal_hz_axis(
        &painter,
        inner.left(),
        inner.right(),
        rect.bottom() - 1.0,
        sample_rate,
        fft_n,
        crate::engine::spectrogram::SPECTRUM_CURVE,
        ceiling_hz,
    );
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0_f32, theme::BORDER()));
}

pub(super) fn eq_preset_key(name: &str) -> Option<&'static str> {
    match name {
        "flat" => Some("flat"),
        "bass" => Some("bass"),
        "rock" => Some("rock"),
        "vocal" => Some("vocal"),
        "classical" => Some("classical"),
        "jazz" => Some("jazz"),
        "pop" => Some("pop"),
        _ => None,
    }
}

pub(super) fn format_time(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "0:00".into();
    }
    let s = secs as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

pub(super) fn draw_channel_envelope(
    painter: &egui::Painter,
    rect: egui::Rect,
    bins: &[crate::engine::player::WaveBin],
    progress: f32,
    left_ch: bool,
) {
    let pal = theme::palette();
    let mid_y = rect.center().y;
    let half_h = rect.height() * 0.5 - 1.0;
    if bins.is_empty() {
        return;
    }
    let n = bins.len();
    let col_w = (rect.width() / n as f32).max(1.0);
    for (i, bin) in bins.iter().enumerate() {
        let (mn, mx) = if left_ch {
            (bin.l_min, bin.l_max)
        } else {
            (bin.r_min, bin.r_max)
        };
        let x = rect.left() + i as f32 * col_w;
        let y0 = mid_y - mx.clamp(-1.0, 1.0) * half_h;
        let y1 = mid_y - mn.clamp(-1.0, 1.0) * half_h;
        let played = (i as f32 + 0.5) / n as f32 <= progress;
        let col = if played {
            pal.wave_played.gamma_multiply(0.85)
        } else {
            pal.wave.gamma_multiply(0.7)
        };
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x, y0.min(y1)),
                egui::pos2(x + col_w * 0.9, y0.max(y1)),
            ),
            0.0,
            col,
        );
    }
    painter.hline(
        rect.x_range(),
        mid_y,
        egui::Stroke::new(1.0_f32, pal.border.gamma_multiply(0.55)),
    );
}

/// Colorful time–frequency spectrogram with shared playhead (synced to wave).
pub(super) fn draw_spectrogram(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    spec: &crate::engine::spectrogram::SpecGram,
    progress: f32,
    inset_l: f32,
    inset_r: f32,
    ceiling_hz: Option<f32>,
) {
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, theme::BG_PANEL());
    painter.rect_stroke(rect, 0.0, egui::Stroke::new(1.0_f32, theme::BORDER()));

    let plot = viz_time_plot(rect, inset_l, inset_r);

    if spec.cols == 0 || spec.rows == 0 || spec.data.is_empty() {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "spectrogram",
            egui::FontId::proportional(12.0),
            theme::TEXT_DIM(),
        );
    } else {
        // Upload as a texture (faster than thousands of rects).
        let w = spec.cols;
        let h = spec.rows;
        let mut pixels = vec![egui::Color32::BLACK; w * h];
        for c in 0..w {
            for r in 0..h {
                let (rr, gg, bb) = crate::engine::spectrogram::mag_to_rgb(spec.at(c, r));
                // Image row 0 is top → high frequency at top.
                let img_r = h - 1 - r;
                pixels[img_r * w + c] = egui::Color32::from_rgb(
                    (rr * 255.0) as u8,
                    (gg * 255.0) as u8,
                    (bb * 255.0) as u8,
                );
            }
        }
        let image = egui::ColorImage {
            size: [w, h],
            pixels,
        };
        // LINEAR so upscaling to the tall 2/5 panel stays smooth (avoid blocky low-res look).
        let tex = ui
            .ctx()
            .load_texture("spectrogram_heatmap", image, egui::TextureOptions::LINEAR);
        let view = crate::engine::spectrogram::freq_view(
            spec.sample_rate,
            spec.fft_n,
            crate::engine::spectrogram::SPECTROGRAM_CURVE,
            ceiling_hz,
        );
        painter.image(
            tex.id(),
            plot,
            egui::Rect::from_min_max(egui::pos2(0.0, 1.0 - view.t_cap), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }

    draw_vertical_hz_axis(
        painter,
        plot,
        rect.left() + VIZ_EDGE_PAD,
        spec.sample_rate,
        spec.fft_n,
        crate::engine::spectrogram::SPECTROGRAM_CURVE,
        ceiling_hz,
    );

    let px = plot.left() + plot.width() * progress.clamp(0.0, 1.0);
    painter.vline(
        px,
        plot.y_range(),
        egui::Stroke::new(2.0_f32, theme::TEXT_BRIGHT()),
    );
}

const KEY_BADGE_PAD_X: f32 = 5.0;
const KEY_BADGE_PAD_Y: f32 = 2.0;

/// Where the jianpu key label (`1=C`) goes: flush with the staff's right
/// edge, and above the top staff line when there is room, so the line is
/// never cut by the label and no stub of it shows past the label.
pub(super) fn key_badge_rect(
    staff: egui::Rect,
    text: egui::Vec2,
    top_line_y: f32,
    line_stroke: f32,
    line_right: f32,
) -> egui::Rect {
    let size = egui::vec2(
        text.x + KEY_BADGE_PAD_X * 2.0,
        text.y + KEY_BADGE_PAD_Y * 2.0,
    );
    // Flush with the panel, and never short of the staff line's own end.
    let right = (staff.right() - 3.0).max(line_right);
    let left = (right - size.x).max(staff.left());
    // Leave a gap above the line, counting half its stroke.
    let above = top_line_y - line_stroke * 0.5 - 2.0 - size.y;
    let top = if top_line_y.is_finite() && above >= staff.top() + 1.0 {
        above
    } else {
        staff.top() + 1.0
    };
    egui::Rect::from_min_size(egui::pos2(left, top), size)
}

/// The engine is asked for the same next track by several callers in one
/// frame (a queue edit, a mode change, the end of a page); the second request
/// only makes it log and inspect the same file again.
pub(super) const VIZ_EDGE_PAD: f32 = 1.0;
/// Gap between a scale label and the shared time plot.
pub(super) const VIZ_LABEL_GAP: f32 = 2.0;

pub(super) fn viz_axis_font() -> egui::FontId {
    egui::FontId::monospace(10.0)
}

pub(super) fn viz_text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = viz_axis_font();
    ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE)
            .rect
            .width()
    })
}

/// Shared time-plot gutters. Left fits `3500`, right fits `A7`, both flush to the panel.
pub(super) fn viz_time_insets(ui: &egui::Ui) -> (f32, f32) {
    let left = VIZ_EDGE_PAD + viz_text_width(ui, "4000") + VIZ_LABEL_GAP;
    let right = VIZ_EDGE_PAD + viz_text_width(ui, "G5") + VIZ_LABEL_GAP;
    (left.ceil(), right.ceil())
}

pub(super) fn viz_time_plot(rect: egui::Rect, inset_l: f32, inset_r: f32) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(rect.left() + inset_l, rect.top() + 1.0),
        egui::pos2(rect.right() - inset_r, rect.bottom() - 1.0),
    )
}

pub(super) fn format_hz_label(hz: f32) -> String {
    if hz >= 1000.0 {
        let k = hz / 1000.0;
        if (k - k.round()).abs() < 0.05 {
            format!("{k:.0}k")
        } else {
            format!("{k:.1}k")
        }
    } else {
        format!("{hz:.0}")
    }
}

pub(super) fn freq_marks_in(
    sample_rate: u32,
    fft_n: usize,
    curve: f32,
    ceiling_hz: Option<f32>,
) -> Vec<(f32, f32)> {
    crate::engine::spectrogram::mapped_freq_marks_limited(sample_rate, fft_n, curve, ceiling_hz)
}

/// Drop labels closer than `min_gap` pixels. The top of the range is kept,
/// so a 48 kHz or 96 kHz ceiling is not crowded out by the mark below it.
pub(super) fn spaced_freq_marks(
    marks: &[(f32, f32)],
    min_gap: f32,
    pos: impl Fn(f32) -> f32,
) -> Vec<(f32, f32)> {
    let mut kept: Vec<(f32, f32)> = Vec::new();
    for (i, &(hz, t)) in marks.iter().enumerate() {
        let is_top = i + 1 == marks.len();
        if let Some(&prev) = kept.last() {
            if (pos(t) - pos(prev.1)).abs() < min_gap {
                if is_top {
                    kept.pop();
                    kept.push((hz, t));
                }
                continue;
            }
        }
        kept.push((hz, t));
    }
    kept
}

pub(super) fn draw_vertical_hz_axis(
    painter: &egui::Painter,
    plot: egui::Rect,
    label_x: f32,
    sample_rate: u32,
    fft_n: usize,
    curve: f32,
    ceiling_hz: Option<f32>,
) {
    let marks = freq_marks_in(sample_rate, fft_n, curve, ceiling_hz);
    let placed = spaced_freq_marks(&marks, 12.0, |t| {
        let y = plot.bottom() - t * plot.height();
        y.clamp(plot.top() + 7.0, plot.bottom() - 7.0)
    });
    for (hz, t) in placed {
        let y = plot.bottom() - t * plot.height();
        let label_y = y.clamp(plot.top() + 7.0, plot.bottom() - 7.0);
        painter.hline(
            plot.x_range(),
            y,
            egui::Stroke::new(1.0_f32, theme::BORDER().gamma_multiply(0.35)),
        );
        painter.text(
            egui::pos2(label_x, label_y),
            egui::Align2::LEFT_CENTER,
            format_hz_label(hz),
            viz_axis_font(),
            theme::TEXT_DIM(),
        );
    }
}

pub(super) fn draw_horizontal_hz_axis(
    painter: &egui::Painter,
    left: f32,
    right: f32,
    baseline: f32,
    sample_rate: u32,
    fft_n: usize,
    curve: f32,
    ceiling_hz: Option<f32>,
) {
    let width = (right - left).max(1.0);
    let marks = freq_marks_in(sample_rate, fft_n, curve, ceiling_hz);
    let placed = spaced_freq_marks(&marks, 28.0, |t| left + t * width);
    for (hz, t) in placed {
        let x = left + t * width;
        painter.text(
            egui::pos2(x, baseline),
            egui::Align2::CENTER_BOTTOM,
            format_hz_label(hz),
            egui::FontId::monospace(10.0),
            theme::TEXT_DIM(),
        );
    }
}

/// Continuous F0 / melody pitch contour. Left axis is Hz, right axis is note names.
pub(super) fn draw_pitch_contour(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    contour: &crate::engine::pitch::PitchContour,
    progress: f32,
    f_min: f32,
    f_max: f32,
    inset_l: f32,
    inset_r: f32,
) {
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 0.0, theme::BG_PANEL());
    painter.rect_stroke(rect, 0.0, egui::Stroke::new(1.0_f32, theme::BORDER()));

    let f_min = f_min.clamp(30.0, 500.0);
    let f_max = f_max.clamp(500.0, 4000.0);
    let plot = viz_time_plot(rect, inset_l, inset_r);
    let y_for_hz = |hz: f32| -> f32 {
        let t = ((hz.ln() - f_min.ln()) / (f_max.ln() - f_min.ln())).clamp(0.0, 1.0);
        plot.bottom() - t * plot.height()
    };
    let place_label = |y: f32, last: f32| -> Option<f32> {
        let label_y = y.clamp(rect.top() + 7.0, rect.bottom() - 7.0);
        if last.is_finite() && (label_y - last).abs() < 11.0 {
            None
        } else {
            Some(label_y)
        }
    };

    let mut last_hz_y = f32::NAN;
    for hz in crate::engine::pitch::hz_scale_marks(f_min, f_max) {
        let y = y_for_hz(hz);
        painter.hline(
            plot.x_range(),
            y,
            egui::Stroke::new(1.0_f32, theme::BORDER().gamma_multiply(0.55)),
        );
        let Some(label_y) = place_label(y, last_hz_y) else {
            continue;
        };
        last_hz_y = label_y;
        painter.text(
            egui::pos2(rect.left() + VIZ_EDGE_PAD, label_y),
            egui::Align2::LEFT_CENTER,
            format!("{hz:.0}"),
            viz_axis_font(),
            theme::TEXT_DIM(),
        );
    }

    let mut last_note_y = f32::NAN;
    for (hz, name) in crate::engine::pitch::note_scale_marks(f_min, f_max) {
        let y = y_for_hz(hz);
        let Some(label_y) = place_label(y, last_note_y) else {
            continue;
        };
        last_note_y = label_y;
        painter.text(
            egui::pos2(rect.right() - VIZ_EDGE_PAD, label_y),
            egui::Align2::RIGHT_CENTER,
            &name,
            viz_axis_font(),
            theme::TEXT_DIM(),
        );
    }

    if contour.cols == 0 || contour.hz.is_empty() {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "pitch",
            egui::FontId::proportional(12.0),
            theme::TEXT_DIM(),
        );
    } else {
        let n = contour.cols.max(1) as f32;
        let stroke = egui::Stroke::new(2.0_f32, theme::ACCENT());
        let mut prev: Option<egui::Pos2> = None;
        for (i, &hz) in contour.hz.iter().enumerate() {
            let conf = contour.conf.get(i).copied().unwrap_or(0.0);
            if hz < f_min || hz > f_max || conf < 0.25 {
                prev = None;
                continue;
            }
            let x = plot.left() + (i as f32 + 0.5) / n * plot.width();
            let y = y_for_hz(hz);
            let p = egui::pos2(x, y);
            if let Some(q) = prev {
                painter.line_segment([q, p], stroke);
            } else {
                painter.circle_filled(p, 1.6, theme::ACCENT());
            }
            prev = Some(p);
        }
    }

    // Readout at the playhead: Hz, nearest note, cents. Makes the finer
    // 192-column contour usable at a glance.
    if contour.cols > 0 && !contour.hz.is_empty() {
        let idx = ((progress.clamp(0.0, 1.0) * contour.cols as f32) as usize).min(contour.cols - 1);
        if let (Some(&hz), Some(&conf)) = (contour.hz.get(idx), contour.conf.get(idx)) {
            if hz >= f_min && hz <= f_max && conf >= 0.25 {
                painter.text(
                    egui::pos2(plot.left() + 4.0, plot.top() + 4.0),
                    egui::Align2::LEFT_TOP,
                    pitch_readout_text(hz),
                    viz_axis_font(),
                    theme::TEXT_BRIGHT(),
                );
            }
        }
    }

    let px = plot.left() + plot.width() * progress.clamp(0.0, 1.0);
    painter.vline(
        px,
        plot.y_range(),
        egui::Stroke::new(2.0_f32, theme::TEXT_BRIGHT()),
    );
}

pub(super) fn pitch_readout_text(hz: f32) -> String {
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let nearest = midi.round();
    let cents = (midi - nearest) * 100.0;
    format!(
        "{hz:.1} Hz  {} {cents:+.0}¢",
        note_name_from_midi(nearest as i32)
    )
}

pub(super) fn note_name_from_midi(midi: i32) -> String {
    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!(
        "{}{}",
        names[midi.rem_euclid(12) as usize],
        midi.div_euclid(12) - 1
    )
}

pub(super) fn pitch_class_name(pc: u8) -> &'static str {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    NAMES[(pc % 12) as usize]
}

/// Natural note name for a staff line (diatonic step, C4 = 28).
pub(super) fn staff_line_name(step: i32) -> String {
    const LETTERS: [&str; 7] = ["C", "D", "E", "F", "G", "A", "B"];
    format!(
        "{}{}",
        LETTERS[step.rem_euclid(7) as usize],
        step.div_euclid(7)
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StaffClef {
    Treble,
    Bass,
}

/// Pick the clef whose main five lines sit nearest the middle of the staff
/// range. Low male ranges use bass clef; treble otherwise.
pub(super) fn staff_clef_for_range(min_hz: f32, max_hz: f32) -> StaffClef {
    if min_hz <= 0.0 || max_hz <= min_hz {
        return StaffClef::Treble;
    }
    let mid = (min_hz * max_hz).sqrt();
    if mid < 261.63 {
        StaffClef::Bass
    } else {
        StaffClef::Treble
    }
}

/// Left space that keeps the clef clear of the staff lines.
pub(super) fn staff_clef_inset(
    _ui: &egui::Ui,
    rect: egui::Rect,
    f_min: f32,
    f_max: f32,
    staff_min_hz: f32,
    staff_max_hz: f32,
    ledger_above: u8,
    ledger_below: u8,
    sig_count: u8,
    draw_clef: bool,
) -> f32 {
    let staff_min_hz = staff_min_hz.clamp(30.0, 4000.0);
    let staff_max_hz = staff_max_hz.clamp(30.0, 4000.0);
    let (staff_min_hz, staff_max_hz) = if staff_max_hz > staff_min_hz + 1.0 {
        (staff_min_hz, staff_max_hz)
    } else {
        (f_min.clamp(30.0, 500.0), f_max.clamp(500.0, 4000.0))
    };
    let clef = staff_clef_for_range(staff_min_hz, staff_max_hz);
    let (main_lo, main_hi) = match clef {
        StaffClef::Treble => (30, 38),
        StaffClef::Bass => (18, 26),
    };
    let above = (ledger_above as i32).clamp(0, 5);
    let below = (ledger_below as i32).clamp(0, 5);
    let step_lo = (main_lo - below * 2) as f32 - 0.8;
    let step_hi = (main_hi + above * 2) as f32 + 0.8;
    let plot_h = (rect.height() - 2.0).max(1.0);
    let step_h = plot_h / (step_hi - step_lo).max(1.0);
    let clef_px = player_clef_px(step_h);
    let glyph = match clef {
        StaffClef::Treble => "\u{1D11E}",
        StaffClef::Bass => "\u{1D122}",
    };
    let clef_w = if draw_clef {
        _ui.fonts(|fonts| {
            fonts
                .layout_no_wrap(
                    glyph.to_owned(),
                    egui::FontId::proportional(clef_px),
                    egui::Color32::WHITE,
                )
                .rect
                .width()
        })
    } else {
        0.0
    };
    let sig_w = sig_count as f32 * player_sig_px(step_h) * 0.62;
    (VIZ_EDGE_PAD + clef_w + sig_w + 6.0).ceil()
}

/// Live staff keeps the earlier compact clef so the pitch plot keeps its width.
pub(super) fn player_clef_px(step_h: f32) -> f32 {
    (step_h * 5.2).clamp(22.0, 56.0)
}

pub(super) fn player_sig_px(step_h: f32) -> f32 {
    (step_h * 1.35).clamp(9.0, 14.0)
}

/// Staff pitch band: absolute pitch against time, no rhythm notation.
/// Snapped pitch segments sit on the staff, with the raw F0 curve overlaid so
/// vibrato and intonation stay visible. The vertical window follows the voiced
/// range set by the active voice preset, so the five lines stay fixed per type
/// while using a much smaller area than the full F0 search range.
pub(super) fn draw_staff_band(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    contour: &crate::engine::pitch::PitchContour,
    progress: f32,
    f_min: f32,
    f_max: f32,
    staff_min_hz: f32,
    staff_max_hz: f32,
    show_notes: bool,
    vibrato: crate::score::VibratoStrength,
    show_jianpu: bool,
    key: Option<crate::engine::pitch::KeyEstimate>,
    inset_l: f32,
    inset_r: f32,
    saved_runs: Option<&[(usize, usize, i32, usize)]>,
    selected_note: Option<usize>,
    ledger_above: u8,
    ledger_below: u8,
    page_start: f64,
    page_secs: f64,
    align: Option<&AlignFile>,
    show_lyrics: bool,
    show_pinyin_tone: bool,
) {
    use crate::engine::pitch::{
        accidental_mark, key_signature, key_signature_steps, midi_from_hz, note_accidental,
        spelled_note_name, staff_step_in_key,
    };

    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 0.0, theme::BG_PANEL());
    painter.rect_stroke(rect, 0.0, egui::Stroke::new(1.0_f32, theme::BORDER()));

    let f_min = f_min.clamp(30.0, 500.0);
    let f_max = f_max.clamp(500.0, 4000.0);
    let staff_min_hz = staff_min_hz.clamp(30.0, 4000.0);
    let staff_max_hz = staff_max_hz.clamp(30.0, 4000.0);
    let (staff_min_hz, staff_max_hz) = if staff_max_hz > staff_min_hz + 1.0 {
        (staff_min_hz, staff_max_hz)
    } else {
        (f_min, f_max)
    };
    let labels_on = show_notes || show_jianpu;
    let jianpu_ref_pc = key.map(|k| {
        if k.minor {
            (k.tonic_pc + 3) % 12
        } else {
            k.tonic_pc
        }
    });
    let jianpu_active = show_jianpu && jianpu_ref_pc.is_some();
    let lyric_on = show_lyrics && align.is_some_and(|align| align.has_syllables());
    let phone_row = align.is_some_and(|align| align.has_english_phones());
    let lyric_h = if lyric_on {
        if show_pinyin_tone || phone_row {
            28.0
        } else {
            18.0
        }
    } else {
        0.0
    };
    let staff_rect = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(
            rect.right(),
            (rect.bottom() - lyric_h).max(rect.top() + 24.0),
        ),
    );
    let plot = viz_time_plot(staff_rect, inset_l, inset_r);
    let n = contour.cols.max(1);
    let cols = contour.cols.min(contour.hz.len());
    let voiced_hz = |i: usize| -> Option<f32> {
        if i >= cols {
            return None;
        }
        let hz = contour.hz[i];
        let conf = contour.conf.get(i).copied().unwrap_or(0.0);
        (hz > 0.0 && hz >= f_min && hz <= f_max && conf >= 0.25).then_some(hz)
    };

    // Five solid lines for the clef, plus separate dashed ledger counts above
    // and below. The window follows those lines, not the whole voice range.
    let clef = staff_clef_for_range(staff_min_hz, staff_max_hz);
    let (main_lo, main_hi) = match clef {
        StaffClef::Treble => (30, 38), // E4–F5
        StaffClef::Bass => (18, 26),   // G2–A3
    };
    let above = (ledger_above as i32).clamp(0, 5);
    let below = (ledger_below as i32).clamp(0, 5);
    let step_lo = (main_lo - below * 2) as f32 - 0.8;
    let step_hi = (main_hi + above * 2) as f32 + 0.8;
    let y_for_step =
        |step: f32| -> f32 { plot.top() + (step_hi - step) / (step_hi - step_lo) * plot.height() };
    let step_h = plot.height() / (step_hi - step_lo).max(1.0);
    let sig_on_staff = key
        .map(|k| key_signature(k.tonic_pc, k.minor).count > 0)
        .unwrap_or(false);
    // Lines run under the clef and key signature, as on a written staff.
    let staff_left = if labels_on || sig_on_staff {
        rect.left() + VIZ_EDGE_PAD
    } else {
        plot.left()
    };

    // Full staff grid over the fixed pitch range: the five main lines for the
    // selected clef are solid and heavier; every further line above/below is
    // dashed and still carries its note name, so notes outside the five main
    // lines keep an absolute pitch reference.
    let first_line = step_lo.ceil() as i32;
    let last_line = step_hi.floor() as i32;
    let mut last_label_y = f32::NAN;
    for step in first_line..=last_line {
        if step.rem_euclid(2) != 0 {
            continue;
        }
        let y = y_for_step(step as f32);
        if y < plot.top() - 0.5 || y > plot.bottom() + 0.5 {
            continue;
        }
        if (main_lo..=main_hi).contains(&step) {
            painter.hline(
                staff_left..=plot.right(),
                y,
                egui::Stroke::new(1.8_f32, theme::TEXT_DIM().gamma_multiply(0.75)),
            );
        } else {
            painter.extend(egui::Shape::dashed_line(
                &[egui::pos2(staff_left, y), egui::pos2(plot.right(), y)],
                egui::Stroke::new(1.2_f32, theme::TEXT_DIM().gamma_multiply(0.5)),
                6.0,
                4.0,
            ));
        }
        if !labels_on {
            if last_label_y.is_finite() && (y - last_label_y).abs() < 10.0 {
                continue;
            }
            last_label_y = y;
            painter.text(
                egui::pos2(rect.left() + VIZ_EDGE_PAD, y),
                egui::Align2::LEFT_CENTER,
                staff_line_name(step),
                viz_axis_font(),
                theme::TEXT_DIM(),
            );
        }
    }

    let clef_px = player_clef_px(step_h);
    if labels_on {
        let glyph = match clef {
            StaffClef::Treble => "\u{1D11E}", // 𝄞
            StaffClef::Bass => "\u{1D122}",   // 𝄢
        };
        let clef_draw = score_export::clef_layout(matches!(clef, StaffClef::Bass), step_h, main_lo);
        let staff_y = y_for_step(clef_draw.anchor_step);
        let galley = ui.fonts(|fonts| {
            fonts.layout_no_wrap(
                glyph.to_owned(),
                egui::FontId::proportional(clef_px),
                egui::Color32::WHITE,
            )
        });
        let baseline = galley
            .rows
            .first()
            .and_then(|row| row.glyphs.first())
            .map(|glyph| glyph.pos.y)
            .unwrap_or(galley.rect.height() * 0.5);
        let anchor_from_top = baseline - clef_draw.center_em * clef_px;
        painter.text(
            egui::pos2(
                rect.left() + VIZ_EDGE_PAD,
                staff_y + galley.rect.height() * 0.5 - anchor_from_top,
            ),
            egui::Align2::LEFT_CENTER,
            glyph,
            egui::FontId::proportional(clef_px),
            theme::TEXT_BRIGHT(),
        );
    }

    if let Some(k) = key {
        let sig = key_signature(k.tonic_pc, k.minor);
        let marks = key_signature_steps(sig, matches!(clef, StaffClef::Bass));
        if !marks.is_empty() {
            let size = player_sig_px(step_h);
            let acc_step = size * 0.62;
            let start_x = if labels_on {
                rect.left() + VIZ_EDGE_PAD + clef_px * 0.55 + 2.0
            } else {
                plot.left() - marks.len() as f32 * acc_step - 2.0
            };
            for (i, (step, alter)) in marks.iter().enumerate() {
                painter.text(
                    egui::pos2(start_x + i as f32 * acc_step, y_for_step(*step as f32)),
                    egui::Align2::LEFT_CENTER,
                    accidental_mark(*alter),
                    egui::FontId::proportional(size),
                    theme::TEXT_BRIGHT(),
                );
            }
        }
    }

    if contour.cols == 0 || contour.hz.is_empty() {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            "staff",
            egui::FontId::proportional(12.0),
            theme::TEXT_DIM(),
        );
    } else {
        // Quantize each frame to a semitone, but only switch after the new
        // note has held for a few frames; vibrato that crosses a boundary
        // must not produce a string of semitone flicker. With "natural
        // vibrato" enabled, smooth over a longer centered window and require a
        // wider deadband + more confirmation frames before switching notes.
        let frame_midi: Vec<Option<f32>> =
            (0..cols).map(|i| voiced_hz(i).map(midi_from_hz)).collect();
        let mut runs: Vec<(usize, usize, i32, Option<usize>)> =
            crate::score::note_runs(&frame_midi, vibrato)
                .into_iter()
                .map(|(start, end, note)| (start, end, note, None))
                .collect();
        if let Some(saved) = saved_runs {
            runs = saved
                .iter()
                .map(|&(start, end, note, index)| (start, end, note, Some(index)))
                .collect();
        }

        let acc = theme::ACCENT();
        let fill = egui::Color32::from_rgba_unmultiplied(acc.r(), acc.g(), acc.b(), 245);
        let band_h = (step_h * 0.78).clamp(2.5, 9.0);
        let label_font = egui::FontId::monospace(12.5);
        let label_h = 16.0_f32;
        let label_bg = egui::Color32::from_rgba_unmultiplied(
            theme::BG_PANEL().r(),
            theme::BG_PANEL().g(),
            theme::BG_PANEL().b(),
            225,
        );
        let mut last_label_x = [f32::NEG_INFINITY; 2];
        for (start, end, note, index) in runs
            .iter()
            .filter(|r| r.1 > r.0 && (saved_runs.is_some() || r.1 - r.0 >= 2))
        {
            let step = staff_step_in_key(*note as f32, key);
            let y = y_for_step(step);
            if y < plot.top() - 1.0 || y > plot.bottom() + 1.0 {
                continue;
            }
            let x0 = plot.left() + (*start as f32 / n as f32) * plot.width();
            let x1 = plot.left() + (*end as f32 / n as f32) * plot.width();
            let band = egui::Rect::from_min_max(
                egui::pos2(x0, y - band_h * 0.5),
                egui::pos2((x1 - 0.5).max(x0 + 1.0), y + band_h * 0.5),
            );
            painter.rect_filled(band, band_h * 0.5, fill);
            if index.is_some() && *index == selected_note {
                painter.rect_stroke(
                    band.expand(1.5),
                    band_h * 0.5,
                    egui::Stroke::new(1.6_f32, theme::TEXT_BRIGHT()),
                );
            }
            if labels_on {
                let name = if jianpu_active {
                    crate::engine::pitch::jianpu_degree(*note, key)
                } else {
                    spelled_note_name(*note, key)
                };
                let label_w = name.chars().count() as f32 * 7.6 + 6.0;
                let above_y = y - band_h * 0.5 - 2.0 - label_h;
                let below_y = y + band_h * 0.5 + 2.0;
                let can_above = above_y >= plot.top() + 1.0;
                let can_below = below_y + label_h <= plot.bottom() - 1.0;
                let mut lane = if can_above || !can_below {
                    0usize
                } else {
                    1usize
                };
                if x0 < last_label_x[lane] + 2.0 {
                    let other = 1 - lane;
                    let other_ok = if other == 0 { can_above } else { can_below };
                    if other_ok && x0 >= last_label_x[other] + 2.0 {
                        lane = other;
                    }
                }
                let label_x = x0.min(plot.right() - label_w).max(plot.left());
                let label_y = if lane == 0 { above_y } else { below_y };
                last_label_x[lane] = label_x + label_w;
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(label_x, label_y),
                        egui::vec2(label_w, label_h),
                    ),
                    2.0,
                    label_bg,
                );
                painter.text(
                    egui::pos2(label_x + 3.0, label_y + label_h * 0.5),
                    egui::Align2::LEFT_CENTER,
                    name,
                    label_font.clone(),
                    theme::TEXT_BRIGHT(),
                );
            } else if let Some(alter) = note_accidental(*note, key) {
                painter.text(
                    egui::pos2(x0 - 2.0, y),
                    egui::Align2::RIGHT_CENTER,
                    accidental_mark(alter),
                    egui::FontId::proportional((band_h * 1.35).clamp(7.0, 11.0)),
                    theme::TEXT_DIM(),
                );
            }
        }

        // Raw F0 over the snapped segments.
        let stroke = egui::Stroke::new(
            1.3_f32,
            egui::Color32::from_rgba_unmultiplied(acc.r(), acc.g(), acc.b(), 165),
        );
        let mut prev: Option<egui::Pos2> = None;
        for i in 0..cols {
            let Some(hz) = voiced_hz(i) else {
                prev = None;
                continue;
            };
            let step = staff_step_in_key(midi_from_hz(hz), key);
            let y = y_for_step(step);
            if y < plot.top() || y > plot.bottom() {
                prev = None;
                continue;
            }
            let x = plot.left() + (i as f32 + 0.5) / n as f32 * plot.width();
            let p = egui::pos2(x, y);
            if let Some(q) = prev {
                painter.line_segment([q, p], stroke);
            }
            prev = Some(p);
        }

        // Straightened note bars sit on top of the raw F0 curve and stay dark
        // enough to read against it.
        let bar = egui::Color32::from_rgba_unmultiplied(
            acc.r().saturating_sub(30),
            acc.g().saturating_sub(30),
            acc.b().saturating_sub(20),
            250,
        );
        for (start, end, note, _) in runs
            .iter()
            .filter(|r| r.1 > r.0 && (saved_runs.is_some() || r.1 - r.0 >= 2))
        {
            let step = staff_step_in_key(*note as f32, key);
            let y = y_for_step(step);
            if y < plot.top() - 1.0 || y > plot.bottom() + 1.0 {
                continue;
            }
            let x0 = plot.left() + (*start as f32 / n as f32) * plot.width();
            let x1 = plot.left() + (*end as f32 / n as f32) * plot.width();
            let band = egui::Rect::from_min_max(
                egui::pos2(x0, y - band_h * 0.55),
                egui::pos2((x1 - 0.5).max(x0 + 1.0), y + band_h * 0.55),
            );
            painter.rect_filled(band, 1.0, bar);
        }

        // Readout at the playhead, same wording as the pitch plot.
        let idx = ((progress.clamp(0.0, 1.0) * contour.cols as f32) as usize).min(contour.cols - 1);
        if let Some(hz) = voiced_hz(idx) {
            painter.text(
                egui::pos2(plot.left() + 4.0, plot.top() + 4.0),
                egui::Align2::LEFT_TOP,
                pitch_readout_text(hz),
                viz_axis_font(),
                theme::TEXT_BRIGHT(),
            );
        }
    }

    let px = plot.left() + plot.width() * progress.clamp(0.0, 1.0);
    painter.vline(
        px,
        plot.y_range(),
        egui::Stroke::new(2.0_f32, theme::TEXT_BRIGHT()),
    );

    if show_jianpu {
        let key_text = match key {
            Some(k) => {
                let name = crate::engine::pitch::tonic_name(k.tonic_pc, k.minor);
                if k.minor {
                    format!("6={name}")
                } else {
                    format!("1={name}")
                }
            }
            None => "1=?".to_string(),
        };
        // Drawn last: top-right corner of the staff, above the highest line. The label
        // used to sit on the top line, a few pixels short of the right edge,
        // and the uncovered end of that line showed as a short dash.
        let font = egui::FontId::monospace(13.0);
        let galley = ui.fonts(|fonts| {
            fonts.layout_no_wrap(key_text.clone(), font.clone(), egui::Color32::WHITE)
        });
        let top_line = (first_line..=last_line)
            .filter(|step| step.rem_euclid(2) == 0)
            .map(|step| y_for_step(step as f32))
            .filter(|y| *y >= plot.top() - 0.5 && *y <= plot.bottom() + 0.5)
            .fold(f32::INFINITY, f32::min);
        let badge = key_badge_rect(staff_rect, galley.rect.size(), top_line, 1.8, plot.right());
        painter.rect_filled(badge, 2.0, theme::BG_PANEL());
        painter.text(
            egui::pos2(badge.right() - KEY_BADGE_PAD_X, badge.center().y),
            egui::Align2::RIGHT_CENTER,
            key_text,
            font,
            theme::TEXT_BRIGHT(),
        );
    }

    if lyric_on {
        if let Some(align) = align {
            let second_row = show_pinyin_tone || phone_row;
            let lyric_y = rect.bottom() - if second_row { 18.0 } else { 10.0 };
            let page_end = page_start + page_secs.max(0.05);
            let mut last_lyric_right = f32::NEG_INFINITY;
            for syllable in &align.syllables {
                let (start, end) = align.syllable_time(syllable);
                if end < page_start || start >= page_end {
                    continue;
                }
                let mut x = plot.left()
                    + ((start - page_start) / page_secs.max(0.05)) as f32 * plot.width();
                let x_end = plot.left()
                    + ((end.min(page_end) - page_start) / page_secs.max(0.05)) as f32
                        * plot.width();
                let glyph_w = ui.fonts(|fonts| {
                    fonts
                        .layout_no_wrap(
                            syllable.text.clone(),
                            egui::FontId::proportional(13.0),
                            egui::Color32::WHITE,
                        )
                        .rect
                        .width()
                });
                if start >= page_start {
                    if x < last_lyric_right + 1.0 {
                        x = last_lyric_right + 1.0;
                    }
                    last_lyric_right = x + glyph_w;
                    painter.text(
                        egui::pos2(x, lyric_y),
                        egui::Align2::LEFT_CENTER,
                        &syllable.text,
                        egui::FontId::proportional(13.0),
                        theme::TEXT_BRIGHT(),
                    );
                }
                let hold_end = (x_end - 8.0).min(plot.right());
                if start >= page_start && end - start >= 0.55 && hold_end > x + glyph_w + 2.0 {
                    painter.hline(
                        (x + glyph_w)..=hold_end,
                        lyric_y,
                        egui::Stroke::new(1.0_f32, theme::TEXT_DIM()),
                    );
                }
                if show_pinyin_tone && syllable.shows_pinyin() {
                    painter.text(
                        egui::pos2(x, rect.bottom() - 6.0),
                        egui::Align2::LEFT_CENTER,
                        syllable.pinyin_tone(),
                        egui::FontId::proportional(10.0),
                        theme::TEXT_DIM(),
                    );
                }
            }
            if phone_row {
                let mut last_phone_right = f32::NEG_INFINITY;
                for syllable in &align.syllables {
                    if syllable.shows_pinyin() {
                        continue;
                    }
                    for phone in &syllable.phones {
                        let label = phone.label.trim();
                        if label.is_empty() {
                            continue;
                        }
                        let (start, end) = align.phone_time(phone);
                        if end < page_start || start >= page_end || start < page_start {
                            continue;
                        }
                        let mut x = plot.left()
                            + ((start - page_start) / page_secs.max(0.05)) as f32 * plot.width();
                        let phone_w = ui.fonts(|fonts| {
                            fonts
                                .layout_no_wrap(
                                    label.to_owned(),
                                    egui::FontId::proportional(10.0),
                                    egui::Color32::WHITE,
                                )
                                .rect
                                .width()
                        });
                        if x < last_phone_right + 1.0 {
                            x = last_phone_right + 1.0;
                        }
                        last_phone_right = x + phone_w;
                        painter.text(
                            egui::pos2(x, rect.bottom() - 6.0),
                            egui::Align2::LEFT_CENTER,
                            label,
                            egui::FontId::proportional(10.0),
                            theme::TEXT_DIM(),
                        );
                    }
                }
            }
        }
    }
}

/// Dual-channel waveform envelope: top = L, bottom = R, with shared playhead.
pub(super) fn draw_waveform_stereo(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    bins: &[crate::engine::player::WaveBin],
    progress: f32,
    inset_l: f32,
    inset_r: f32,
) {
    // Clip so R lane cannot be painted under / over the next panel.
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 0.0, theme::BG_PANEL());
    painter.rect_stroke(rect, 0.0, egui::Stroke::new(1.0_f32, theme::BORDER()));

    let gap = 2.0_f32;
    let half = ((rect.height() - gap) * 0.5).floor().max(1.0);
    let plot_left = rect.left() + inset_l;
    let plot_right = rect.right() - inset_r;
    let l_rect = egui::Rect::from_min_max(
        egui::pos2(plot_left, rect.top()),
        egui::pos2(plot_right, rect.top() + half),
    );
    let r_rect = egui::Rect::from_min_max(
        egui::pos2(plot_left, rect.top() + half + gap),
        egui::pos2(plot_right, rect.top() + half + gap + half),
    );

    painter.text(
        egui::pos2(rect.left() + VIZ_EDGE_PAD, l_rect.center().y),
        egui::Align2::LEFT_CENTER,
        "L",
        egui::FontId::proportional(10.0),
        theme::TEXT_BRIGHT(),
    );
    painter.text(
        egui::pos2(rect.left() + VIZ_EDGE_PAD, r_rect.center().y),
        egui::Align2::LEFT_CENTER,
        "R",
        egui::FontId::proportional(10.0),
        theme::TEXT_BRIGHT(),
    );

    if bins.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "—",
            egui::FontId::proportional(12.0),
            theme::palette().text_dim,
        );
    } else {
        draw_channel_envelope(&painter, l_rect, bins, progress, true);
        draw_channel_envelope(&painter, r_rect, bins, progress, false);
    }

    painter.hline(
        rect.x_range(),
        rect.top() + half + gap * 0.5,
        egui::Stroke::new(1.0_f32, theme::BORDER()),
    );

    let px = plot_left + (plot_right - plot_left) * progress.clamp(0.0, 1.0);
    painter.vline(
        px,
        rect.y_range(),
        egui::Stroke::new(2.0_f32, theme::TEXT_BRIGHT()),
    );
}

/// Stacked L/R energy bars (top = L, bottom = R), fill left → right.
pub(super) fn draw_vu_stacked(ui: &mut egui::Ui, rect: egui::Rect, peak_l: f32, peak_r: f32) {
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 1.0, theme::BG_PANEL());
    painter.rect_stroke(rect, 1.0, egui::Stroke::new(1.0_f32, theme::BORDER()));

    let gap = 2.0_f32;
    // Both lanes use the same height and must fit entirely inside `rect`.
    let bar_h = ((rect.height() - gap) * 0.5).floor().max(4.0);
    let l = peak_l.clamp(0.0, 1.0);
    let r = peak_r.clamp(0.0, 1.0);
    let label_w = 12.0_f32;
    let fill_left = rect.left() + label_w;
    let fill_w = (rect.width() - label_w - 4.0).max(1.0);

    let l_top = rect.top();
    let r_top = rect.top() + bar_h + gap;
    painter.text(
        egui::pos2(rect.left() + 2.0, l_top + bar_h * 0.5),
        egui::Align2::LEFT_CENTER,
        "L",
        egui::FontId::proportional(9.0),
        theme::TEXT_BRIGHT(),
    );
    painter.text(
        egui::pos2(rect.left() + 2.0, r_top + bar_h * 0.5),
        egui::Align2::LEFT_CENTER,
        "R",
        egui::FontId::proportional(9.0),
        theme::TEXT_BRIGHT(),
    );
    painter.rect_filled(
        egui::Rect::from_min_size(egui::pos2(fill_left, l_top), egui::vec2(fill_w * l, bar_h)),
        0.0,
        vu_color(l),
    );
    painter.rect_filled(
        egui::Rect::from_min_size(egui::pos2(fill_left, r_top), egui::vec2(fill_w * r, bar_h)),
        0.0,
        vu_color(r),
    );
}

pub(super) fn vu_color(p: f32) -> egui::Color32 {
    if p > 0.9 {
        egui::Color32::from_rgb(220, 90, 70)
    } else if p > 0.7 {
        egui::Color32::from_rgb(220, 180, 70)
    } else {
        theme::ACCENT()
    }
}

#[allow(dead_code)]
pub(super) fn shorten(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let t: String = s.chars().take(n.saturating_sub(1)).collect();
        format!("{t}…")
    }
}

pub(super) fn paths_eq(a: &Path, b: &Path) -> bool {
    a == b
        || a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
}

/// Lay out panel contents in a detached child so oversized content cannot
/// grow the panel. egui clips a panel to its fixed size but still reserves the
/// grown size, which leaves an unpainted strip beside it.
fn contained_panel_contents<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let bounds = ui.max_rect();
    let mut content = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("fixed_panel_contents")
            .max_rect(bounds)
            .layout(*ui.layout()),
    );
    let inner = add_contents(&mut content);
    ui.expand_to_include_rect(bounds);
    inner
}

pub(super) trait FixedPanel {
    fn show_fixed<R>(
        self,
        ctx: &egui::Context,
        add_contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::InnerResponse<R>;
}

impl FixedPanel for egui::SidePanel {
    fn show_fixed<R>(
        self,
        ctx: &egui::Context,
        add_contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::InnerResponse<R> {
        self.show(ctx, |ui| contained_panel_contents(ui, add_contents))
    }
}

impl FixedPanel for egui::TopBottomPanel {
    fn show_fixed<R>(
        self,
        ctx: &egui::Context,
        add_contents: impl FnOnce(&mut egui::Ui) -> R,
    ) -> egui::InnerResponse<R> {
        self.show(ctx, |ui| contained_panel_contents(ui, add_contents))
    }
}

/// A selectable label that ends in an ellipsis when it does not fit, and
/// shows the full text on hover.
pub(super) fn truncated_selectable_label(
    ui: &mut egui::Ui,
    selected: bool,
    text: egui::RichText,
) -> egui::Response {
    let full = text.text().to_owned();
    let padding = ui.spacing().button_padding.x * 2.0;
    let width = (ui.available_width() - padding).max(0.0);
    let galley = egui::WidgetText::from(text).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        width,
        egui::TextStyle::Button,
    );
    let elided = galley.elided;
    let resp = ui.selectable_label(selected, galley);
    if elided {
        resp.on_hover_text(full)
    } else {
        resp
    }
}

/// True when laying out `text` at `size` would exceed `max_w` (playlist cell clip).
pub(super) fn text_wider_than(ui: &egui::Ui, text: &str, size: f32, max_w: f32) -> bool {
    if max_w <= 1.0 || text.is_empty() {
        return false;
    }
    let font = egui::FontId::proportional(size);
    let w = ui.fonts(|f| {
        f.layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE)
            .size()
            .x
    });
    w > max_w
}

/// True when `ancestor` is a strict parent path of `descendant` (not equal).
pub(super) fn path_is_strict_ancestor(ancestor: &Path, descendant: &Path) -> bool {
    if paths_eq(ancestor, descendant) {
        return false;
    }
    if descendant.starts_with(ancestor) {
        return true;
    }
    // Windows / mixed-case paths: compare lowercase string forms with separator boundary.
    let a = ancestor.to_string_lossy().to_ascii_lowercase();
    let d = descendant.to_string_lossy().to_ascii_lowercase();
    if !d.starts_with(a.as_str()) {
        return false;
    }
    d.as_bytes()
        .get(a.len())
        .is_some_and(|&c| c == b'\\' || c == b'/')
}

pub(super) fn resize_color_image(img: &egui::ColorImage, max_side: usize) -> egui::ColorImage {
    let w = img.width();
    let h = img.height();
    let scale = (max_side as f32 / w.max(h) as f32).min(1.0);
    if scale >= 0.999 {
        return img.clone();
    }
    let nw = ((w as f32) * scale).round().max(1.0) as usize;
    let nh = ((h as f32) * scale).round().max(1.0) as usize;
    let mut out = vec![egui::Color32::TRANSPARENT; nw * nh];
    for y in 0..nh {
        for x in 0..nw {
            let sx = x * w / nw;
            let sy = y * h / nh;
            out[y * nw + x] = img.pixels[sy * w + sx];
        }
    }
    egui::ColorImage {
        size: [nw, nh],
        pixels: out,
    }
}

/// Decode the instrumental, apply the current semitone shift, and write a WAV.
pub(super) fn write_shifted_instrumental(
    src: &Path,
    dest: &Path,
    semitones: i32,
) -> Result<(), String> {
    let sr = crate::engine::decoder::probe_info(src)
        .map(|info| info.sample_rate)
        .filter(|rate| *rate > 0)
        .unwrap_or(44_100);
    let decoded = crate::engine::decoder::decode_file(src, sr).map_err(|e| format!("{e:#}"))?;
    let shifted = crate::engine::pitchshift::render_offline(&decoded.samples, semitones);
    separate::write_wav_pcm24(dest, &shifted, decoded.sample_rate)
}

#[cfg(test)]
mod key_badge_tests {
    use super::{key_badge_rect, truncated_selectable_label, FixedPanel};

    fn staff() -> egui::Rect {
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(400.0, 160.0))
    }

    #[test]
    fn key_sits_in_the_corner_and_covers_the_line_end() {
        let text = egui::vec2(32.0, 13.0);
        // No room above the line: the badge stays at the top and must reach
        // the line's right end, so no stub shows past it.
        let badge = key_badge_rect(staff(), text, 8.0, 1.8, 380.0);
        assert!((badge.right() - 397.0).abs() < 0.01);
        assert!(badge.right() >= 380.0);
        assert!(badge.left() < 380.0);
        assert!(badge.top() <= 8.0 && badge.bottom() >= 8.0);
    }

    #[test]
    fn key_lifts_above_the_top_line_when_there_is_room() {
        let text = egui::vec2(32.0, 13.0);
        let badge = key_badge_rect(staff(), text, 40.0, 1.8, 380.0);
        assert!(badge.bottom() < 40.0 - 0.9);
        assert!((badge.right() - 397.0).abs() < 0.01);
    }

    #[test]
    fn oversized_side_panel_content_leaves_no_gap() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            ..Default::default()
        };
        let long = "Nat King Cole - 1962 - The Christmas Song ".repeat(6);
        let _ = ctx.run(input, |ctx| {
            let left = egui::SidePanel::left("lib")
                .exact_width(300.0)
                .resizable(false)
                .show_fixed(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let _ = ui.selectable_label(true, long.as_str());
                    });
                });
            assert!((left.response.rect.width() - 300.0).abs() < 0.5);
            assert!((ctx.available_rect().left() - 300.0).abs() < 0.5);

            let right = egui::SidePanel::right("right")
                .exact_width(300.0)
                .resizable(false)
                .show_fixed(ctx, |ui| {
                    let chip = ui
                        .horizontal(|ui| {
                            truncated_selectable_label(ui, true, egui::RichText::new(&long))
                        })
                        .inner;
                    assert!(chip.rect.right() <= ui.max_rect().right() + 0.5);
                });
            assert!((right.response.rect.width() - 300.0).abs() < 0.5);
            assert!((ctx.available_rect().width() - 300.0).abs() < 0.5);
        });
    }
}
