// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use egui::{
    Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Stroke,
    Visuals,
};

use crate::config::{AccentMode, ThemePreset};

static ACTIVE_THEME: AtomicU8 = AtomicU8::new(0);
static BACKDROP_EFFECTS_ENABLED: AtomicBool = AtomicBool::new(true);
static FORCE_DARK_SURFACE: AtomicBool = AtomicBool::new(false);
static QUEUED_FONT_DEFS_EPOCH: AtomicU64 = AtomicU64::new(0);
const ATLAS_EPOCH_FAMILY_PREFIX: &str = "__motly_atlas_epoch_";
const ACTIVE_FONT_ATLAS_TRACKER_ID: &str = "motly_active_font_atlas_tracker_v1";

#[derive(Clone, Copy, Debug)]
struct ActiveFontAtlasTracker {
    generation: u64,
    defs_epoch: u64,
    max_texture_side: usize,
    alpha_from_coverage: egui::epaint::AlphaFromCoverage,
    high_water_fill_ratio: f32,
    high_water_atlas_height: usize,
}

fn active_font_defs_epoch(defs: &FontDefinitions) -> u64 {
    defs.families
        .keys()
        .find_map(|fam| match fam {
            FontFamily::Name(name) => name
                .strip_prefix(ATLAS_EPOCH_FAMILY_PREFIX)
                .and_then(|s| s.parse::<u64>().ok()),
            _ => None,
        })
        .unwrap_or(0)
}

pub fn set_active_theme(preset: ThemePreset) {
    ACTIVE_THEME.store(preset.as_u8(), Ordering::Relaxed);
}

pub fn active_theme() -> ThemePreset {
    ThemePreset::from_u8(ACTIVE_THEME.load(Ordering::Relaxed))
}

/// Runs `f` with dark-cinema surface tokens forced (`is_light_theme() == false`),
/// used by immersive dark overlays (Now Playing, Miniplayer) when the library uses Pearl Light.
pub fn with_dark_surface<R>(f: impl FnOnce() -> R) -> R {
    struct ResetGuard(bool);
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            FORCE_DARK_SURFACE.store(self.0, Ordering::Relaxed);
        }
    }
    let prev = FORCE_DARK_SURFACE.swap(true, Ordering::Relaxed);
    let _guard = ResetGuard(prev);
    f()
}

/// Returns `true` when the active preset uses the luminous Apple Pearl Light palette
/// and we are not inside a forced dark-cinema surface.
pub fn is_light_theme() -> bool {
    !FORCE_DARK_SURFACE.load(Ordering::Relaxed) && active_theme() == ThemePreset::ApplePearlLight
}

/// Adaptive primary foreground text color (>= 14:1 contrast in both Dark and Pearl Light).
pub fn ui_text_primary() -> Color32 {
    if is_light_theme() {
        Color32::from_rgb(20, 21, 26)
    } else {
        TEXT_PRIMARY
    }
}

/// Adaptive secondary text color (>= 6.5:1 contrast in Apple Pearl Light per Apple HIG).
pub fn ui_text_secondary() -> Color32 {
    if is_light_theme() {
        Color32::from_rgb(78, 82, 96)
    } else {
        TEXT_SECONDARY
    }
}

/// Adaptive tertiary / muted metadata color (>= 4.6:1 contrast in Apple Pearl Light).
pub fn ui_text_muted() -> Color32 {
    if is_light_theme() {
        Color32::from_rgb(106, 111, 126)
    } else {
        TEXT_MUTED
    }
}

/// Adaptive base window canvas color (used for SolidDark/fallback backdrops).
pub fn ui_bg_base() -> Color32 {
    match active_theme() {
        ThemePreset::ApplePearlLight => Color32::from_rgb(234, 236, 242),
        ThemePreset::AppleMusicDark => Color32::from_rgb(16, 16, 20),
        ThemePreset::DeezerDark => Color32::from_rgb(15, 13, 19),
        _ => BG_BASE,
    }
}

/// Synchronizes egui's explicit `ThemePreference` (overriding OS `System` theme flips)
/// with `ThemePreset` without allocating.
pub fn sync_egui_theme(ctx: &egui::Context, preset: ThemePreset) {
    let target = if preset == ThemePreset::ApplePearlLight {
        egui::ThemePreference::Light
    } else {
        egui::ThemePreference::Dark
    };
    if ctx.options(|o| o.theme_preference) != target {
        ctx.set_theme(target);
    }
}

pub fn set_backdrop_effects_enabled(enabled: bool) {
    BACKDROP_EFFECTS_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn backdrop_effects_enabled() -> bool {
    BACKDROP_EFFECTS_ENABLED.load(Ordering::Relaxed)
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(
        ((r as u16 * a as u16 + 127) / 255) as u8,
        ((g as u16 * a as u16 + 127) / 255) as u8,
        ((b as u16 * a as u16 + 127) / 255) as u8,
        a,
    )
}

// ── Liquid Glass Smoked Translucent Palette (soundcloud_mod inspired) ─────────
pub const BG_BASE: Color32 = Color32::from_rgb(8, 9, 13);
pub const GLASS_MODAL: Color32 = rgba(18, 19, 26, 238);
pub const GLASS_INPUT: Color32 = rgba(255, 255, 255, 16);

pub const ACCENT: Color32 = Color32::from_rgb(255, 85, 0);
pub const TEXT_PRIMARY: Color32 = rgba(247, 248, 252, 248);
pub const TEXT_SECONDARY: Color32 = rgba(210, 214, 226, 186);
pub const TEXT_MUTED: Color32 = rgba(184, 190, 208, 128);

/// Higher-contrast secondary & muted inks strictly for Now Playing / Lyrics over the
/// livelier Hybrid Living Mesh backdrop (keeps timestamps & labels >= 4.5:1 WCAG AA legible).
pub const NP_TEXT_SECONDARY: Color32 = rgba(236, 240, 248, 222);
pub const NP_TEXT_MUTED: Color32 = rgba(224, 230, 244, 206);

pub const GREEN_GO: Color32 = Color32::from_rgb(52, 211, 153);
pub const AMBER_PREVIEW: Color32 = Color32::from_rgb(251, 191, 36);
pub const ERROR_RED: Color32 = Color32::from_rgb(248, 113, 113);

pub const RADIUS_PANEL: CornerRadius = CornerRadius::same(20);
pub const RADIUS_CARD: CornerRadius = CornerRadius::same(14);
pub const RADIUS_ROW: CornerRadius = CornerRadius::same(11);

pub fn glass(alpha: f32) -> Color32 {
    let a = alpha.clamp(0.0, 1.0);
    if is_light_theme() {
        Color32::from_rgba_unmultiplied(20, 24, 36, (a * 0.62 * 255.0).round() as u8)
    } else {
        Color32::from_white_alpha((a * 255.0).round() as u8)
    }
}

pub fn shade(alpha: f32) -> Color32 {
    Color32::from_black_alpha((alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

pub fn with_alpha(c: Color32, alpha: f32) -> Color32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub fn resolve_accent(mode: AccentMode, extracted: Option<Color32>) -> Color32 {
    match mode.fixed_rgb() {
        Some([r, g, b]) => Color32::from_rgb(r, g, b),
        None => extracted.unwrap_or_else(|| match active_theme() {
            ThemePreset::ApplePearlLight | ThemePreset::AppleMusicDark => {
                Color32::from_rgb(250, 45, 72)
            }
            ThemePreset::DeezerDark => Color32::from_rgb(162, 56, 255),
            _ => ACCENT,
        }),
    }
}

/// Smoothly interpolates colors and guarantees exact convergence (prevents u8 fixed-point stalls).
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let step = |x: u8, y: u8| -> u8 {
        let diff = y as i16 - x as i16;
        if diff.abs() <= 1 {
            return y;
        }
        let next = (x as f32 + diff as f32 * t).round() as i16;
        if next == x as i16 {
            (x as i16 + diff.signum()).clamp(0, 255) as u8
        } else {
            next.clamp(0, 255) as u8
        }
    };
    Color32::from_rgba_unmultiplied(
        step(a.r(), b.r()),
        step(a.g(), b.g()),
        step(a.b(), b.b()),
        step(a.a(), b.a()),
    )
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

pub fn anim_bool(ctx: &egui::Context, id: egui::Id, on: bool, secs: f32) -> f32 {
    ctx.animate_bool_with_time(id, on, secs)
}

/// Interactive spring scale factor (gentle lift on hover, tactile squeeze on press)
/// backed by damped harmonic spring physics (`spring::spring_button_scale`).
pub fn spring_scale(ctx: &egui::Context, id: egui::Id, hovered: bool, pressed: bool) -> f32 {
    crate::ui::spring::spring_button_scale(ctx, id, hovered, pressed)
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

static SEMIBOLD_FAMILY: OnceLock<FontFamily> = OnceLock::new();
static BOLD_FAMILY: OnceLock<FontFamily> = OnceLock::new();

pub const SCRIPT_JP: u8 = 1 << 0;
pub const SCRIPT_KR: u8 = 1 << 1;
pub const SCRIPT_CN: u8 = 1 << 2;
pub const SCRIPT_SYM: u8 = 1 << 3;
pub const SCRIPT_INTL: u8 = 1 << 4;
pub const ALL_SCRIPT_MASKS: u8 = SCRIPT_JP | SCRIPT_KR | SCRIPT_CN | SCRIPT_SYM | SCRIPT_INTL;

pub fn semibold(size: f32) -> FontId {
    let fam = SEMIBOLD_FAMILY.get_or_init(|| FontFamily::Name(Arc::from("semibold")));
    FontId::new(size, fam.clone())
}

pub fn bold(size: f32) -> FontId {
    let fam = BOLD_FAMILY.get_or_init(|| FontFamily::Name(Arc::from("bold")));
    FontId::new(size, fam.clone())
}

/// Inspects user/media text to determine which heavy system fallback font packs
/// (Japanese, Korean, Chinese, Symbols/Emoji, other non-Latin scripts) are needed.
/// Returns `0` for ASCII, Latin/Vietnamese, Greek, Cyrillic, and common punctuation.
pub fn detect_script_mask(text: &str) -> u8 {
    let mut mask = 0u8;
    for ch in text.chars() {
        if ch.is_ascii() {
            continue;
        }
        match ch {
            '\u{0080}'..='\u{024F}' // Latin-1 Supplement (incl. ×, ·) + Latin Extended A/B
            | '\u{0370}'..='\u{03FF}' // Greek
            | '\u{0400}'..='\u{04FF}' // Cyrillic
            | '\u{1E00}'..='\u{1EFF}' // Latin Extended Additional (Vietnamese)
            | '\u{2000}'..='\u{206F}' => {} // General Punctuation (—, –, …)
            '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' => mask |= SCRIPT_JP,
            '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7AF}' => {
                mask |= SCRIPT_KR;
            }
            '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' => {
                mask |= SCRIPT_CN;
            }
            '\u{2600}'..='\u{27BF}' | '\u{1F000}'..='\u{1FAFF}' => mask |= SCRIPT_SYM,
            _ => mask |= SCRIPT_INTL,
        }
        if mask == ALL_SCRIPT_MASKS {
            break;
        }
    }
    mask
}

pub fn apply_theme(ctx: &egui::Context) {
    load_system_fonts(ctx);

    let mut style = (*ctx.style()).clone();
    let mut visuals = Visuals::dark();

    visuals.dark_mode = true;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.weak_text_color = Some(TEXT_SECONDARY);

    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_fill = GLASS_MODAL;
    visuals.faint_bg_color = glass(0.04);
    visuals.extreme_bg_color = GLASS_INPUT;
    visuals.text_edit_bg_color = Some(Color32::TRANSPARENT);
    visuals.code_bg_color = glass(0.08);

    visuals.window_corner_radius = RADIUS_PANEL;
    visuals.menu_corner_radius = RADIUS_CARD;
    visuals.window_stroke = Stroke::new(1.0_f32, glass(0.10));
    visuals.interact_cursor = Some(CursorIcon::PointingHand);

    visuals.selection.bg_fill = with_alpha(ACCENT, 0.28);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = ACCENT;
    visuals.error_fg_color = ERROR_RED;

    visuals.widgets.noninteractive.bg_fill = glass(0.05);
    visuals.widgets.noninteractive.weak_bg_fill = glass(0.04);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, glass(0.07));
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = RADIUS_ROW;

    visuals.widgets.inactive.bg_fill = glass(0.07);
    visuals.widgets.inactive.weak_bg_fill = glass(0.06);
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = RADIUS_ROW;

    visuals.widgets.hovered.bg_fill = glass(0.12);
    visuals.widgets.hovered.weak_bg_fill = glass(0.11);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, glass(0.16));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = RADIUS_ROW;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.bg_stroke = Stroke::NONE;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = RADIUS_ROW;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = glass(0.12);
    visuals.widgets.open.weak_bg_fill = glass(0.12);
    visuals.widgets.open.corner_radius = RADIUS_ROW;

    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(14.0, 8.0);
    style.spacing.window_margin = egui::Margin::same(16);
    style.spacing.scroll.bar_width = 5.0;
    style.spacing.scroll.floating = true;
    style.spacing.scroll.floating_allocated_width = 0.0;

    let dark_style = Arc::new(style.clone());

    let mut light_style = style;
    let mut light_vis = Visuals::light();
    let light_accent = Color32::from_rgb(250, 45, 72);
    let light_primary = Color32::from_rgb(20, 21, 26);
    let light_secondary = Color32::from_rgb(78, 82, 96);
    light_vis.dark_mode = false;
    light_vis.override_text_color = Some(light_primary);
    light_vis.weak_text_color = Some(light_secondary);
    light_vis.panel_fill = Color32::TRANSPARENT;
    light_vis.window_fill = Color32::from_rgba_unmultiplied(248, 249, 252, 246);
    light_vis.faint_bg_color = Color32::from_rgba_unmultiplied(20, 24, 36, 10);
    light_vis.extreme_bg_color = Color32::from_rgba_unmultiplied(255, 255, 255, 210);
    light_vis.text_edit_bg_color = Some(Color32::TRANSPARENT);
    light_vis.code_bg_color = Color32::from_rgba_unmultiplied(20, 24, 36, 14);
    light_vis.window_corner_radius = RADIUS_PANEL;
    light_vis.menu_corner_radius = RADIUS_CARD;
    light_vis.window_stroke = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(20, 24, 36, 26));
    light_vis.interact_cursor = Some(CursorIcon::PointingHand);
    light_vis.selection.bg_fill = with_alpha(light_accent, 0.20);
    light_vis.selection.stroke = Stroke::new(1.0_f32, light_accent);
    light_vis.hyperlink_color = light_accent;
    light_vis.widgets.noninteractive.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 196);
    light_vis.widgets.noninteractive.weak_bg_fill =
        Color32::from_rgba_unmultiplied(255, 255, 255, 160);
    light_vis.widgets.noninteractive.bg_stroke =
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(20, 24, 36, 20));
    light_vis.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, light_primary);
    light_vis.widgets.noninteractive.corner_radius = RADIUS_ROW;
    light_vis.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(20, 24, 36, 14);
    light_vis.widgets.inactive.weak_bg_fill = Color32::from_rgba_unmultiplied(20, 24, 36, 10);
    light_vis.widgets.inactive.bg_stroke = Stroke::NONE;
    light_vis.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, light_primary);
    light_vis.widgets.inactive.corner_radius = RADIUS_ROW;
    light_vis.widgets.hovered.bg_fill = Color32::from_rgba_unmultiplied(20, 24, 36, 24);
    light_vis.widgets.hovered.weak_bg_fill = Color32::from_rgba_unmultiplied(20, 24, 36, 20);
    light_vis.widgets.hovered.bg_stroke =
        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(20, 24, 36, 36));
    light_vis.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, light_primary);
    light_vis.widgets.hovered.corner_radius = RADIUS_ROW;
    light_vis.widgets.hovered.expansion = 0.0;
    light_vis.widgets.active.bg_fill = light_accent;
    light_vis.widgets.active.weak_bg_fill = light_accent;
    light_vis.widgets.active.bg_stroke = Stroke::NONE;
    light_vis.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    light_vis.widgets.active.corner_radius = RADIUS_ROW;
    light_vis.widgets.active.expansion = 0.0;
    light_vis.widgets.open.bg_fill = Color32::from_rgba_unmultiplied(20, 24, 36, 22);
    light_vis.widgets.open.weak_bg_fill = Color32::from_rgba_unmultiplied(20, 24, 36, 22);
    light_vis.widgets.open.corner_radius = RADIUS_ROW;
    light_style.visuals = light_vis;

    ctx.set_style_of(egui::Theme::Dark, dark_style);
    ctx.set_style_of(egui::Theme::Light, Arc::new(light_style));
    sync_egui_theme(ctx, active_theme());
}

fn insert_deduped_font(
    defs: &mut FontDefinitions,
    seen_paths: &mut HashMap<PathBuf, String>,
    key: &str,
    paths: &[&str],
) -> Option<String> {
    // Linux and macOS embed Noto Sans in the binary so UI and Vietnamese glyphs
    // render consistently regardless of host font configuration or app bundle paths.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let bytes: &[u8] = match key {
            "ui_regular" => include_bytes!("../../assets/fonts/NotoSans-Regular.ttf"),
            "ui_semibold" => include_bytes!("../../assets/fonts/NotoSans-Medium.ttf"),
            "ui_bold" => include_bytes!("../../assets/fonts/NotoSans-Bold.ttf"),
            _ => &[],
        };
        if !bytes.is_empty() {
            defs.font_data
                .insert(key.to_string(), FontData::from_static(bytes).into());
            // Pre-register standard Linux Noto Sans disk paths so `fb_intl` deduplicates
            // against the embedded `"ui_regular"` buffer instead of mapping a duplicate copy.
            #[cfg(target_os = "linux")]
            {
                let disk_name = match key {
                    "ui_regular" => Some("NotoSans-Regular.ttf"),
                    "ui_semibold" => Some("NotoSans-Medium.ttf"),
                    "ui_bold" => Some("NotoSans-Bold.ttf"),
                    _ => None,
                };
                if let Some(fname) = disk_name {
                    for dir in [
                        "/usr/share/fonts/noto",
                        "/usr/share/fonts/truetype/noto",
                        "/usr/share/fonts/opentype/noto",
                    ] {
                        let p = PathBuf::from(dir).join(fname);
                        if let Ok(canon) = std::fs::canonicalize(&p) {
                            seen_paths.insert(canon, key.to_string());
                        }
                    }
                }
            }
            return Some(key.to_string());
        }
    }

    // AppImages can bundle Noto Sans at this stable relative path. Arch-based
    // systems (including CachyOS) also use /usr/share/fonts/noto rather than
    // Debian's /usr/share/fonts/truetype/noto directory.
    #[cfg(target_os = "linux")]
    let filenames: &[&str] = match key {
        "ui_regular" => &["NotoSans-Regular.ttf", "NotoSans-Regular.ttc"],
        "ui_semibold" => &["NotoSans-Medium.ttf", "NotoSans-Medium.ttc"],
        "ui_bold" => &["NotoSans-Bold.ttf", "NotoSans-Bold.ttc"],
        _ => &[],
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "linux")]
    if !filenames.is_empty() {
        let mut roots = Vec::new();
        if let Some(appdir) = std::env::var_os("APPDIR") {
            roots.push(PathBuf::from(appdir).join("usr/share/fonts/noto"));
        }
        if let Ok(executable) = std::env::current_exe() {
            if let Some(bin_dir) = executable.parent() {
                roots.push(bin_dir.join("../share/fonts/noto"));
            }
        }
        roots.extend([
            PathBuf::from("/usr/share/fonts/noto"),
            PathBuf::from("/usr/share/fonts/truetype/noto"),
            PathBuf::from("/usr/share/fonts/opentype/noto"),
        ]);
        for root in roots {
            for filename in filenames {
                candidates.push(root.join(filename));
            }
        }
    }
    candidates.extend(paths.iter().map(PathBuf::from));

    for cand in candidates {
        let canonical = std::fs::canonicalize(&cand).unwrap_or_else(|_| cand.clone());
        if let Some(existing_key) = seen_paths.get(&canonical) {
            return Some(existing_key.clone());
        }
        if let Some(bytes) = crate::platform::font_mmap::load_system_font_bytes(&canonical) {
            seen_paths.insert(canonical, key.to_string());
            defs.font_data.insert(
                key.to_string(),
                FontData {
                    font: bytes,
                    index: 0,
                    tweak: Default::default(),
                }
                .into(),
            );
            return Some(key.to_string());
        }
    }
    None
}

fn load_system_fonts(ctx: &egui::Context) {
    apply_system_fonts(ctx, 0, true, false);
}

/// Ensures any newly encountered CJK / Emoji / non-Latin script fallback fonts are
/// loaded lazily on demand. Returns `true` if the font atlas was updated.
pub fn ensure_script_fonts(
    ctx: &egui::Context,
    loaded_mask: &mut u8,
    needed_mask: u8,
    prefer_cn: bool,
) -> bool {
    let missing = needed_mask & !*loaded_mask;
    if missing == 0 {
        return false;
    }
    *loaded_mask |= missing;
    apply_system_fonts(ctx, *loaded_mask, true, prefer_cn);
    true
}

/// Replaces the active script fallback mask with `target_mask` and rebuilds `egui`'s
/// font atlas cleanly, immediately dropping unused script fonts (e.g. when switching
/// away from Simplified Chinese) and clearing stale glyph/text caches.
pub fn sync_script_fonts(
    ctx: &egui::Context,
    loaded_mask: &mut u8,
    target_mask: u8,
    prefer_cn: bool,
) {
    *loaded_mask = target_mask;
    apply_system_fonts(ctx, target_mask, true, prefer_cn);
}

// With `MAX_UI_TEXTURE_SIDE = 2048`, an empty `2048×32` atlas is 256 KiB and a small
// Latin session (`2048×64`) is 512 KiB. Resetting on Tray/Minimize above 512 KiB reclaims
// `>= 1 MiB` grown atlases back to 256 KiB without re-rasterizing tiny sessions, while
// live reclamation at `>= 2 MiB` trims `2048×256`+ grown atlases cleanly with zero thrash.
const SLEEP_FONT_ATLAS_MAX_BYTES: usize = 512 * 1024;
const LIVE_FONT_ATLAS_RECLAIM_BYTES: usize = 2 * 1024 * 1024;

/// Returns `true` when the live font glyph atlas has grown to or beyond the 2 MiB threshold
/// (`2048×256` RGBA8) and should be rebuilt on the next quiet transition (leaving Lyrics,
/// Discover, or Artist Profile).
pub const fn should_reclaim_live_font_atlas(atlas_bytes: usize) -> bool {
    atlas_bytes >= LIVE_FONT_ATLAS_RECLAIM_BYTES
}

/// Returns the current resident byte size of egui's managed font glyph atlas texture.
pub fn font_atlas_bytes(ctx: &egui::Context) -> usize {
    ctx.tex_manager()
        .read()
        .meta(egui::TextureId::default())
        .map(|m| {
            m.size[0]
                .saturating_mul(m.size[1])
                .saturating_mul(m.bytes_per_pixel)
        })
        .unwrap_or(0)
}

/// Drops heavy optional CJK / Emoji (and macOS symbol) fallback font buffers while the
/// window remains visible (e.g. toggling CJK script loading OFF in Settings).
pub fn reset_heavy_script_fonts(ctx: &egui::Context, loaded_mask: &mut u8) {
    let was_loaded = *loaded_mask != 0;
    *loaded_mask = 0;
    if was_loaded || cfg!(target_os = "macos") {
        apply_system_fonts(ctx, 0, false, false);
    }
}

/// Resets optional script fonts AND reclaims bloated glyph atlases (e.g. giant 26–30pt
/// Lyrics glyphs on Latin/Vietnamese songs where `loaded_mask == 0`) before parking in
/// System Tray or Minimize sleep.
pub fn reset_fonts_for_sleep(ctx: &egui::Context, loaded_mask: &mut u8) {
    let was_loaded = *loaded_mask != 0;
    *loaded_mask = 0;
    if was_loaded || cfg!(target_os = "macos") || font_atlas_bytes(ctx) > SLEEP_FONT_ATLAS_MAX_BYTES
    {
        force_apply_system_fonts(ctx, 0, false, false);
    }
}

/// One-shot reclamation of an oversized glyph atlas (`>= 4 MiB`, e.g. after Lyrics,
/// Discover, or Profile browsing) when returning to normal views. Returns `true` if
/// the font atlas was rebuilt so the caller can trim reclaimed process pages after swap.
pub fn reclaim_bloated_font_atlas_if_needed(
    ctx: &egui::Context,
    loaded_mask: u8,
    prefer_cn: bool,
) -> bool {
    if should_reclaim_live_font_atlas(font_atlas_bytes(ctx)) {
        force_apply_system_fonts(ctx, loaded_mask, true, prefer_cn);
        true
    } else {
        false
    }
}

/// Restores platform symbol fallback fonts when waking from tray/minimize.
pub fn restore_ui_fonts(ctx: &egui::Context, loaded_mask: u8, prefer_cn: bool) {
    #[cfg(target_os = "macos")]
    apply_system_fonts(ctx, loaded_mask, true, prefer_cn);
    #[cfg(not(target_os = "macos"))]
    let _ = (ctx, loaded_mask, prefer_cn);
}

/// Returns the monotonic epoch incremented every time MotlySCL queues a fresh
/// `FontDefinitions` rebuild on `egui::Context`. Used by Wayland window recreation
/// to avoid building `FontDefinitions` twice when `on_restore_from_tray()` already
/// queued a script-font update.
pub fn queued_font_defs_epoch() -> u64 {
    QUEUED_FONT_DEFS_EPOCH.load(Ordering::Acquire)
}

/// Forces `egui` to rebuild `FontsImpl` and emit a full `TextureId::Managed(0)` upload
/// on the very next pass — required after recreating `egui_glow::Painter` when waking
/// from Wayland windowless tray sleep so the fresh GL painter never renders missing glyphs.
pub fn force_reupload_font_atlas(ctx: &egui::Context) {
    let (script_mask, include_ui_symbols, prefer_cn) = ctx
        .data(|d| d.get_temp::<(u8, bool, bool)>(egui::Id::new("motly_applied_font_key")))
        .unwrap_or((0, true, false));
    force_apply_system_fonts(ctx, script_mask, include_ui_symbols, prefer_cn);
}

/// RAII guard returned by [`begin_frame_font_atlas_sync`] that records the post-frame
/// font atlas fill ratio / height so any `epaint::Fonts::begin_pass` auto-recreation on
/// the next pass (`fill_ratio() > 0.8`) is detected cleanly even without `ctx.set_fonts`.
pub struct FontAtlasFrameGuard<'a> {
    ctx: &'a egui::Context,
}

impl Drop for FontAtlasFrameGuard<'_> {
    fn drop(&mut self) {
        record_font_atlas_high_water(self.ctx);
    }
}

fn sync_active_font_atlas(ctx: &egui::Context, check_alpha_from_coverage: bool) -> (u64, bool) {
    let (defs_epoch, max_texture_side, atlas_height, fill_ratio) = ctx.fonts(|f| {
        (
            active_font_defs_epoch(f.definitions()),
            f.max_texture_side(),
            f.font_image_size()[1],
            f.font_atlas_fill_ratio(),
        )
    });
    let alpha_from_coverage = ctx.style().visuals.text_alpha_from_coverage;
    let id = egui::Id::new(ACTIVE_FONT_ATLAS_TRACKER_ID);

    let mut generation = 1_u64;
    let mut invalidated = false;
    ctx.data_mut(|d| {
        if let Some(mut prev) = d.get_temp::<ActiveFontAtlasTracker>(id) {
            let alpha_changed =
                check_alpha_from_coverage && prev.alpha_from_coverage != alpha_from_coverage;
            let recreated = prev.defs_epoch != defs_epoch
                || prev.max_texture_side != max_texture_side
                || alpha_changed
                || fill_ratio + 1e-6 < prev.high_water_fill_ratio
                || atlas_height < prev.high_water_atlas_height;
            if recreated {
                prev.generation = prev.generation.wrapping_add(1).max(1);
                prev.defs_epoch = defs_epoch;
                prev.max_texture_side = max_texture_side;
                if check_alpha_from_coverage {
                    prev.alpha_from_coverage = alpha_from_coverage;
                }
                prev.high_water_fill_ratio = fill_ratio;
                prev.high_water_atlas_height = atlas_height;
                invalidated = true;
            } else {
                if check_alpha_from_coverage {
                    prev.alpha_from_coverage = alpha_from_coverage;
                }
                prev.high_water_fill_ratio = prev.high_water_fill_ratio.max(fill_ratio);
                prev.high_water_atlas_height = prev.high_water_atlas_height.max(atlas_height);
            }
            generation = prev.generation;
            d.insert_temp(id, prev);
        } else {
            d.insert_temp(
                id,
                ActiveFontAtlasTracker {
                    generation,
                    defs_epoch,
                    max_texture_side,
                    alpha_from_coverage,
                    high_water_fill_ratio: fill_ratio,
                    high_water_atlas_height: atlas_height,
                },
            );
        }
    });

    if invalidated {
        crate::ui::display_text::clear_wrapped_text_cache(ctx);
        crate::ui::lyrics_view::clear_lyrics_layout_cache(ctx);
    }

    (generation, invalidated)
}

/// Records the post-frame high-water font atlas fill ratio and height so an atlas
/// auto-recreation (`fill_ratio() > 0.8`) at the start of the next `egui` pass is
/// guaranteed to register as a drop and advance [`active_font_atlas_generation`].
pub fn record_font_atlas_high_water(ctx: &egui::Context) {
    let (atlas_height, fill_ratio) =
        ctx.fonts(|f| (f.font_image_size()[1], f.font_atlas_fill_ratio()));
    let id = egui::Id::new(ACTIVE_FONT_ATLAS_TRACKER_ID);
    ctx.data_mut(|d| {
        if let Some(mut prev) = d.get_temp::<ActiveFontAtlasTracker>(id) {
            prev.high_water_fill_ratio = prev.high_water_fill_ratio.max(fill_ratio);
            prev.high_water_atlas_height = prev.high_water_atlas_height.max(atlas_height);
            d.insert_temp(id, prev);
        }
    });
}

/// Synchronizes cached text/lyric layout caches against the **currently active** `egui`
/// font atlas at the start of each frame (right after `egui::Context::begin_pass`, before
/// `drain_events` or UI code can queue new fonts/visuals for the next pass).
///
/// Invalidates layout-only caches (preserving lyric scroll and clock state) whenever
/// queued `ctx.set_fonts(...)` definitions activate OR `epaint::Fonts::begin_pass`
/// recreates the atlas (`fill_ratio() > 0.8`, `max_texture_side`, or
/// `text_alpha_from_coverage` changes).
#[must_use]
pub fn begin_frame_font_atlas_sync(ctx: &egui::Context) -> FontAtlasFrameGuard<'_> {
    let _ = sync_active_font_atlas(ctx, true);
    FontAtlasFrameGuard { ctx }
}

/// Returns the generation of the **currently active** `egui` font atlas for the running
/// pass, never bumping prematurely when `ctx.set_fonts(...)` queues replacement fonts for
/// the next pass.
pub fn active_font_atlas_generation(ctx: &egui::Context) -> u64 {
    sync_active_font_atlas(ctx, false).0
}

fn force_apply_system_fonts(
    ctx: &egui::Context,
    script_mask: u8,
    include_ui_symbols: bool,
    prefer_cn: bool,
) {
    let key = (script_mask, include_ui_symbols, prefer_cn);
    let key_id = egui::Id::new("motly_applied_font_key");
    let mut defs = build_font_definitions(script_mask, include_ui_symbols, prefer_cn);
    // `egui::Context::set_fonts` skips rebuilding `Fonts` (and its grown `TextureAtlas`)
    // whenever `current_fonts.definitions() == &new_defs`. Inserting a tiny monotonic
    // unused family tag forces a real `FontsImpl` replacement at zero glyph/font cost,
    // and lets `begin_frame_font_atlas_sync` detect the exact pass it becomes active.
    let epoch = QUEUED_FONT_DEFS_EPOCH.fetch_add(1, Ordering::AcqRel) + 1;
    defs.families.insert(
        FontFamily::Name(Arc::from(format!("{ATLAS_EPOCH_FAMILY_PREFIX}{epoch}"))),
        Vec::new(),
    );
    ctx.set_fonts(defs);
    ctx.data_mut(|d| d.insert_temp(key_id, key));
}

fn apply_system_fonts(
    ctx: &egui::Context,
    script_mask: u8,
    include_ui_symbols: bool,
    prefer_cn: bool,
) -> bool {
    let key = (script_mask, include_ui_symbols, prefer_cn);
    let key_id = egui::Id::new("motly_applied_font_key");
    if ctx.data(|d| d.get_temp::<(u8, bool, bool)>(key_id)) == Some(key) {
        return false;
    }
    force_apply_system_fonts(ctx, script_mask, include_ui_symbols, prefer_cn);
    true
}

fn build_font_definitions(
    script_mask: u8,
    include_ui_symbols: bool,
    prefer_cn: bool,
) -> FontDefinitions {
    let mut defs = FontDefinitions::empty();
    let mut seen_paths: HashMap<PathBuf, String> = HashMap::new();

    let has_reg = insert_deduped_font(
        &mut defs,
        &mut seen_paths,
        "ui_regular",
        &[
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
            r"C:\Windows\Fonts\tahoma.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttc",
            "/usr/share/fonts/TTF/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ],
    )
    .is_some();
    let has_semi = insert_deduped_font(
        &mut defs,
        &mut seen_paths,
        "ui_semibold",
        &[
            r"C:\Windows\Fonts\seguisb.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Medium.ttf",
            "/usr/share/fonts/TTF/NotoSans-Medium.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-M.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        ],
    )
    .is_some();

    if has_reg {
        let has_bold = insert_deduped_font(
            &mut defs,
            &mut seen_paths,
            "ui_bold",
            &[
                r"C:\Windows\Fonts\segoeuib.ttf",
                r"C:\Windows\Fonts\arialbd.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
                "/usr/share/fonts/TTF/NotoSans-Bold.ttf",
                "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            ],
        )
        .is_some();
        #[cfg(target_os = "macos")]
        let mac_sym_key = if include_ui_symbols {
            insert_deduped_font(
                &mut defs,
                &mut seen_paths,
                "ui_mac_sym",
                &[
                    "/System/Library/Fonts/Apple Symbols.ttf",
                    "/System/Library/Fonts/Menlo.ttc",
                ],
            )
        } else {
            None
        };
        #[cfg(not(target_os = "macos"))]
        let mac_sym_key: Option<String> = {
            let _ = include_ui_symbols;
            None
        };

        const CN_PATHS: &[&str] = &[
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\simhei.ttf",
            r"C:\Windows\Fonts\simsun.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansSC-Regular.otf",
            "/usr/share/fonts/noto-cjk/NotoSansSC-Regular.otf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
            "/System/Library/Fonts/Supplemental/Songti.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
        ];
        const JP_PATHS: &[&str] = &[
            r"C:\Windows\Fonts\YuGothR.ttc",
            r"C:\Windows\Fonts\meiryo.ttc",
            r"C:\Windows\Fonts\msgothic.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/AquaKana.ttc",
        ];
        const KR_PATHS: &[&str] = &[
            r"C:\Windows\Fonts\malgun.ttf",
            r"C:\Windows\Fonts\gulim.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
            "/System/Library/Fonts/AppleSDGothicNeo.ttc",
        ];
        const SYM_PATHS: &[&str] = &[
            r"C:\Windows\Fonts\seguisym.ttf",
            r"C:\Windows\Fonts\seguiemj.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/System/Library/Fonts/ZapfDingbats.ttf",
            "/System/Library/Fonts/Menlo.ttc",
        ];
        const INTL_PATHS: &[&str] = &[
            r"C:\Windows\Fonts\tahoma.ttf",
            r"C:\Windows\Fonts\arial.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
        ];

        // When the UI language is Simplified Chinese, load the SC system font first
        // so Hanzi render with authentic Simplified forms; otherwise keep JP first
        // so Japanese tracks reuse Kanji without loading a second 20–45 MB CJK pack.
        let fallback_specs: [(u8, &str, &[&str]); 5] = if prefer_cn {
            [
                (SCRIPT_CN, "fb_cn", CN_PATHS),
                (SCRIPT_JP, "fb_jp", JP_PATHS),
                (SCRIPT_KR, "fb_kr", KR_PATHS),
                (SCRIPT_SYM, "fb_sym", SYM_PATHS),
                (SCRIPT_INTL, "fb_intl", INTL_PATHS),
            ]
        } else {
            [
                (SCRIPT_JP, "fb_jp", JP_PATHS),
                (SCRIPT_KR, "fb_kr", KR_PATHS),
                (SCRIPT_CN, "fb_cn", CN_PATHS),
                (SCRIPT_SYM, "fb_sym", SYM_PATHS),
                (SCRIPT_INTL, "fb_intl", INTL_PATHS),
            ]
        };

        let mut fallbacks: Vec<String> = Vec::new();
        let mut loaded_jp_cjk = false;
        for (bit, key, paths) in fallback_specs {
            if (script_mask & bit) == 0 {
                continue;
            }
            // Japanese system fonts (YuGothR.ttc, NotoSansCJK, Hiragino) already include
            // CJK Unified Ideographs (Kanji). Skip loading a second 20-45 MB Chinese TTC
            // when a Japanese track triggers both SCRIPT_JP and SCRIPT_CN (unless UI is zh-CN).
            if !prefer_cn && bit == SCRIPT_CN && loaded_jp_cjk {
                continue;
            }
            if let Some(fb_key) = insert_deduped_font(&mut defs, &mut seen_paths, key, paths) {
                if bit == SCRIPT_JP {
                    loaded_jp_cjk = true;
                }
                if !fallbacks.contains(&fb_key) {
                    fallbacks.push(fb_key);
                }
            }
        }

        let mut reg_chain = vec!["ui_regular".to_string()];
        if let Some(ref sym) = mac_sym_key {
            reg_chain.push(sym.clone());
        }
        reg_chain.extend(fallbacks.iter().cloned());

        let mut semi_chain = Vec::new();
        if has_semi {
            semi_chain.push("ui_semibold".to_string());
        }
        semi_chain.push("ui_regular".to_string());
        if let Some(ref sym) = mac_sym_key {
            semi_chain.push(sym.clone());
        }
        semi_chain.extend(fallbacks.iter().cloned());

        let mut bold_chain = Vec::new();
        if has_bold {
            bold_chain.push("ui_bold".to_string());
        } else if has_semi {
            bold_chain.push("ui_semibold".to_string());
        }
        bold_chain.push("ui_regular".to_string());
        if let Some(ref sym) = mac_sym_key {
            bold_chain.push(sym.clone());
        }
        bold_chain.extend(fallbacks);

        defs.families
            .insert(FontFamily::Proportional, reg_chain.clone());
        defs.families.insert(FontFamily::Monospace, reg_chain);
        defs.families.insert(
            SEMIBOLD_FAMILY
                .get_or_init(|| FontFamily::Name(Arc::from("semibold")))
                .clone(),
            semi_chain,
        );
        defs.families.insert(
            BOLD_FAMILY
                .get_or_init(|| FontFamily::Name(Arc::from("bold")))
                .clone(),
            bold_chain,
        );
    } else {
        let default_prop = defs
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        defs.families.insert(
            SEMIBOLD_FAMILY
                .get_or_init(|| FontFamily::Name(Arc::from("semibold")))
                .clone(),
            default_prop.clone(),
        );
        defs.families.insert(
            BOLD_FAMILY
                .get_or_init(|| FontFamily::Name(Arc::from("bold")))
                .clone(),
            default_prop,
        );
    }

    // Keep the platform UI fonts first for line metrics and Latin text.
    // The embedded fallback supplies Arabic presentation forms on every OS.
    const ARABIC_FONT: &str = "fb_arabic";
    defs.font_data.insert(
        ARABIC_FONT.to_string(),
        FontData::from_static(include_bytes!(
            "../../assets/fonts/NotoSansArabic-Regular.ttf"
        ))
        .into(),
    );
    for chain in defs.families.values_mut() {
        let index = chain
            .iter()
            .position(|name| name.starts_with("fb_"))
            .unwrap_or(chain.len());
        chain.insert(index, ARABIC_FONT.to_string());
    }

    defs
}

pub fn format_duration_ms(ms: u64) -> String {
    format_duration_secs(ms as f64 / 1000.0)
}

pub fn format_duration_secs(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0:00".to_string();
    }
    let total = secs.round() as u64;
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let rem_secs = total % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{rem_secs:02}")
    } else {
        format!("{mins}:{rem_secs:02}")
    }
}

/// Pre-measured fixed glyph metrics for tabular playback timestamps.
#[derive(Debug, Clone, Copy)]
pub struct TabularTimeMetrics {
    pub digit_w: f32,
    pub sep_w: f32,
    pub minus_w: f32,
    pub line_h: f32,
    pub total_w: f32,
}

/// Pure width calculator for tabular timestamps (ASCII digits share `digit_w`,
/// `:` uses `sep_w`, `-` uses `minus_w`). Iterates `chars()` to match
/// [`paint_tabular_time_with_metrics`] cell-for-cell even on non-ASCII strings.
#[inline]
pub fn compute_tabular_time_width(text: &str, digit_w: f32, sep_w: f32, minus_w: f32) -> f32 {
    text.chars().fold(0.0_f32, |acc, ch| match ch {
        '0'..='9' => acc + digit_w,
        ':' => acc + sep_w,
        '-' => acc + minus_w,
        _ => acc + digit_w,
    })
}

/// Measures a timestamp string once using fixed `'0'`-width digit cells so callers can
/// size hit rects and pass the metrics directly into [`paint_tabular_time_with_metrics`]
/// without measuring twice.
pub fn measure_tabular_time(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
) -> TabularTimeMetrics {
    let zero_sz = painter
        .layout_no_wrap("0".to_string(), font.clone(), Color32::WHITE)
        .size();
    let sep_w = if text.as_bytes().contains(&b':') {
        painter
            .layout_no_wrap(":".to_string(), font.clone(), Color32::WHITE)
            .size()
            .x
    } else {
        0.0
    };
    let minus_w = if text.as_bytes().contains(&b'-') {
        painter
            .layout_no_wrap("-".to_string(), font.clone(), Color32::WHITE)
            .size()
            .x
    } else {
        0.0
    };
    let total_w = compute_tabular_time_width(text, zero_sz.x, sep_w, minus_w);
    TabularTimeMetrics {
        digit_w: zero_sz.x,
        sep_w,
        minus_w,
        line_h: zero_sz.y,
        total_w,
    }
}

/// Paints a duration/timestamp string using precomputed [`TabularTimeMetrics`].
pub fn paint_tabular_time_with_metrics(
    painter: &egui::Painter,
    pos: egui::Pos2,
    align: egui::Align2,
    text: &str,
    font: FontId,
    color: Color32,
    metrics: TabularTimeMetrics,
) -> f32 {
    let mut x = match align.x() {
        egui::Align::Min => pos.x,
        egui::Align::Center => pos.x - metrics.total_w * 0.5,
        egui::Align::Max => pos.x - metrics.total_w,
    };
    let top_y = match align.y() {
        egui::Align::Min => pos.y,
        egui::Align::Center => pos.y - metrics.line_h * 0.5,
        egui::Align::Max => pos.y - metrics.line_h,
    };
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let cell_w = match ch {
            '0'..='9' => metrics.digit_w,
            ':' => metrics.sep_w,
            '-' => metrics.minus_w,
            _ => metrics.digit_w,
        };
        painter.text(
            egui::pos2(x + cell_w * 0.5, top_y),
            egui::Align2::CENTER_TOP,
            s,
            font.clone(),
            color,
        );
        x += cell_w;
    }
    metrics.total_w
}

/// Paints a duration/timestamp string with tabular (fixed-width) digits so playback timers
/// never jitter horizontally when seconds change. Returns the rendered total width in points.
pub fn paint_tabular_time(
    painter: &egui::Painter,
    pos: egui::Pos2,
    align: egui::Align2,
    text: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    let metrics = measure_tabular_time(painter, text, &font);
    paint_tabular_time_with_metrics(painter, pos, align, text, font, color, metrics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lerp_color_converges_to_exact_target() {
        let mut cur = Color32::from_rgb(255, 85, 0);
        let target = Color32::from_rgb(40, 190, 255);
        for _ in 0..300 {
            cur = lerp_color(cur, target, 0.10);
            if cur == target {
                break;
            }
        }
        assert_eq!(
            cur, target,
            "lerp_color must never stall before reaching target"
        );
    }

    #[test]
    fn tabular_time_width_is_invariant_across_digit_values() {
        let w_narrow = compute_tabular_time_width("1:11", 6.5, 3.0, 4.0);
        let w_wide = compute_tabular_time_width("8:88", 6.5, 3.0, 4.0);
        assert_eq!(w_narrow, w_wide);
        assert_eq!(w_narrow, 3.0 * 6.5 + 3.0);

        let w_rem = compute_tabular_time_width("-12:34", 6.5, 3.0, 4.0);
        assert_eq!(w_rem, 4.0 + 4.0 * 6.5 + 3.0);

        // Non-ASCII character counts as 1 char cell, never per UTF-8 byte.
        let w_unicode = compute_tabular_time_width("—1:00", 6.5, 3.0, 4.0);
        assert_eq!(w_unicode, 4.0 * 6.5 + 3.0);
    }

    #[test]
    fn detect_script_mask_skips_latin_and_detects_cjk_emoji_scripts() {
        assert_eq!(
            detect_script_mask("ODESZA — The Last Goodbye (feat. Bettye LaVette)"),
            0
        );
        assert_eq!(
            detect_script_mask("Sơn Tùng M-TP - Chúng Ta Của Hiện Tại · 256×"),
            0
        );
        assert_eq!(
            detect_script_mask("YOASOBI - 夜に駆ける") & SCRIPT_JP,
            SCRIPT_JP
        );
        assert_eq!(
            detect_script_mask("BTS (방탄소년단)") & SCRIPT_KR,
            SCRIPT_KR
        );
        assert_eq!(detect_script_mask("周杰倫 - 晴天") & SCRIPT_CN, SCRIPT_CN);
        assert_eq!(
            detect_script_mask("Night Drive 🌙✨") & SCRIPT_SYM,
            SCRIPT_SYM
        );
    }

    #[test]
    fn base_font_set_can_draw_shaped_arabic_in_each_ui_weight() {
        let ctx = egui::Context::default();
        ctx.set_fonts(build_font_definitions(0, false, false));
        let _ = ctx.run(Default::default(), |ctx| {
            let visual = crate::ui::display_text::display_text("بَت سلام");
            ctx.fonts_mut(|fonts| {
                for font in [regular(14.0), semibold(14.0), bold(14.0)] {
                    assert!(fonts.has_glyphs(&font, &visual), "{font:?}: {visual}");
                }
            });
        });
    }

    #[test]
    fn base_font_set_renders_german_spanish_russian_with_zero_fallback_fonts() {
        let ctx = egui::Context::default();
        ctx.set_fonts(build_font_definitions(0, false, false));
        let _ = ctx.run(Default::default(), |ctx| {
            ctx.fonts_mut(|fonts| {
                for sample in [
                    "Einstellungen · Lautstärke · Schließen",
                    "Añadir · Álbum · Configuración",
                    "Настройки · Поиск · Плейлисты",
                ] {
                    assert!(
                        fonts.has_glyphs(&regular(14.0), sample),
                        "missing glyphs for {sample}"
                    );
                }
            });
        });
    }

    #[test]
    fn sync_script_fonts_evicts_unused_script_bits_on_language_switch() {
        let ctx = egui::Context::default();
        let mut loaded = 0u8;
        sync_script_fonts(&ctx, &mut loaded, SCRIPT_CN, true);
        assert_eq!(loaded, SCRIPT_CN);
        assert!(!apply_system_fonts(&ctx, SCRIPT_CN, true, true));
        sync_script_fonts(&ctx, &mut loaded, 0, false);
        assert_eq!(loaded, 0);
        assert!(!apply_system_fonts(&ctx, 0, true, false));
        assert!(apply_system_fonts(&ctx, 0, false, false));
    }

    #[test]
    fn deduped_font_loader_reuses_single_buffer_for_shared_font_files() {
        let dir = std::env::temp_dir().join(format!("motly_font_dedup_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shared = dir.join("shared.ttc");
        std::fs::write(&shared, b"fake-ttc-payload").unwrap();
        let shared_str = shared.to_string_lossy().into_owned();

        let mut defs = FontDefinitions::default();
        let base_len = defs.font_data.len();
        let mut seen = HashMap::new();

        let k1 = insert_deduped_font(&mut defs, &mut seen, "fb_jp", &[&shared_str]);
        let k2 = insert_deduped_font(&mut defs, &mut seen, "fb_kr", &[&shared_str]);
        let k3 = insert_deduped_font(&mut defs, &mut seen, "fb_cn", &[&shared_str]);

        assert_eq!(k1.as_deref(), Some("fb_jp"));
        assert_eq!(k2.as_deref(), Some("fb_jp"));
        assert_eq!(k3.as_deref(), Some("fb_jp"));
        assert_eq!(defs.font_data.len(), base_len + 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_theme_stays_dark_and_readable_under_os_light_mode() {
        let ctx = egui::Context::default();
        apply_theme(&ctx);

        let input = egui::RawInput {
            system_theme: Some(egui::Theme::Light),
            ..Default::default()
        };
        let mut observed_text_color = None;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let tc = ui
                    .visuals()
                    .override_text_color
                    .unwrap_or_else(|| ui.visuals().widgets.inactive.text_color());
                observed_text_color = Some(tc);
            });
        });

        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert!(ctx.style().visuals.dark_mode);
        assert_eq!(observed_text_color, Some(TEXT_PRIMARY));
        assert_eq!(
            ctx.style_of(egui::Theme::Light).visuals.override_text_color,
            Some(Color32::from_rgb(20, 21, 26))
        );

        // Switching explicitly to ApplePearlLight activates Light visuals cleanly.
        sync_egui_theme(&ctx, ThemePreset::ApplePearlLight);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        assert!(!ctx.style().visuals.dark_mode);
    }

    #[test]
    fn font_atlas_bytes_reports_resident_atlas_and_sleep_reset_clears_mask() {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("MotlySCL font atlas probe");
            });
        });
        assert!(font_atlas_bytes(&ctx) > 0);
        let mut mask = 0b0101;
        reset_fonts_for_sleep(&ctx, &mut mask);
        assert_eq!(mask, 0);
    }

    #[test]
    fn live_font_atlas_reclaim_threshold_triggers_at_or_above_2mib() {
        assert!(!should_reclaim_live_font_atlas(0));
        assert!(!should_reclaim_live_font_atlas(1024 * 1024));
        assert!(!should_reclaim_live_font_atlas(
            LIVE_FONT_ATLAS_RECLAIM_BYTES - 1
        ));
        assert!(should_reclaim_live_font_atlas(
            LIVE_FONT_ATLAS_RECLAIM_BYTES
        ));
        assert!(should_reclaim_live_font_atlas(8 * 1024 * 1024));
    }

    #[test]
    fn reclaim_bloated_font_atlas_replaces_same_key_definitions_and_shrinks_atlas() {
        let ctx = egui::Context::default();
        let raw_2k = || egui::RawInput {
            max_texture_side: Some(2048),
            ..Default::default()
        };

        // Install base fonts with key (0, true, false), then rasterize large glyphs until
        // the 2048px-wide atlas reaches >= 2 MiB (2048x256 RGBA8).
        apply_system_fonts(&ctx, 0, true, false);
        let sample = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        for pt in [84.0_f32, 112.0, 144.0, 176.0, 208.0] {
            let _ = ctx.run(raw_2k(), |ctx| {
                ctx.fonts_mut(|fonts| {
                    let _ = fonts.layout_no_wrap(sample.to_string(), bold(pt), Color32::WHITE);
                });
            });
            if font_atlas_bytes(&ctx) >= LIVE_FONT_ATLAS_RECLAIM_BYTES {
                break;
            }
        }

        let grown_bytes = font_atlas_bytes(&ctx);
        assert!(
            grown_bytes >= LIVE_FONT_ATLAS_RECLAIM_BYTES,
            "expected grown atlas >= 2 MiB, got {grown_bytes}"
        );

        // Reclaiming with the EXACT SAME (loaded_mask=0, include_ui_symbols=true, prefer_cn=false)
        // must bypass egui's `FontDefinitions ==` no-op and shrink the atlas on the next pass.
        assert!(reclaim_bloated_font_atlas_if_needed(&ctx, 0, false));
        let _ = ctx.run(raw_2k(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("ok");
            });
        });
        let reclaimed_bytes = font_atlas_bytes(&ctx);
        assert!(
            reclaimed_bytes < grown_bytes && reclaimed_bytes < LIVE_FONT_ATLAS_RECLAIM_BYTES,
            "expected atlas to shrink below 2 MiB after reclaim, got {reclaimed_bytes} (was {grown_bytes})"
        );
    }

    #[test]
    fn active_font_atlas_generation_waits_for_next_pass_and_detects_auto_recreation() {
        let ctx = egui::Context::default();
        let raw_1k = || egui::RawInput {
            max_texture_side: Some(1024),
            ..Default::default()
        };

        // Pass 1: queue replacement fonts mid-pass. Because egui installs queued fonts only
        // at the NEXT pass, active generation must stay unchanged during the queuing pass.
        let mut gen_before = 0;
        let mut gen_same_pass = 0;
        let _ = ctx.run(raw_1k(), |ctx| {
            let _guard = begin_frame_font_atlas_sync(ctx);
            gen_before = active_font_atlas_generation(ctx);
            force_apply_system_fonts(ctx, 0, true, false);
            gen_same_pass = active_font_atlas_generation(ctx);
        });
        assert_eq!(gen_same_pass, gen_before);

        // Pass 2: egui activates the queued fonts in `begin_pass`, bumping the active generation.
        let mut gen_after_swap = 0;
        let _ = ctx.run(raw_1k(), |ctx| {
            let _guard = begin_frame_font_atlas_sync(ctx);
            gen_after_swap = active_font_atlas_generation(ctx);
        });
        assert!(
            gen_after_swap > gen_before,
            "expected active generation to advance on the pass queued fonts take effect"
        );

        // Fill a 1024x1024 atlas past epaint's 0.8 fill_ratio threshold WITHOUT calling set_fonts
        // so epaint::Fonts::begin_pass auto-recreates the atlas on the following pass.
        let sample =
            "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!@#$%^&*()-+=[]{}";
        let mut prev_gen = gen_after_swap;
        let mut detected_auto_recreate = false;
        for step in 0..24usize {
            let pt = 48.0_f32 + step as f32 * 4.0;
            let _ = ctx.run(raw_1k(), |ctx| {
                let _guard = begin_frame_font_atlas_sync(ctx);
                let cur_gen = active_font_atlas_generation(ctx);
                if cur_gen > prev_gen {
                    detected_auto_recreate = true;
                    prev_gen = cur_gen;
                }
                ctx.fonts_mut(|fonts| {
                    let _ = fonts.layout_no_wrap(sample.to_string(), bold(pt), Color32::WHITE);
                });
            });
            if detected_auto_recreate {
                break;
            }
        }
        assert!(
            detected_auto_recreate,
            "expected active_font_atlas_generation to detect epaint atlas auto-recreation (> 0.8 fill)"
        );
    }

    #[test]
    fn now_playing_secondary_and_muted_inks_meet_wcag_aa_over_living_mesh_peaks() {
        fn rel_lum(rgb: [f32; 3]) -> f32 {
            let lin = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
        }

        fn contrast_premul_over_bg(fg: Color32, bg: [u8; 3]) -> f32 {
            let a = f32::from(fg.a()) / 255.0;
            let bg_f = [
                f32::from(bg[0]) / 255.0,
                f32::from(bg[1]) / 255.0,
                f32::from(bg[2]) / 255.0,
            ];
            let comp = [
                (f32::from(fg.r()) / 255.0 + bg_f[0] * (1.0 - a)).clamp(0.0, 1.0),
                (f32::from(fg.g()) / 255.0 + bg_f[1] * (1.0 - a)).clamp(0.0, 1.0),
                (f32::from(fg.b()) / 255.0 + bg_f[2] * (1.0 - a)).clamp(0.0, 1.0),
            ];
            let l1 = rel_lum(comp);
            let l2 = rel_lum(bg_f);
            (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
        }

        // Representative bright Living Mesh peak (RGB 95, 70, 110) and lower scrubber zone (80, 62, 95).
        let peak_bg = [95, 70, 110];
        let scrubber_bg = [80, 62, 95];
        let sec_peak = contrast_premul_over_bg(NP_TEXT_SECONDARY, peak_bg);
        let muted_peak = contrast_premul_over_bg(NP_TEXT_MUTED, peak_bg);
        let muted_scrubber = contrast_premul_over_bg(NP_TEXT_MUTED, scrubber_bg);
        assert!(
            sec_peak >= 4.5,
            "NP_TEXT_SECONDARY peak contrast {sec_peak:.3} < 4.5"
        );
        assert!(
            muted_peak >= 4.5,
            "NP_TEXT_MUTED peak contrast {muted_peak:.3} < 4.5"
        );
        assert!(
            muted_scrubber >= 4.5,
            "NP_TEXT_MUTED scrubber contrast {muted_scrubber:.3} < 4.5"
        );
    }

    #[test]
    fn force_reupload_font_atlas_advances_epoch_and_emits_managed_zero_delta() {
        let ctx = egui::Context::default();
        let raw = || egui::RawInput {
            max_texture_side: Some(1024),
            ..Default::default()
        };

        // Prime initial font atlas and drain its initial upload delta.
        force_reupload_font_atlas(&ctx);
        let _ = ctx.run(raw(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("prime");
            });
        });

        let epoch_before = queued_font_defs_epoch();
        force_reupload_font_atlas(&ctx);
        assert!(queued_font_defs_epoch() > epoch_before);

        let out = ctx.run(raw(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("recreated");
            });
        });
        assert!(
            out.textures_delta
                .set
                .iter()
                .any(|(id, _)| *id == egui::TextureId::default()),
            "expected force_reupload_font_atlas to emit a full TextureId::Managed(0) upload"
        );
    }
}
