// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Immersive `ytm-rs`-style full-stage Now Playing overlay:
//! hides the search bar, sits directly over the full-strength Kawarp blurred cover
//! backdrop with large shadowed album art + metadata on the left and a sleek
//! scrollable Up Next queue panel on the right.

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Rect, ScrollArea, Sense, Ui, Vec2,
};

use crate::api::lyrics::TrackLyrics;
use crate::artwork::ArtworkCache;
use crate::i18n::{tr, view_artist_profile_tip, Language};
use crate::models::{StreamQuality, Track};
use crate::ui::display_text::{display_rich_text, display_tooltip, needs_arabic_layout};
use crate::ui::icons::{
    paint_heart, paint_lucide, LUCIDE_CHEVRON_DOWN, LUCIDE_COPY, LUCIDE_SHUFFLE, LUCIDE_TRASH,
};
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, glass, lerp_color, regular, semibold, with_alpha,
    AMBER_PREVIEW, GREEN_GO, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};
use crate::ui::titlebar::{drag_area, right_controls_width, TITLEBAR_HEIGHT};
use crate::ui::widgets::{
    attach_like_hover, chip_toggle, effective_track_like, paint_artwork_hero,
    paint_liquid_glass_card, paint_spinner, quality_pill, soft_shadow, track_row,
};

pub struct NowPlayingProps<'a> {
    pub artwork: &'a mut ArtworkCache,
    pub current_track: Option<&'a Track>,
    pub current_quality: Option<StreamQuality>,
    pub is_playing: bool,
    pub position_secs: f64,
    pub queue: &'a [Track],
    pub queue_index: Option<usize>,
    pub show_lyrics: &'a mut bool,
    pub enable_lyrics: bool,
    pub enable_radio: bool,
    pub lyrics: Option<&'a TrackLyrics>,
    pub lyrics_busy: bool,
    pub lyrics_error: Option<&'a str>,
    pub compact_rows: bool,
    pub accent: Color32,
    pub time: f64,
    pub slide_t: f32,
    pub frameless: bool,
    pub lang: Language,
}

#[derive(Default)]
pub struct NowPlayingAction {
    pub close: bool,
    pub toggle_like: Option<(u64, bool)>,
    pub copy_link: Option<String>,
    pub play_queue_index: Option<usize>,
    pub remove_queue_index: Option<usize>,
    pub play_next_track: Option<Track>,
    pub move_queue_item: Option<(usize, isize)>,
    pub shuffle_queue: bool,
    pub clear_queue: bool,
    pub open_artist: Option<u64>,
    pub seek_secs: Option<f64>,
    pub fetch_lyrics: bool,
    pub start_radio: bool,
}

pub fn render_now_playing(ui: &mut Ui, props: NowPlayingProps<'_>) -> NowPlayingAction {
    let mut action = NowPlayingAction::default();
    let s = tr(props.lang);
    if !props.enable_lyrics {
        *props.show_lyrics = false;
    }
    let slide_offset = (1.0 - props.slide_t.clamp(0.0, 1.0)) * 30.0;
    let area = ui.max_rect().translate(vec2(0.0, slide_offset));

    // Top drag strip for frameless window (excluding top-right controls)
    let right_reserve = right_controls_width(props.frameless) + 12.0;
    drag_area(
        ui,
        Rect::from_min_size(
            ui.max_rect().min,
            vec2((area.width() - right_reserve).max(80.0), TITLEBAR_HEIGHT),
        ),
        "now_playing",
        props.frameless,
    );

    // ── Header Bar (Close Chevron + Track Context) ───────────────────────────
    let top_pad = 12.0;
    let header_rect = Rect::from_min_size(
        pos2(area.left() + 20.0, area.top() + top_pad),
        vec2((area.width() - 20.0 - right_reserve).max(160.0), 36.0),
    );
    let close_rect = Rect::from_min_size(header_rect.min, Vec2::splat(34.0));
    let close_resp = ui
        .interact(close_rect, Id::new("motly_np_close"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(s.close_now_playing_esc_tip);
    let ch = anim_bool(
        ui.ctx(),
        close_resp.id.with("h"),
        close_resp.hovered(),
        0.14,
    );
    ui.painter()
        .circle_filled(close_rect.center(), 17.0, glass(0.08 + 0.08 * ch));
    paint_lucide(
        ui.ctx(),
        ui.painter(),
        LUCIDE_CHEVRON_DOWN,
        close_rect.center(),
        18.0,
        lerp_color(TEXT_SECONDARY, Color32::WHITE, ch),
    );
    if close_resp.clicked() {
        action.close = true;
    }
    ui.painter().text(
        pos2(close_rect.right() + 12.0, close_rect.center().y),
        Align2::LEFT_CENTER,
        s.now_playing_upper,
        semibold(11.5),
        TEXT_MUTED,
    );

    let Some(track) = props.current_track else {
        ui.add_space(120.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new(s.nothing_playing)
                    .font(semibold(18.0))
                    .color(TEXT_PRIMARY),
            );
        });
        return action;
    };

    // ── Two-Column Immersive Stage (or Segmented Narrow View) ────────────────
    let pad_x = if area.width() < 700.0 { 16.0 } else { 36.0 };
    let mut content = Rect::from_min_max(
        pos2(area.left() + pad_x, header_rect.bottom() + 14.0),
        pos2(area.right() - pad_x, area.bottom() - 16.0),
    );
    let wide = content.width() >= 760.0;

    // Narrow mode switcher: Player | Up Next | Lyrics so all panels remain accessible at 620×400
    let mut narrow_mode = 0u8;
    if !wide {
        let mode_id = Id::new("motly_np_narrow_mode");
        let prev_lyr_id = Id::new("motly_np_prev_show_lyrics");
        narrow_mode = ui.ctx().data_mut(|d| {
            let prev_lyr = d.get_temp::<bool>(prev_lyr_id).unwrap_or(false);
            let mut m = d.get_temp::<u8>(mode_id).unwrap_or(if *props.show_lyrics { 2 } else { 0 });
            if *props.show_lyrics && !prev_lyr {
                m = 2;
            }
            if !props.enable_lyrics && m == 2 {
                m = 0;
            }
            d.insert_temp(prev_lyr_id, *props.show_lyrics);
            d.insert_temp(mode_id, m);
            m
        });

        let bar_rect = Rect::from_min_size(content.min, vec2(content.width(), 34.0));
        let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar_rect));
        bar_ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let mut next_mode = narrow_mode;
            if chip_toggle(ui, s.now_playing_tab, narrow_mode == 0, props.accent).clicked() {
                next_mode = 0;
            }
            let queue_lbl = format!("{} · {}", s.up_next, props.queue.len());
            if chip_toggle(ui, &queue_lbl, narrow_mode == 1, props.accent).clicked() {
                next_mode = 1;
                *props.show_lyrics = false;
            }
            if props.enable_lyrics
                && chip_toggle(ui, s.lyrics_tab, narrow_mode == 2, props.accent).clicked()
            {
                next_mode = 2;
                *props.show_lyrics = true;
                if props.lyrics.is_none() && !props.lyrics_busy {
                    action.fetch_lyrics = true;
                }
            }
            if next_mode != narrow_mode {
                narrow_mode = next_mode;
                ui.ctx().data_mut(|d| d.insert_temp(mode_id, next_mode));
            }
        });
        content = Rect::from_min_max(pos2(content.left(), bar_rect.bottom() + 8.0), content.max);
    }

    let show_left = wide || narrow_mode == 0;
    let show_right = wide || narrow_mode != 0;

    let left_w = if wide {
        (content.width() * 0.48).clamp(300.0, 460.0)
    } else {
        content.width()
    };

    let left_rect = Rect::from_min_size(content.min, vec2(left_w, content.height()));
    if show_left {
        let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(left_rect));
        ScrollArea::vertical()
            .id_salt("motly_np_left_scroll")
            .auto_shrink([false, false])
            .show(&mut left_ui, |ui| {
                ui.vertical_centered(|ui| {
                    let base_art = (left_rect.width() - 32.0)
                        .min(left_rect.height() - 145.0)
                        .clamp(84.0, 356.0);
                    // Subtle pause/play artwork scale breathing (soundcloud_mod .np-cover.is-paused)
                    let play_scale_t = ease_out_cubic(anim_bool(
                        ui.ctx(),
                        Id::new("motly_np_art_breathe"),
                        props.is_playing,
                        0.30,
                    ));
                    let art_side = base_art * (0.95 + 0.05 * play_scale_t);
                    let top_gap = ((left_rect.height() - art_side - 140.0) * 0.35).max(4.0);
                    ui.add_space(top_gap);

                    let (art_rect, _) = ui.allocate_exact_size(Vec2::splat(art_side), Sense::hover());
                    soft_shadow(ui.painter(), art_rect, 20.0, 34.0, 0.56);
                    paint_artwork_hero(
                        ui,
                        props.artwork,
                        track
                            .artwork_url
                            .as_deref()
                            .or(track.artist_avatar_url.as_deref()),
                        art_rect,
                        20.0,
                    );

                    ui.add_space(if art_side < 140.0 { 10.0 } else { 16.0 });
                    ui.add(
                        egui::Label::new(display_rich_text(
                            ui,
                            &track.title,
                            bold(if art_side < 140.0 { 18.0 } else { 21.0 }),
                            TEXT_PRIMARY,
                        ))
                        .wrap(),
                    );
                    ui.add_space(4.0);
                    if let Some(aid) = track.artist_id.filter(|&id| id > 0) {
                        let resp =
                            ui.add(
                                egui::Label::new(display_rich_text(
                                    ui,
                                    &track.artist,
                                    regular(14.5),
                                    TEXT_SECONDARY,
                                ))
                                .sense(Sense::click()),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand);
                        let resp = display_tooltip(
                            resp,
                            &view_artist_profile_tip(props.lang, &track.artist),
                        );
                        if resp.hovered() {
                            ui.painter().line_segment(
                                [
                                    pos2(resp.rect.left(), resp.rect.bottom() - 1.0),
                                    pos2(resp.rect.right(), resp.rect.bottom() - 1.0),
                                ],
                                egui::Stroke::new(1.0_f32, with_alpha(props.accent, 0.8)),
                            );
                        }
                        if resp.clicked() {
                            action.open_artist = Some(aid);
                        }
                    } else {
                        ui.label(display_rich_text(
                            ui,
                            &track.artist,
                            regular(14.5),
                            TEXT_SECONDARY,
                        ));
                    }
                    if let Some(age) = track
                        .created_at
                        .as_deref()
                        .and_then(|ts| crate::time_fmt::format_relative_upload_age(ts, props.lang))
                    {
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(age)
                                .font(regular(12.0))
                                .color(TEXT_MUTED),
                        );
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        let group_w = 180.0;
                        let pad = ((ui.available_width() - group_w) * 0.5).max(0.0);
                        ui.add_space(pad);

                        // Quality / Preview / Go+ pill
                        if let Some(q) = props.current_quality {
                            let pill_w = if q.is_preview() { 92.0 } else { 66.0 };
                            let (qr, qresp) = ui.allocate_exact_size(vec2(pill_w, 26.0), Sense::hover());
                            quality_pill(
                                ui.painter(),
                                pos2(qr.left(), qr.center().y),
                                q,
                                props.accent,
                            );
                            if q.is_preview() {
                                qresp.on_hover_text(s.preview_badge_tip);
                            }
                        } else if track.is_go_plus {
                            let (qr, _) = ui.allocate_exact_size(vec2(48.0, 26.0), Sense::hover());
                            ui.painter()
                                .rect_filled(qr, CornerRadius::same(6), with_alpha(GREEN_GO, 0.16));
                            ui.painter().text(
                                qr.center(),
                                Align2::CENTER_CENTER,
                                "GO+",
                                bold(10.0),
                                GREEN_GO,
                            );
                        }

                        // Like action button
                        let (liked, likes_count) = effective_track_like(track);
                        let (lr, lresp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        let lresp = attach_like_hover(
                            lresp.on_hover_cursor(CursorIcon::PointingHand),
                            likes_count,
                            if liked {
                                s.unlike_track_tip
                            } else {
                                s.like_track_tip
                            },
                        );
                        let lh = anim_bool(ui.ctx(), lresp.id.with("h"), lresp.hovered(), 0.14);
                        ui.painter()
                            .circle_filled(lr.center(), 17.0, glass(0.08 + 0.08 * lh));
                        paint_heart(
                            ui.ctx(),
                            ui.painter(),
                            lr.center(),
                            16.0,
                            liked,
                            if liked {
                                props.accent
                            } else {
                                lerp_color(TEXT_SECONDARY, Color32::WHITE, lh)
                            },
                        );
                        if lresp.clicked() {
                            action.toggle_like = Some((track.id, !liked));
                        }

                        // Copy link button
                        if let Some(ref url) = track.permalink_url {
                            let (cr, cresp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                            let cresp = cresp
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(s.copy_sc_link_tip);
                            let ch = anim_bool(ui.ctx(), cresp.id.with("h"), cresp.hovered(), 0.14);
                            ui.painter()
                                .circle_filled(cr.center(), 17.0, glass(0.08 + 0.08 * ch));
                            paint_lucide(
                                ui.ctx(),
                                ui.painter(),
                                LUCIDE_COPY,
                                cr.center(),
                                15.5,
                                lerp_color(TEXT_SECONDARY, Color32::WHITE, ch),
                            );
                            if cresp.clicked() {
                                action.copy_link = Some(url.clone());
                            }
                        }
                    });

                    if props.current_quality.is_some_and(StreamQuality::is_preview) {
                        ui.add_space(10.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(s.preview_now_playing_note)
                                    .font(semibold(11.5))
                                    .color(AMBER_PREVIEW),
                            )
                            .wrap(),
                        );
                    }
                    ui.add_space(12.0);
                });
            });
    }

    // ── Right Column: Up Next / Synced Lyrics Liquid Glass Panel ─────────────
    if show_right {
        let right_rect = if wide {
            Rect::from_min_max(pos2(left_rect.right() + 28.0, content.top()), content.max)
        } else {
            content
        };
        paint_liquid_glass_card(ui.painter(), right_rect, 18, 0.25, None);

        let inner = right_rect.shrink2(vec2(14.0, 12.0));
        let mut rui = ui.new_child(egui::UiBuilder::new().max_rect(inner));
        rui.horizontal(|ui| {
            if wide {
                let queue_lbl = format!("{}  ·  {}", s.up_next, props.queue.len());
                if chip_toggle(ui, &queue_lbl, !*props.show_lyrics, props.accent).clicked() {
                    *props.show_lyrics = false;
                }
                if props.enable_lyrics
                    && chip_toggle(ui, s.lyrics_tab, *props.show_lyrics, props.accent).clicked()
                {
                    *props.show_lyrics = true;
                    if props.lyrics.is_none() && !props.lyrics_busy {
                        action.fetch_lyrics = true;
                    }
                }
            }
            if !*props.show_lyrics {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (tr_r, tresp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    let tresp = tresp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(s.clear_queue_tip);
                    let th = anim_bool(ui.ctx(), tresp.id.with("h"), tresp.hovered(), 0.12);
                    if th > 0.01 {
                        ui.painter()
                            .circle_filled(tr_r.center(), 14.0, glass(0.10 * th));
                    }
                    paint_lucide(
                        ui.ctx(),
                        ui.painter(),
                        LUCIDE_TRASH,
                        tr_r.center(),
                        14.5,
                        lerp_color(TEXT_SECONDARY, Color32::WHITE, th),
                    );
                    if tresp.clicked() {
                        action.clear_queue = true;
                    }

                    ui.add_space(4.0);
                    let (sr, sresp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    let sresp = sresp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(s.shuffle_upcoming_tip);
                    let sh = anim_bool(ui.ctx(), sresp.id.with("h"), sresp.hovered(), 0.12);
                    if sh > 0.01 {
                        ui.painter()
                            .circle_filled(sr.center(), 14.0, glass(0.10 * sh));
                    }
                    paint_lucide(
                        ui.ctx(),
                        ui.painter(),
                        LUCIDE_SHUFFLE,
                        sr.center(),
                        14.5,
                        lerp_color(TEXT_SECONDARY, Color32::WHITE, sh),
                    );
                    if sresp.clicked() {
                        action.shuffle_queue = true;
                    }

                    if props.enable_radio {
                        ui.add_space(4.0);
                        if chip_toggle(ui, "Radio", false, props.accent).clicked() {
                            action.start_radio = true;
                        }
                    }
                });
            }
        });

        rui.add_space(8.0);
        if *props.show_lyrics {
            if props.lyrics_busy {
                rui.add_space(32.0);
                rui.vertical_centered(|ui| {
                    let (sr, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                    paint_spinner(ui.painter(), sr.center(), 10.0, props.time, props.accent);
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(s.lyrics_searching)
                            .font(regular(13.0))
                            .color(TEXT_SECONDARY),
                    );
                });
            } else if let Some(lyr) = props.lyrics {
                if lyr.instrumental {
                    rui.add_space(40.0);
                    rui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(s.lyrics_instrumental)
                                .font(semibold(16.0))
                                .color(TEXT_SECONDARY),
                        );
                    });
                } else if !lyr.synced.is_empty() {
                    let active_idx = lyr
                        .synced
                        .iter()
                        .rposition(|l| l.time_secs <= props.position_secs + 0.25);
                    ScrollArea::vertical()
                        .id_salt(("motly_np_lyrics", lyr.track_id))
                        .auto_shrink([false, false])
                        .show(&mut rui, |ui| {
                            ui.add_space(12.0);
                            for (i, line) in lyr.synced.iter().enumerate() {
                                let is_active = active_idx == Some(i);
                                let is_past = active_idx.is_some_and(|a| i < a);
                                let col = if is_active {
                                    Color32::WHITE
                                } else if is_past {
                                    TEXT_MUTED
                                } else {
                                    TEXT_SECONDARY
                                };
                                let font = if is_active {
                                    bold(19.0)
                                } else {
                                    semibold(15.5)
                                };
                                let shaped = needs_arabic_layout(&line.text);
                                let selectable = !shaped && ui.style().interaction.selectable_labels;
                                let resp = ui
                                    .add(
                                        egui::Label::new(display_rich_text(
                                            ui, &line.text, font, col,
                                        ))
                                        .wrap()
                                        .selectable(selectable)
                                        .sense(Sense::click()),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand);
                                if shaped {
                                    resp.context_menu(|ui| {
                                        if ui.button(s.lyrics_copy_line).clicked() {
                                            ui.ctx().copy_text(line.text.clone());
                                            ui.close();
                                        }
                                    });
                                }
                                let active_t = ease_out_cubic(anim_bool(
                                    ui.ctx(),
                                    Id::new(("motly_lyr_act", lyr.track_id, i)),
                                    is_active,
                                    0.18,
                                ));
                                if active_t > 0.02 {
                                    let bg_pill = resp.rect.expand2(vec2(10.0, 4.0));
                                    ui.painter().rect_filled(
                                        bg_pill,
                                        CornerRadius::same(10),
                                        with_alpha(props.accent, 0.11 * active_t),
                                    );
                                    let bar = Rect::from_min_size(
                                        pos2(resp.rect.left() - 8.0, resp.rect.top() + 2.0),
                                        vec2(3.0, resp.rect.height() - 4.0),
                                    );
                                    ui.painter().rect_filled(
                                        bar,
                                        CornerRadius::same(2),
                                        with_alpha(props.accent, active_t),
                                    );
                                }
                                if resp.clicked() {
                                    action.seek_secs = Some(line.time_secs);
                                }
                                ui.add_space(10.0);
                            }
                            ui.add_space(40.0);
                        });
                } else if let Some(ref plain) = lyr.plain {
                    ScrollArea::vertical()
                        .id_salt(("motly_np_lyrics_plain", lyr.track_id))
                        .auto_shrink([false, false])
                        .show(&mut rui, |ui| {
                            ui.add_space(8.0);
                            let shaped = needs_arabic_layout(plain);
                            if shaped && ui.button(s.lyrics_copy).clicked() {
                                ui.ctx().copy_text(plain.clone());
                            }
                            // egui's label selection would copy the visual-order glyphs.
                            // The copy button sends the source string in reading order.
                            let selectable = !shaped && ui.style().interaction.selectable_labels;
                            ui.add(
                                egui::Label::new(display_rich_text(
                                    ui,
                                    plain,
                                    regular(15.0),
                                    TEXT_PRIMARY,
                                ))
                                .wrap()
                                .selectable(selectable),
                            );
                            ui.add_space(32.0);
                        });
                }
            } else {
                rui.add_space(32.0);
                rui.vertical_centered(|ui| {
                    let msg = match props.lyrics_error {
                        Some("No lyrics found for this track") | None => s.lyrics_not_found,
                        Some(other) => other,
                    };
                    ui.label(
                        egui::RichText::new(msg)
                            .font(regular(13.5))
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(10.0);
                    if chip_toggle(ui, s.lyrics_retry, false, props.accent).clicked() {
                        action.fetch_lyrics = true;
                    }
                });
            }
        } else {
            ScrollArea::vertical()
                .id_salt("motly_np_queue")
                .auto_shrink([false, false])
                .show(&mut rui, |ui| {
                    for (i, item) in props.queue.iter().enumerate() {
                        let is_cur = props.queue_index == Some(i);
                        let r = track_row(
                            ui,
                            ("np_q", i, item.id),
                            i,
                            item,
                            is_cur,
                            props.is_playing,
                            true,
                            props.compact_rows,
                            props.artwork,
                            props.accent,
                            props.time,
                            props.lang,
                        );
                        if r.play {
                            action.play_queue_index = Some(i);
                        }
                        if r.play_next {
                            action.play_next_track = Some(item.clone());
                        }
                        if r.toggle_like {
                            let (liked, _) = effective_track_like(item);
                            action.toggle_like = Some((item.id, !liked));
                        }
                        if r.move_up {
                            action.move_queue_item = Some((i, -1));
                        }
                        if r.move_down {
                            action.move_queue_item = Some((i, 1));
                        }
                        if r.remove {
                            action.remove_queue_index = Some(i);
                        }
                        if r.copy_link {
                            action.copy_link = item.permalink_url.clone();
                        }
                        if let Some(aid) = r.open_artist {
                            action.open_artist = Some(aid);
                        }
                    }
                });
        }
    }

    action
}
