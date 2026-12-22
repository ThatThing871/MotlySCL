// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Compact floating always-on-top Miniplayer (`Ctrl+M`, top bar, or player bar toggle)
//! with both a compact card view and an ultra-slim Winamp-style Windowshade strip.

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Margin, Rect, Sense, Vec2,
    ViewportCommand,
};

use crate::api::lyrics::{resolve_active_lyric_pair, TrackLyrics};
use crate::artwork::ArtworkCache;
use crate::audio::PlaybackSnapshot;
use crate::i18n::{tr, Language};
use crate::models::Track;
use crate::ui::icons::{
    paint_heart, paint_lucide, paint_pause, paint_play, LUCIDE_CHEVRON_DOWN, LUCIDE_CHEVRON_UP,
    LUCIDE_MIC, LUCIDE_PIP, LUCIDE_SKIP_BACK, LUCIDE_SKIP_FORWARD, LUCIDE_X,
};
use crate::ui::theme::{
    anim_bool, format_duration_secs, glass, lerp_color, regular, semibold, with_dark_surface,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::ui::widgets::{
    attach_like_hover, effective_track_like, paint_artwork_active, paint_liquid_glass_panel,
    text_elided,
};

/// Visual density mode for the floating Miniplayer window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MiniplayerLayout {
    /// Compact floating card with cover art, controls, like button, and progress bar.
    #[default]
    Card,
    /// Ultra-slim single-row Winamp Windowshade strip.
    Shade,
}

impl MiniplayerLayout {
    pub const FULL_MIN_SIZE: [f32; 2] = [620.0, 400.0];
    pub const CARD_MIN_SIZE: [f32; 2] = [320.0, 124.0];
    pub const CARD_DEFAULT_SIZE: [f32; 2] = [380.0, 134.0];
    pub const CARD_LYRICS_EXTRA_H: f32 = 46.0;
    pub const SHADE_MIN_SIZE: [f32; 2] = [320.0, 52.0];
    pub const SHADE_DEFAULT_SIZE: [f32; 2] = [400.0, 56.0];

    /// Returns `(min_inner_size, default_inner_size)` for this layout without lyrics strip.
    #[cfg(test)]
    pub const fn window_sizes(self) -> (Vec2, Vec2) {
        self.window_sizes_with_lyrics(false)
    }

    /// Returns `(min_inner_size, default_inner_size)` for this layout, expanding the Card height
    /// cleanly when compact 1-2 line lyrics are enabled (Shade stays ultra-slim).
    pub const fn window_sizes_with_lyrics(self, show_lyrics: bool) -> (Vec2, Vec2) {
        match self {
            Self::Card => {
                let extra = if show_lyrics {
                    Self::CARD_LYRICS_EXTRA_H
                } else {
                    0.0
                };
                (
                    vec2(Self::CARD_MIN_SIZE[0], Self::CARD_MIN_SIZE[1] + extra),
                    vec2(
                        Self::CARD_DEFAULT_SIZE[0],
                        Self::CARD_DEFAULT_SIZE[1] + extra,
                    ),
                )
            }
            Self::Shade => (
                vec2(Self::SHADE_MIN_SIZE[0], Self::SHADE_MIN_SIZE[1]),
                vec2(Self::SHADE_DEFAULT_SIZE[0], Self::SHADE_DEFAULT_SIZE[1]),
            ),
        }
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::Card => Self::Shade,
            Self::Shade => Self::Card,
        }
    }
}

pub struct MiniplayerProps<'a> {
    pub artwork: &'a mut ArtworkCache,
    pub current_track: Option<&'a Track>,
    pub snap: &'a PlaybackSnapshot,
    pub volume: f32,
    pub layout: MiniplayerLayout,
    pub lyrics_enabled: bool,
    pub show_lyrics: bool,
    pub lyrics: Option<&'a TrackLyrics>,
    pub lyrics_busy: bool,
    pub lyrics_offset_secs: f64,
    pub accent: Color32,
    pub dominant_tint: Color32,
    pub lang: Language,
}

#[derive(Default)]
pub struct MiniplayerAction {
    pub toggle_play: bool,
    pub next: bool,
    pub prev: bool,
    pub seek_secs: Option<f64>,
    pub volume_changed: Option<f32>,
    pub toggle_like: Option<(u64, bool)>,
    pub toggle_lyrics: bool,
    pub toggle_shade: bool,
    pub exit_miniplayer: bool,
    pub copy_link: Option<String>,
    pub next_lyric_change_secs: Option<f64>,
}

pub fn render_miniplayer(ctx: &egui::Context, props: MiniplayerProps<'_>) -> MiniplayerAction {
    with_dark_surface(|| match props.layout {
        MiniplayerLayout::Card => render_card(ctx, props),
        MiniplayerLayout::Shade => render_shade(ctx, props),
    })
}

fn close_tip(lang: Language) -> &'static str {
    match lang {
        Language::Vietnamese => "Đóng / Ẩn",
        Language::German => "Schließen",
        Language::Russian => "Закрыть",
        Language::Spanish => "Cerrar",
        Language::ChineseSimplified => "关闭",
        Language::English => "Close",
    }
}

fn expand_tip(lang: Language) -> std::borrow::Cow<'static, str> {
    crate::i18n::keys(match lang {
        Language::Vietnamese => "Mở rộng cửa sổ đầy đủ (Ctrl+M)",
        Language::German => "Vollbildfenster öffnen (Ctrl+M)",
        Language::Russian => "Развернуть окно (Ctrl+M)",
        Language::Spanish => "Expandir ventana completa (Ctrl+M)",
        Language::ChineseSimplified => "展开完整窗口 (Ctrl+M)",
        Language::English => "Expand to full window (Ctrl+M)",
    })
}

fn shade_tip(lang: Language, shaded: bool) -> &'static str {
    if shaded {
        match lang {
            Language::Vietnamese => "Mở thẻ Miniplayer (nhấp đúp)",
            Language::German => "Miniplayer-Karte erweitern (Doppelklick)",
            Language::Russian => "Развернуть карточку (двойной клик)",
            Language::Spanish => "Expandir tarjeta mini (doble clic)",
            Language::ChineseSimplified => "展开迷你卡片（双击）",
            Language::English => "Expand to Mini Card (double-click)",
        }
    } else {
        match lang {
            Language::Vietnamese => "Thu gọn thanh mảnh kiểu Winamp (nhấp đúp)",
            Language::German => "Kompakte Leiste im Winamp-Stil (Doppelklick)",
            Language::Russian => "Свернуть в полоску как в Winamp (двойной клик)",
            Language::Spanish => "Barra ultra compacta estilo Winamp (doble clic)",
            Language::ChineseSimplified => "收起为 Winamp 精简条（双击）",
            Language::English => "Roll up to Winamp shade bar (double-click)",
        }
    }
}

fn lyrics_tip(lang: Language, active: bool) -> &'static str {
    if active {
        match lang {
            Language::Vietnamese => "Ẩn lời bài hát trên Miniplayer",
            Language::German => "Songtext im Miniplayer ausblenden",
            Language::Russian => "Скрыть текст песни в мини-плеере",
            Language::Spanish => "Ocultar letra en el minireproductor",
            Language::ChineseSimplified => "隐藏迷你播放器歌词",
            Language::English => "Hide Miniplayer lyrics",
        }
    } else {
        match lang {
            Language::Vietnamese => "Hiện 1-2 dòng lời bài hát trên Miniplayer",
            Language::German => "1-2 Zeilen Songtext im Miniplayer anzeigen",
            Language::Russian => "Показать 1-2 строки текста в мини-плеере",
            Language::Spanish => "Mostrar 1-2 líneas de letra en el minireproductor",
            Language::ChineseSimplified => "在迷你播放器中显示 1-2 行歌词",
            Language::English => "Show 1-2 lines of lyrics in Miniplayer",
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_mini_like_button(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    track: &Track,
    center: egui::Pos2,
    hit_size: f32,
    icon_size: f32,
    id_key: &str,
    accent: Color32,
    lang: Language,
    action: &mut MiniplayerAction,
) {
    let (liked, likes_count) = effective_track_like(track);
    let s = tr(lang);
    let hresp = attach_like_hover(
        ui.interact(
            Rect::from_center_size(center, Vec2::splat(hit_size)),
            Id::new(id_key),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand),
        likes_count,
        if liked { s.unlike_tip } else { s.like_tip },
    );
    paint_heart(
        ctx,
        ui.painter(),
        center,
        icon_size,
        liked,
        if liked { accent } else { TEXT_SECONDARY },
    );
    if hresp.clicked() {
        action.toggle_like = Some((track.id, !liked));
    }
}

fn apply_scroll_volume(
    ctx: &egui::Context,
    ui: &egui::Ui,
    card: Rect,
    current_volume: f32,
    action: &mut MiniplayerAction,
) {
    if ui.rect_contains_pointer(card) {
        let dy = ctx.input(|i| i.raw_scroll_delta.y);
        if dy.abs() > 0.1 {
            let nv = (current_volume + dy.signum() * 0.05).clamp(0.0, 1.0);
            if (nv - current_volume).abs() > 0.001 {
                action.volume_changed = Some(nv);
            }
        }
    }
}

fn render_card(ctx: &egui::Context, props: MiniplayerProps<'_>) -> MiniplayerAction {
    let mut action = MiniplayerAction::default();
    let frame = egui::Frame::NONE
        .fill(Color32::TRANSPARENT)
        .inner_margin(Margin::same(6));

    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let card = ui.max_rect();
        paint_liquid_glass_panel(ui.painter(), card, 18, 224, props.dominant_tint, false);

        // Draggable background; double-click rolls up into Winamp Windowshade strip.
        let drag_resp = ui.interact(card, Id::new("motly_mini_drag"), Sense::click_and_drag());
        if drag_resp.double_clicked() {
            action.toggle_shade = true;
        } else if drag_resp.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        apply_scroll_volume(ctx, ui, card, props.volume, &mut action);

        let inner = card.shrink2(vec2(12.0, 10.0));
        let art_size = 64.0;
        let art_rect = Rect::from_min_size(inner.min, Vec2::splat(art_size));

        if let Some(track) = props.current_track {
            paint_artwork_active(
                ui,
                props.artwork,
                track
                    .artwork_url
                    .as_deref()
                    .or(track.artist_avatar_url.as_deref()),
                art_rect,
                12.0,
            );
        } else {
            ui.painter()
                .rect_filled(art_rect, CornerRadius::same(12), glass(0.08));
        }

        // Top-right Shade, Expand, & Close buttons
        let close_r = Rect::from_min_size(pos2(inner.right() - 24.0, inner.top()), Vec2::splat(24.0));
        let close_resp = ui
            .interact(close_r, Id::new("motly_mini_close"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(close_tip(props.lang));
        if close_resp.hovered() {
            ui.painter()
                .circle_filled(close_r.center(), 11.0, Color32::from_rgb(0xE8, 0x11, 0x23));
        }
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_X,
            close_r.center(),
            12.0,
            if close_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if close_resp.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }

        let expand_r =
            Rect::from_min_size(pos2(close_r.left() - 26.0, inner.top()), Vec2::splat(24.0));
        let exp_tip = expand_tip(props.lang);
        let expand_resp = ui
            .interact(expand_r, Id::new("motly_mini_expand"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(exp_tip.as_ref());
        if expand_resp.hovered() {
            ui.painter().circle_filled(expand_r.center(), 11.0, glass(0.14));
        }
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_PIP,
            expand_r.center(),
            13.0,
            if expand_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if expand_resp.clicked() {
            action.exit_miniplayer = true;
        }

        let shade_r =
            Rect::from_min_size(pos2(expand_r.left() - 26.0, inner.top()), Vec2::splat(24.0));
        let shade_resp = ui
            .interact(shade_r, Id::new("motly_mini_shade"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(shade_tip(props.lang, false));
        if shade_resp.hovered() {
            ui.painter().circle_filled(shade_r.center(), 11.0, glass(0.14));
        }
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_CHEVRON_UP,
            shade_r.center(),
            14.0,
            if shade_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if shade_resp.clicked() {
            action.toggle_shade = true;
        }

        let mut controls_left = shade_r.left();
        if props.lyrics_enabled {
            let lyrics_r =
                Rect::from_min_size(pos2(shade_r.left() - 26.0, inner.top()), Vec2::splat(24.0));
            let lyr_resp = ui
                .interact(lyrics_r, Id::new("motly_mini_lyrics"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(lyrics_tip(props.lang, props.show_lyrics));
            if props.show_lyrics {
                ui.painter()
                    .circle_filled(lyrics_r.center(), 11.0, props.accent.gamma_multiply(0.22));
            } else if lyr_resp.hovered() {
                ui.painter().circle_filled(lyrics_r.center(), 11.0, glass(0.14));
            }
            paint_lucide(
                ctx,
                ui.painter(),
                LUCIDE_MIC,
                lyrics_r.center(),
                13.0,
                if props.show_lyrics {
                    props.accent
                } else if lyr_resp.hovered() {
                    Color32::WHITE
                } else {
                    TEXT_SECONDARY
                },
            );
            if props.show_lyrics {
                ui.painter().circle_filled(
                    pos2(lyrics_r.center().x, lyrics_r.bottom() - 2.0),
                    1.6,
                    props.accent,
                );
            }
            if lyr_resp.clicked() {
                action.toggle_lyrics = true;
            }
            controls_left = lyrics_r.left();
        }

        // Track title & artist
        let text_left = art_rect.right() + 12.0;
        let text_w = (controls_left - text_left - 6.0).max(52.0);
        if let Some(track) = props.current_track {
            text_elided(
                ui,
                pos2(text_left, inner.top() + 4.0),
                &track.title,
                semibold(13.5),
                TEXT_PRIMARY,
                text_w,
            );
            text_elided(
                ui,
                pos2(text_left, inner.top() + 22.0),
                &track.artist,
                regular(11.5),
                TEXT_SECONDARY,
                text_w,
            );
        } else {
            text_elided(
                ui,
                pos2(text_left, inner.top() + 14.0),
                "MotlySCL Mini",
                semibold(13.5),
                TEXT_MUTED,
                text_w,
            );
        }

        // Transport controls row (Prev, Play/Pause, Next, Like)
        let ctrl_y = inner.top() + 52.0;
        let play_c = pos2(text_left + 44.0, ctrl_y);
        let prev_c = pos2(text_left + 12.0, ctrl_y);
        let next_c = pos2(text_left + 76.0, ctrl_y);

        // Prev
        let prev_resp = ui
            .interact(
                Rect::from_center_size(prev_c, Vec2::splat(26.0)),
                Id::new("mini_prev"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_SKIP_BACK,
            prev_c,
            15.0,
            if prev_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if prev_resp.clicked() {
            action.prev = true;
        }

        // Play / Pause circle
        let play_resp = ui
            .interact(
                Rect::from_center_size(play_c, Vec2::splat(30.0)),
                Id::new("mini_play"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let ph = anim_bool(ctx, play_resp.id.with("h"), play_resp.hovered(), 0.12);
        ui.painter().circle_filled(
            play_c,
            14.0 + 1.0 * ph,
            lerp_color(props.accent, Color32::WHITE, 0.15 * ph),
        );
        if props.snap.is_playing {
            paint_pause(ui.painter(), play_c, 12.0, Color32::BLACK);
        } else {
            paint_play(ui.painter(), play_c + vec2(1.0, 0.0), 12.0, Color32::BLACK);
        }
        if play_resp.clicked() {
            action.toggle_play = true;
        }

        // Next
        let next_resp = ui
            .interact(
                Rect::from_center_size(next_c, Vec2::splat(26.0)),
                Id::new("mini_next"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_SKIP_FORWARD,
            next_c,
            15.0,
            if next_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if next_resp.clicked() {
            action.next = true;
        }

        // Overflow menu (⋮)
        let more_c = pos2(
            if props.current_track.is_some() {
                inner.right() - 42.0
            } else {
                inner.right() - 16.0
            },
            ctrl_y,
        );
        let more_r = Rect::from_center_size(more_c, Vec2::splat(24.0));
        let more_resp = ui
            .interact(more_r, Id::new("mini_more_btn"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if more_resp.hovered() {
            ui.painter().circle_filled(more_c, 11.0, glass(0.14));
        }
        let dot_col = if more_resp.hovered() {
            Color32::WHITE
        } else {
            TEXT_SECONDARY
        };
        for dy in [-4.0_f32, 0.0, 4.0] {
            ui.painter()
                .circle_filled(more_c + vec2(0.0, dy), 1.35, dot_col);
        }
        egui::Popup::menu(&more_resp).show(|ui| {
            let s = tr(props.lang);
            ui.set_min_width(176.0);
            let max_menu_h = (ctx.content_rect().height() - 16.0).max(80.0);
            egui::ScrollArea::vertical()
                .max_height(max_menu_h)
                .show(ui, |ui| {
                    if ui.button(expand_tip(props.lang).as_ref()).clicked() {
                        action.exit_miniplayer = true;
                        ui.close();
                    }
                    if ui.button(shade_tip(props.lang, false)).clicked() {
                        action.toggle_shade = true;
                        ui.close();
                    }
                    if props.lyrics_enabled
                        && ui
                            .button(lyrics_tip(props.lang, props.show_lyrics))
                            .clicked()
                    {
                        action.toggle_lyrics = true;
                        ui.close();
                    }
                    if let Some(track) = props.current_track {
                        ui.separator();
                        let (liked, _) = effective_track_like(track);
                        if ui
                            .button(if liked { s.unlike_tip } else { s.like_tip })
                            .clicked()
                        {
                            action.toggle_like = Some((track.id, !liked));
                            ui.close();
                        }
                        if let Some(url) = track.permalink_url.as_deref().filter(|u| !u.is_empty())
                        {
                            if ui.button(s.ctx_copy_link).clicked() {
                                action.copy_link = Some(url.to_string());
                                ui.close();
                            }
                        }
                    }
                });
        });

        // Like heart
        if let Some(track) = props.current_track {
            paint_mini_like_button(
                ctx,
                ui,
                track,
                pos2(inner.right() - 16.0, ctrl_y),
                26.0,
                14.5,
                "mini_like",
                props.accent,
                props.lang,
                &mut action,
            );
        }

        // Bottom interactive progress bar + time
        let dur = props.snap.duration_secs.max(0.0);
        let pos = props.snap.position_secs.clamp(0.0, dur.max(1.0));
        let bar_y = inner.bottom() - 12.0;

        // Compact 1-2 line lyrics strip (only drawn when there is room above the progress bar,
        // and strictly clipped so the next line never peeks outside).
        let lyrics_top = art_rect.bottom() + 8.0;
        let lyrics_bottom = bar_y - 10.0;
        if props.lyrics_enabled && props.show_lyrics && lyrics_bottom >= lyrics_top + 18.0 {
            let lyrics_rect = Rect::from_min_max(
                pos2(inner.left(), lyrics_top),
                pos2(inner.right(), lyrics_bottom),
            );
            ui.painter()
                .rect_filled(lyrics_rect, CornerRadius::same(8), glass(0.055));
            let s = tr(props.lang);
            let inner_l = lyrics_rect.shrink2(vec2(8.0, 4.0));
            let clip_ui_rect = lyrics_rect.shrink2(vec2(4.0, 2.0));
            let (line1, line2, is_muted) = if props.current_track.is_none() {
                ("♪", None, true)
            } else if let Some(lyr) = props.lyrics {
                if lyr.instrumental {
                    (s.lyrics_instrumental, None, true)
                } else if let Some(snippet) =
                    resolve_active_lyric_pair(lyr, pos, props.lyrics_offset_secs)
                {
                    action.next_lyric_change_secs = snippet.next_change_secs;
                    (snippet.current, snippet.next, false)
                } else {
                    (s.lyrics_not_found, None, true)
                }
            } else if props.lyrics_busy {
                (s.lyrics_searching, None, true)
            } else {
                (s.lyrics_not_found, None, true)
            };

            let mut clipped = ui.new_child(egui::UiBuilder::new().max_rect(clip_ui_rect));
            clipped.set_clip_rect(clip_ui_rect);
            let lw = inner_l.width().max(40.0);
            if let Some(next_l) = line2 {
                text_elided(
                    &clipped,
                    pos2(inner_l.left(), inner_l.top()),
                    line1,
                    semibold(11.8),
                    if is_muted { TEXT_MUTED } else { TEXT_PRIMARY },
                    lw,
                );
                text_elided(
                    &clipped,
                    pos2(inner_l.left(), inner_l.top() + 16.5),
                    next_l,
                    regular(10.5),
                    TEXT_SECONDARY.gamma_multiply(0.75),
                    lw,
                );
            } else {
                text_elided(
                    &clipped,
                    pos2(inner_l.left(), inner_l.center().y - 7.0),
                    line1,
                    semibold(11.8),
                    if is_muted { TEXT_MUTED } else { TEXT_PRIMARY },
                    lw,
                );
            }
        }
        let bar_rect = Rect::from_min_max(
            pos2(inner.left(), bar_y - 6.0),
            pos2(inner.right() - 78.0, bar_y + 6.0),
        );
        let seek_resp = ui
            .interact(bar_rect, Id::new("mini_seek"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        let track_r = Rect::from_center_size(bar_rect.center(), vec2(bar_rect.width(), 4.0));
        ui.painter()
            .rect_filled(track_r, CornerRadius::same(2), glass(0.14));
        if dur > 0.1 {
            let frac = (pos / dur).clamp(0.0, 1.0) as f32;
            let fill = Rect::from_min_size(track_r.min, vec2(track_r.width() * frac, 4.0));
            ui.painter()
                .rect_filled(fill, CornerRadius::same(2), props.accent);
            if let Some(pt) = seek_resp.interact_pointer_pos() {
                if seek_resp.clicked() || seek_resp.drag_stopped() {
                    let nf = ((pt.x - track_r.left()) / track_r.width().max(1.0)).clamp(0.0, 1.0);
                    action.seek_secs = Some(f64::from(nf) * dur);
                }
            }
            ui.painter().text(
                pos2(inner.right(), bar_y),
                Align2::RIGHT_CENTER,
                format!("{} / {}", format_duration_secs(pos), format_duration_secs(dur)),
                regular(10.5),
                TEXT_SECONDARY,
            );
        }
    });

    action
}

fn render_shade(ctx: &egui::Context, props: MiniplayerProps<'_>) -> MiniplayerAction {
    let mut action = MiniplayerAction::default();
    let frame = egui::Frame::NONE
        .fill(Color32::TRANSPARENT)
        .inner_margin(Margin::same(4));

    egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
        let card = ui.max_rect();
        paint_liquid_glass_panel(ui.painter(), card, 14, 228, props.dominant_tint, false);

        // Draggable strip; double-click expands back into Mini Card.
        let drag_resp = ui.interact(card, Id::new("motly_shade_drag"), Sense::click_and_drag());
        if drag_resp.double_clicked() {
            action.toggle_shade = true;
        } else if drag_resp.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        apply_scroll_volume(ctx, ui, card, props.volume, &mut action);

        let inner = card.shrink2(vec2(10.0, 5.0));
        let cy = card.top() + (card.height() - 6.0) * 0.5;

        // Compact 30×30 rounded cover art
        let art_size = 30.0;
        let art_rect =
            Rect::from_center_size(pos2(inner.left() + art_size * 0.5, cy), Vec2::splat(art_size));
        if let Some(track) = props.current_track {
            paint_artwork_active(
                ui,
                props.artwork,
                track
                    .artwork_url
                    .as_deref()
                    .or(track.artist_avatar_url.as_deref()),
                art_rect,
                8.0,
            );
        } else {
            ui.painter()
                .rect_filled(art_rect, CornerRadius::same(8), glass(0.08));
        }

        // Right-aligned window controls: Unshade, Expand, Close
        let close_c = pos2(inner.right() - 11.0, cy);
        let close_r = Rect::from_center_size(close_c, Vec2::splat(22.0));
        let close_resp = ui
            .interact(close_r, Id::new("shade_close"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(close_tip(props.lang));
        if close_resp.hovered() {
            ui.painter()
                .circle_filled(close_c, 10.0, Color32::from_rgb(0xE8, 0x11, 0x23));
        }
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_X,
            close_c,
            11.5,
            if close_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if close_resp.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }

        let expand_c = pos2(inner.right() - 35.0, cy);
        let expand_r = Rect::from_center_size(expand_c, Vec2::splat(22.0));
        let exp_tip = expand_tip(props.lang);
        let expand_resp = ui
            .interact(expand_r, Id::new("shade_expand"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(exp_tip.as_ref());
        if expand_resp.hovered() {
            ui.painter().circle_filled(expand_c, 10.0, glass(0.14));
        }
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_PIP,
            expand_c,
            12.0,
            if expand_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if expand_resp.clicked() {
            action.exit_miniplayer = true;
        }

        let unshade_c = pos2(inner.right() - 59.0, cy);
        let unshade_r = Rect::from_center_size(unshade_c, Vec2::splat(22.0));
        let unshade_resp = ui
            .interact(unshade_r, Id::new("shade_unshade"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(shade_tip(props.lang, true));
        if unshade_resp.hovered() {
            ui.painter().circle_filled(unshade_c, 10.0, glass(0.14));
        }
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_CHEVRON_DOWN,
            unshade_c,
            13.0,
            if unshade_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if unshade_resp.clicked() {
            action.toggle_shade = true;
        }

        // Compact transport: Like, Prev, Play/Pause, Next
        let next_c = pos2(inner.right() - 87.0, cy);
        let play_c = pos2(inner.right() - 113.0, cy);
        let prev_c = pos2(inner.right() - 139.0, cy);
        let like_c = pos2(inner.right() - 165.0, cy);

        if let Some(track) = props.current_track {
            paint_mini_like_button(
                ctx,
                ui,
                track,
                like_c,
                22.0,
                12.5,
                "shade_like",
                props.accent,
                props.lang,
                &mut action,
            );
        }

        let prev_resp = ui
            .interact(
                Rect::from_center_size(prev_c, Vec2::splat(22.0)),
                Id::new("shade_prev"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_SKIP_BACK,
            prev_c,
            13.0,
            if prev_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if prev_resp.clicked() {
            action.prev = true;
        }

        let play_resp = ui
            .interact(
                Rect::from_center_size(play_c, Vec2::splat(26.0)),
                Id::new("shade_play"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        let ph = anim_bool(ctx, play_resp.id.with("h"), play_resp.hovered(), 0.12);
        ui.painter().circle_filled(
            play_c,
            12.0 + 0.8 * ph,
            lerp_color(props.accent, Color32::WHITE, 0.15 * ph),
        );
        if props.snap.is_playing {
            paint_pause(ui.painter(), play_c, 10.5, Color32::BLACK);
        } else {
            paint_play(ui.painter(), play_c + vec2(0.8, 0.0), 10.5, Color32::BLACK);
        }
        if play_resp.clicked() {
            action.toggle_play = true;
        }

        let next_resp = ui
            .interact(
                Rect::from_center_size(next_c, Vec2::splat(22.0)),
                Id::new("shade_next"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        paint_lucide(
            ctx,
            ui.painter(),
            LUCIDE_SKIP_FORWARD,
            next_c,
            13.0,
            if next_resp.hovered() {
                Color32::WHITE
            } else {
                TEXT_SECONDARY
            },
        );
        if next_resp.clicked() {
            action.next = true;
        }

        // Track title + artist/time (or active synced lyric line when Miniplayer lyrics are enabled)
        let dur = props.snap.duration_secs.max(0.0);
        let pos = props.snap.position_secs.clamp(0.0, dur.max(1.0));
        let text_left = art_rect.right() + 9.0;
        let controls_edge = if props.current_track.is_some() {
            like_c.x - 14.0
        } else {
            prev_c.x - 14.0
        };
        let text_w = (controls_edge - text_left).max(40.0);
        if let Some(track) = props.current_track {
            text_elided(
                ui,
                pos2(text_left, cy - 13.5),
                &track.title,
                semibold(12.0),
                TEXT_PRIMARY,
                text_w,
            );
            let synced_line = if props.lyrics_enabled && props.show_lyrics {
                props
                    .lyrics
                    .filter(|l| !l.synced.is_empty())
                    .and_then(|l| resolve_active_lyric_pair(l, pos, props.lyrics_offset_secs))
                    .map(|sn| {
                        action.next_lyric_change_secs = sn.next_change_secs;
                        sn.current
                    })
            } else {
                None
            };
            if let Some(lyric_line) = synced_line {
                text_elided(
                    ui,
                    pos2(text_left, cy + 1.0),
                    lyric_line,
                    regular(10.5),
                    lerp_color(TEXT_PRIMARY, props.accent, 0.25),
                    text_w,
                );
            } else {
                let sub: std::borrow::Cow<'_, str> = if dur > 0.1 {
                    std::borrow::Cow::Owned(format!(
                        "{} · {}",
                        track.artist,
                        format_duration_secs(pos)
                    ))
                } else {
                    std::borrow::Cow::Borrowed(&track.artist)
                };
                text_elided(
                    ui,
                    pos2(text_left, cy + 1.0),
                    &sub,
                    regular(10.5),
                    TEXT_SECONDARY,
                    text_w,
                );
            }
        } else {
            text_elided(
                ui,
                pos2(text_left, cy - 6.5),
                "MotlySCL",
                semibold(12.0),
                TEXT_MUTED,
                text_w,
            );
        }

        // Ultra-slim interactive progress strip along the bottom edge
        let bar_y = card.bottom() - 4.0;
        let bar_rect = Rect::from_min_max(
            pos2(card.left() + 14.0, bar_y - 4.0),
            pos2(card.right() - 14.0, bar_y + 4.0),
        );
        let seek_resp = ui
            .interact(bar_rect, Id::new("shade_seek"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        let bar_h = if seek_resp.hovered() || seek_resp.dragged() {
            3.6
        } else {
            2.4
        };
        let track_r = Rect::from_center_size(bar_rect.center(), vec2(bar_rect.width(), bar_h));
        ui.painter()
            .rect_filled(track_r, CornerRadius::same(2), glass(0.14));
        if dur > 0.1 {
            let frac = (pos / dur).clamp(0.0, 1.0) as f32;
            let fill = Rect::from_min_size(track_r.min, vec2(track_r.width() * frac, bar_h));
            ui.painter()
                .rect_filled(fill, CornerRadius::same(2), props.accent);
            if let Some(pt) = seek_resp.interact_pointer_pos() {
                if seek_resp.clicked() || seek_resp.drag_stopped() {
                    let nf = ((pt.x - track_r.left()) / track_r.width().max(1.0)).clamp(0.0, 1.0);
                    action.seek_secs = Some(f64::from(nf) * dur);
                }
            }
        }
    });

    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn miniplayer_layout_toggles_between_card_and_winamp_shade() {
        assert_eq!(MiniplayerLayout::default(), MiniplayerLayout::Card);
        assert_eq!(MiniplayerLayout::Card.toggled(), MiniplayerLayout::Shade);
        assert_eq!(MiniplayerLayout::Shade.toggled(), MiniplayerLayout::Card);
    }

    #[test]
    fn miniplayer_window_sizes_are_ordered_and_compact() {
        let (card_min, card_def) = MiniplayerLayout::Card.window_sizes();
        let (shade_min, shade_def) = MiniplayerLayout::Shade.window_sizes();

        assert!(card_min.x <= card_def.x && card_min.y <= card_def.y);
        assert!(shade_min.x <= shade_def.x && shade_min.y <= shade_def.y);
        assert!(shade_def.y < card_def.y * 0.5);
        assert!(card_def.x < MiniplayerLayout::FULL_MIN_SIZE[0]);
        assert!(card_def.y < MiniplayerLayout::FULL_MIN_SIZE[1]);

        let (card_lyr_min, card_lyr_def) = MiniplayerLayout::Card.window_sizes_with_lyrics(true);
        assert_eq!(
            card_lyr_def.y,
            card_def.y + MiniplayerLayout::CARD_LYRICS_EXTRA_H
        );
        assert!(card_lyr_min.y < card_lyr_def.y);

        // Shade stays ultra-slim even when Miniplayer lyrics are toggled on.
        assert_eq!(
            MiniplayerLayout::Shade.window_sizes_with_lyrics(true),
            (shade_min, shade_def)
        );
    }
}
