//! Load a CJK-capable system font so Chinese titles are not tofu boxes (□□).
//!
//! Heavy work (reading multi‑MB TTC/TTF) is done off the UI thread so the window
//! can appear immediately. Prefer smaller fonts first — Microsoft YaHei TTC is
//! ~17 MB and, combined with Defender scanning, can stall startup for a minute+.
//!
//! On modern macOS, PingFang moved out of `/System/Library/Fonts/` (and
//! `PingFangUI.ttc` uses a private `hvgl` format egui cannot parse). Prefer
//! always-present faces such as STHeiti / Songti / Hiragino Sans GB, and allow
//! larger files than the old Windows-oriented 10–12 MB caps.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};
use std::fs;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::OnceLock;
use std::thread;
use std::time::Instant;

use crate::typography::{TextArea, TypographySettings, DEFAULT_FONT};

pub type FontLoadRx = mpsc::Receiver<FontLoadResult>;

pub struct FontLoadResult {
    pub bytes: Vec<u8>,
    pub name: String,
    pub index: u32,
    pub path: PathBuf,
    /// Optional system font with musical symbols (treble/bass clefs).
    pub music: Option<(String, Vec<u8>)>,
}

/// Start reading a CJK font in the background. Apply with [`apply_cjk_font`] on the UI thread.
pub fn start_cjk_font_load() -> FontLoadRx {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("cjk-font-load".into())
        .spawn(move || {
            let t0 = Instant::now();
            match load_cjk_font_bytes() {
                Some((bytes, name, index, path)) => {
                    let read_ms = t0.elapsed().as_millis();
                    let music = load_music_font_bytes();
                    eprintln!(
                        "CJK font read {} in {read_ms} ms ({} bytes, face {index})",
                        path.display(),
                        bytes.len()
                    );
                    let _ = tx.send(FontLoadResult {
                        bytes,
                        name,
                        index,
                        path,
                        music,
                    });
                }
                None => {
                    eprintln!(
                        "warning: no CJK system font found after {} ms; Chinese may show as □",
                        t0.elapsed().as_millis()
                    );
                }
            }
        })
        .expect("spawn cjk-font-load");
    rx
}

/// A system font that can be chosen for a reading area.
#[derive(Clone, Debug)]
pub struct AreaFontOption {
    pub id: &'static str,
    pub label: &'static str,
    pub path: PathBuf,
    pub index: u32,
}

static AREA_FONT_OPTIONS: OnceLock<Vec<AreaFontOption>> = OnceLock::new();

/// Fonts present on this machine that the settings page can offer.
pub fn area_font_options() -> &'static [AreaFontOption] {
    AREA_FONT_OPTIONS.get_or_init(discover_area_font_options)
}

fn discover_area_font_options() -> Vec<AreaFontOption> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let dir = PathBuf::from(windir).join("Fonts");
        let list: [(&'static str, &'static str, &'static str); 7] = [
            ("simhei", "黑体 SimHei", "simhei.ttf"),
            ("dengxian", "等线 DengXian", "Deng.ttf"),
            ("microsoft_yahei", "微软雅黑 Microsoft YaHei", "msyh.ttc"),
            ("simsun", "宋体 SimSun", "simsun.ttc"),
            ("simkai", "楷体 KaiTi", "simkai.ttf"),
            ("simfang", "仿宋 FangSong", "simfang.ttf"),
            (
                "noto_sans_sc",
                "思源黑体 Noto Sans SC",
                "NotoSansSC-Regular.otf",
            ),
        ];
        for (id, label, file) in list {
            let path = dir.join(file);
            if path.is_file() {
                out.push(AreaFontOption {
                    id,
                    label,
                    path,
                    index: 0,
                });
            }
        }
        let source_han = dir.join("SourceHanSansSC-Regular.otf");
        if source_han.is_file() {
            out.push(AreaFontOption {
                id: "source_han_sans",
                label: "思源黑体 Source Han Sans",
                path: source_han,
                index: 0,
            });
        }
    }
    #[cfg(target_os = "macos")]
    {
        let list: [(&'static str, &'static str, &'static str); 5] = [
            (
                "stheiti_medium",
                "华文黑体 STHeiti",
                "/System/Library/Fonts/STHeiti Medium.ttc",
            ),
            (
                "hiragino_sans_gb",
                "冬青黑体 Hiragino Sans GB",
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
            ),
            (
                "songti_sc",
                "宋体 Songti",
                "/System/Library/Fonts/Supplemental/Songti.ttc",
            ),
            (
                "kaiti_sc",
                "楷体 Kaiti",
                "/System/Library/Fonts/Supplemental/Kaiti.ttc",
            ),
            (
                "arial_unicode",
                "Arial Unicode",
                "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            ),
        ];
        for (id, label, file) in list {
            let path = PathBuf::from(file);
            if path.is_file() {
                out.push(AreaFontOption {
                    id,
                    label,
                    path,
                    index: 0,
                });
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let list: [(&'static str, &'static str, &'static str); 4] = [
            (
                "noto_cjk",
                "Noto Sans CJK",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            ),
            (
                "wqy_microhei",
                "文泉驿微米黑 WenQuanYi Micro Hei",
                "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            ),
            (
                "arphic_uming",
                "AR PL UMing",
                "/usr/share/fonts/truetype/arphic/uming.ttc",
            ),
            (
                "droid_fallback",
                "Droid Sans Fallback",
                "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
            ),
        ];
        for (id, label, file) in list {
            let path = PathBuf::from(file);
            if path.is_file() {
                out.push(AreaFontOption {
                    id,
                    label,
                    path,
                    index: 0,
                });
            }
        }
    }
    out
}

/// Font family used by a reading area. The default keeps the original
/// proportional family so the previous look is unchanged.
pub fn choice_family(choice: &str) -> FontFamily {
    let choice = choice.trim();
    if choice.is_empty() || choice == DEFAULT_FONT {
        FontFamily::Proportional
    } else {
        FontFamily::Name(format!("chifi-{choice}").into())
    }
}

/// Family that is safe to draw with on this pass.
///
/// [`egui::Context::set_fonts`] only takes effect at the start of the next
/// pass. Asking egui for a named family that is not bound yet panics, and
/// the release build abort that follows looks like the window closing.
pub fn ready_family(ctx: &egui::Context, choice: &str) -> FontFamily {
    let family = choice_family(choice);
    if matches!(family, FontFamily::Proportional | FontFamily::Monospace) {
        return family;
    }
    let bound = ctx.fonts(|fonts| fonts.families().contains(&family));
    if bound {
        family
    } else {
        FontFamily::Proportional
    }
}

/// Give every text style of this UI the chosen area font.
pub fn scope_area_font(ui: &mut egui::Ui, choice: &str) {
    let family = ready_family(ui.ctx(), choice);
    for font in ui.style_mut().text_styles.values_mut() {
        font.family = family.clone();
    }
}

fn add_custom_families(
    fonts: &mut FontDefinitions,
    typography: &TypographySettings,
    fallback: &[String],
    base_name: Option<&str>,
) {
    let options = area_font_options();
    for area in TextArea::ALL {
        let choice = typography.font(area).trim();
        if choice.is_empty() || choice == DEFAULT_FONT {
            continue;
        }
        let family = FontFamily::Name(format!("chifi-{choice}").into());
        if fonts.families.contains_key(&family) {
            continue;
        }
        let mut names = fallback.to_vec();
        // The loaded CJK font is already first in the fallback list; using it
        // again as an area font must not add a duplicate.
        if base_name != Some(choice) {
            if let Some(option) = options.iter().find(|option| option.id == choice) {
                let key = format!("chifi-font-{}", option.id);
                if !fonts.font_data.contains_key(&key) {
                    if let Ok(bytes) = fs::read(&option.path) {
                        if bytes.len() > 1024 {
                            let mut data = FontData::from_owned(bytes);
                            data.index = option.index;
                            fonts.font_data.insert(key.clone(), data);
                        }
                    }
                }
                if fonts.font_data.contains_key(&key) && !names.contains(&key) {
                    names.insert(0, key);
                }
            }
        }
        fonts.families.insert(family, names);
    }
}

/// Make chosen area font families available before the main CJK font has
/// finished loading, so the first frames never ask egui for a missing family.
pub fn ensure_chosen_families(ctx: &egui::Context, typography: &TypographySettings) {
    if !typography.uses_custom_font() {
        return;
    }
    let mut fonts = FontDefinitions::default();
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    add_custom_families(&mut fonts, typography, &fallback, None);
    ctx.set_fonts(fonts);
}

/// Install the loaded CJK font and the area font families into egui
/// (call on UI thread only).
pub fn apply_fonts(
    ctx: &egui::Context,
    loaded: &FontLoadResult,
    typography: &TypographySettings,
) -> String {
    let t0 = Instant::now();
    let mut fonts = FontDefinitions::default();
    let mut data = FontData::from_owned(loaded.bytes.clone());
    data.index = loaded.index;
    fonts.font_data.insert(loaded.name.clone(), data);

    if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
        prop.insert(0, loaded.name.clone());
    }
    if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
        mono.push(loaded.name.clone());
    }
    if let Some((music_name, music_bytes)) = &loaded.music {
        fonts.font_data.insert(
            music_name.clone(),
            FontData::from_owned(music_bytes.clone()),
        );
        // Keep the clef glyphs on one consistent music face (before the emoji
        // fallback, which also contains a treble clef but no bass clef).
        if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
            prop.insert(2.min(prop.len()), music_name.clone());
        }
        if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
            mono.push(music_name.clone());
        }
    }
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    add_custom_families(&mut fonts, typography, &fallback, Some(&loaded.name));
    ctx.set_fonts(fonts);
    eprintln!(
        "CJK font apply {} in {} ms",
        loaded.path.display(),
        t0.elapsed().as_millis()
    );
    loaded.name.clone()
}

fn load_music_font_bytes() -> Option<(String, Vec<u8>)> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        candidates.push(PathBuf::from(windir).join("Fonts").join("seguisym.ttf"));
    }
    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from("/System/Library/Fonts/Apple Symbols.ttf"));
        candidates.push(PathBuf::from(
            "/System/Library/Fonts/Supplemental/Apple Symbols.ttf",
        ));
        candidates.push(PathBuf::from("/Library/Fonts/Apple Symbols.ttf"));
        candidates.push(PathBuf::from(
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ));
        candidates.push(PathBuf::from("/Library/Fonts/Arial Unicode.ttf"));
    }
    #[cfg(target_os = "linux")]
    {
        candidates.push(PathBuf::from(
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ));
        candidates.push(PathBuf::from("/usr/share/fonts/TTF/DejaVuSans.ttf"));
    }
    for path in candidates {
        if let Ok(bytes) = fs::read(&path) {
            if bytes.len() > 1024 {
                return Some(("music_symbols".into(), bytes));
            }
        }
    }
    None
}

/// Max bytes we will still `set_fonts` with on the UI thread.
/// Windows keeps a tighter cap (Defender + huge YaHei). macOS/Linux need room
/// for Songti / STHeiti / Arial Unicode (~15–40 MB).
pub fn apply_size_limit_bytes() -> usize {
    #[cfg(windows)]
    {
        12 * 1024 * 1024
    }
    #[cfg(not(windows))]
    {
        48 * 1024 * 1024
    }
}

fn soft_max_bytes() -> u64 {
    #[cfg(windows)]
    {
        10 * 1024 * 1024
    }
    #[cfg(not(windows))]
    {
        // Prefer lighter faces when several exist; still allow typical Mac CJK TTCs.
        28 * 1024 * 1024
    }
}

fn load_cjk_font_bytes() -> Option<(Vec<u8>, String, u32, PathBuf)> {
    let mut found: Vec<(PathBuf, String, u32, u64)> = Vec::new();
    for (path, name, index) in candidate_fonts() {
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() > 1024 {
                found.push((path, name, index, meta.len()));
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    let soft = soft_max_bytes();
    let has_small = found.iter().any(|(_, _, _, len)| *len <= soft);
    if has_small {
        found.retain(|(_, _, _, len)| *len <= soft);
    }
    found.sort_by_key(|(_, _, _, len)| *len);

    let (path, name, index, _) = found.into_iter().next()?;
    let bytes = fs::read(&path).ok()?;
    if bytes.len() > 1024 {
        Some((bytes, name, index, path))
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn push_font(list: &mut Vec<(PathBuf, String, u32)>, path: PathBuf, name: &str, index: u32) {
    list.push((path, name.into(), index));
}

fn candidate_fonts() -> Vec<(PathBuf, String, u32)> {
    let mut list = Vec::new();

    #[cfg(windows)]
    {
        let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        let fonts = PathBuf::from(windir).join("Fonts");
        // Smaller / lighter faces first. Full YaHei TTC is intentionally near the end.
        list.extend([
            (fonts.join("simhei.ttf"), "simhei".into(), 0),
            (fonts.join("Deng.ttf"), "dengxian".into(), 0),
            (fonts.join("Dengb.ttf"), "dengxian_bold".into(), 0),
            (fonts.join("msyhbd.ttc"), "microsoft_yahei_bold".into(), 0),
            (fonts.join("msyhl.ttc"), "microsoft_yahei_light".into(), 0),
            (fonts.join("simkai.ttf"), "simkai".into(), 0),
            (
                fonts.join("NotoSansSC-Regular.otf"),
                "noto_sans_sc".into(),
                0,
            ),
            (
                fonts.join("SourceHanSansSC-Regular.otf"),
                "source_han_sans".into(),
                0,
            ),
            // Large — only used if nothing ≤ soft max exists.
            (fonts.join("msyh.ttc"), "microsoft_yahei".into(), 0),
            (fonts.join("simsun.ttc"), "simsun".into(), 0),
        ]);
    }

    #[cfg(target_os = "macos")]
    {
        // Prefer always-present, FreeType-friendly collections. Do NOT use
        // PingFangUI.ttc (Apple private `hvgl` — egui cannot parse it).
        // Order ≈ preference for smaller / more reliable SC faces.
        let fixed: &[(&str, &str, u32)] = &[
            (
                "/System/Library/Fonts/STHeiti Light.ttc",
                "stheiti_light",
                0,
            ),
            (
                "/System/Library/Fonts/STHeiti Medium.ttc",
                "stheiti_medium",
                0,
            ),
            (
                "/System/Library/Fonts/Hiragino Sans GB.ttc",
                "hiragino_sans_gb",
                0,
            ),
            (
                "/System/Library/Fonts/Supplemental/Songti.ttc",
                "songti_sc",
                0,
            ),
            (
                "/System/Library/Fonts/Supplemental/Kaiti.ttc",
                "kaiti_sc",
                0,
            ),
            (
                "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
                "arial_unicode",
                0,
            ),
            ("/Library/Fonts/Arial Unicode.ttf", "arial_unicode", 0),
            ("/Library/Fonts/Songti.ttc", "songti_sc", 0),
            ("/Library/Fonts/Kaiti.ttc", "kaiti_sc", 0),
            // Older macOS still ships PingFang here.
            ("/System/Library/Fonts/PingFang.ttc", "pingfang", 0),
            (
                "/System/Library/Fonts/Supplemental/PingFang.ttc",
                "pingfang",
                0,
            ),
        ];
        for (path, name, index) in fixed {
            push_font(&mut list, PathBuf::from(path), name, *index);
        }
        // Sequoia+: classic PingFang.ttc may live under AssetsV2 (hash varies).
        for path in discover_assetsv2_pingfang() {
            push_font(&mut list, path, "pingfang", 0);
        }
    }

    #[cfg(target_os = "linux")]
    {
        list.extend([
            (
                PathBuf::from("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc"),
                "wqy_microhei".into(),
                0,
            ),
            (
                PathBuf::from("/usr/share/fonts/truetype/arphic/uming.ttc"),
                "arphic_uming".into(),
                0,
            ),
            (
                PathBuf::from("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf"),
                "droid_fallback".into(),
                0,
            ),
            (
                PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
                "noto_cjk".into(),
                0,
            ),
            (
                PathBuf::from("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc"),
                "noto_cjk".into(),
                0,
            ),
            (
                PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf"),
                "noto_cjk_sc".into(),
                0,
            ),
        ]);
    }

    list
}

#[cfg(target_os = "macos")]
fn discover_assetsv2_pingfang() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let root = Path::new("/System/Library/AssetsV2");
    let Ok(entries) = fs::read_dir(root) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Font7 on Sequoia, Font8 on later; match any MobileAsset_Font*.
        if !name.starts_with("com_apple_MobileAsset_Font") {
            continue;
        }
        let Ok(assets) = fs::read_dir(entry.path()) else {
            continue;
        };
        for asset in assets.flatten() {
            let data = asset.path().join("AssetData");
            if let Ok(files) = fs::read_dir(&data) {
                for f in files.flatten() {
                    let p = f.path();
                    let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
                    // Classic OpenType PingFang only — never PingFangUI (hvgl).
                    if fname.eq_ignore_ascii_case("PingFang.ttc") {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typography::TypographySettings;

    fn begin_frame(ctx: &egui::Context) {
        ctx.begin_pass(egui::RawInput::default());
    }

    #[test]
    fn unbound_area_family_falls_back_until_the_next_pass() {
        let ctx = egui::Context::default();
        begin_frame(&ctx);

        let typography = TypographySettings {
            font_lyrics: "simhei".into(),
            ..TypographySettings::default()
        };
        ensure_chosen_families(&ctx, &typography);

        // Same pass: set_fonts has not been applied yet.
        assert_eq!(
            ready_family(&ctx, "simhei"),
            FontFamily::Proportional,
            "drawing with the new family on this pass would panic"
        );
        let _ = ctx.end_pass();

        begin_frame(&ctx);
        let named = choice_family("simhei");
        assert_eq!(ready_family(&ctx, "simhei"), named);
        // Layout must not panic once the family is bound.
        let _ = ctx.fonts(|fonts| {
            fonts.layout_no_wrap(
                "歌词".into(),
                egui::FontId::new(16.0, named),
                egui::Color32::WHITE,
            )
        });
        let _ = ctx.end_pass();
    }

    #[test]
    fn default_choice_stays_proportional() {
        let ctx = egui::Context::default();
        begin_frame(&ctx);
        assert_eq!(ready_family(&ctx, DEFAULT_FONT), FontFamily::Proportional);
        assert_eq!(ready_family(&ctx, ""), FontFamily::Proportional);
        let _ = ctx.end_pass();
    }
}
