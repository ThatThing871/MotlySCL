// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Liquid Glass Artist / Creator Profile view & Search User Card:
//! displays high-res circular avatar, verified checkmark, location & bio,
//! follower/track stats, Follow toggle, Open in Browser link, Popular / Tracks /
//! Reposts / Playlists & Albums / Likes sub-tabs with full pagination and playable track rows.

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Rect, ScrollArea, Sense, Stroke, Ui,
    Vec2,
};

use crate::artwork::ArtworkCache;
use crate::config::TrackLayout;
use crate::i18n::{followers_tracks, profile_stats_line, tr, Language};
use crate::models::{Playlist, ProfileTab, Track, UserProfile};
use crate::ui::display_text::{display_rich_text, display_text};
use crate::ui::icons::{
    paint_lucide, LUCIDE_CHECK, LUCIDE_CHEVRON_LEFT, LUCIDE_EXTERNAL_LINK, LUCIDE_REFRESH,
};
use crate::ui::theme::{
    anim_bool, bold, ease_out_cubic, glass, lerp_color, regular, semibold, with_alpha, ERROR_RED,
    ui_text_muted, ui_text_primary, ui_text_secondary,
};
use crate::ui::widgets::{
    chip_toggle, effective_profile_likes_delta, effective_track_like, empty_state,
    layout_mode_toggle, paint_artwork, paint_liquid_glass_card, paint_spinner, pill_button,
    playlist_card, render_playlist_detail, render_tracks_in_layout, soft_shadow, text_elided,
    RemoveTrackTarget,
};
use crate::waveform::WaveformCache;

pub struct ProfileViewProps<'a> {
    pub profile: Option<&'a UserProfile>,
    pub loading: bool,
    pub error: Option<&'a str>,
    pub active_tab: &'a mut ProfileTab,
    pub popular: &'a [Track],
    pub popular_cleared: bool,
    pub tracks: &'a [Track],
    pub tracks_has_more: bool,
    pub tracks_busy: bool,
    pub reposts: &'a [Track],
    pub reposts_has_more: bool,
    pub reposts_busy: bool,
    pub reposts_loaded: bool,
    pub playlists: &'a [Playlist],
    pub selected_playlist: Option<&'a Playlist>,
    pub playlists_busy: bool,
    pub likes: &'a [Track],
    pub likes_has_more: bool,
    pub likes_busy: bool,
    pub likes_loaded: bool,
    pub current_user_id: Option<u64>,
    pub follow_busy: bool,
    pub current_track_id: Option<u64>,
    pub is_playing: bool,
    pub active_pos_secs: f64,
    pub compact_rows: bool,
    pub track_layout: &'a mut TrackLayout,
    pub artwork: &'a mut ArtworkCache,
    pub waveform: &'a mut WaveformCache,
    pub accent: Color32,
    pub time: f64,
    pub lang: Language,
}

#[derive(Default)]
pub struct ProfileViewAction {
    pub back: bool,
    pub refresh: bool,
    pub toggle_follow: Option<(u64, bool)>,
    pub switch_to_reposts: bool,
    pub switch_to_likes: bool,
    pub load_more_tracks: bool,
    pub load_more_reposts: bool,
    pub load_more_likes: bool,
    pub play_track_in_list: Option<(usize, Vec<Track>)>,
    pub play_track_in_list_at: Option<(usize, Vec<Track>, f64)>,
    pub toggle_play_pause: bool,
    pub seek_current_secs: Option<f64>,
    pub play_shuffled_list: Option<Vec<Track>>,
    pub toggle_like: Option<(u64, bool)>,
    pub enqueue_track: Option<Track>,
    pub play_next_track: Option<Track>,
    pub remove_track: Option<RemoveTrackTarget>,
    pub layout_changed: bool,
    pub open_artist: Option<crate::ui::artist_links::ArtistTarget>,
    pub open_playlist: Option<Playlist>,
    pub play_playlist: Option<Playlist>,
    pub close_playlist: bool,
    pub open_external: Option<String>,
    pub copy_track_link: Option<String>,
}

pub fn format_compact_count(n: u64) -> String {
    if n >= 999_950 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.0}K", n as f64 / 1_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn profile_display_name(p: &UserProfile) -> &str {
    let f = p.full_name.trim();
    if f.is_empty() {
        p.username.as_str()
    } else {
        f
    }
}

pub fn user_card(
    ui: &mut Ui,
    user: &UserProfile,
    card_w: f32,
    artwork: &mut ArtworkCache,
    accent: Color32,
    lang: Language,
) -> bool {
    let card_h = card_w + 56.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
    if !ui.is_rect_visible(rect) {
        return false;
    }

    let id = ui.id().with(("user_card", user.id));
    let hovered = ui.rect_contains_pointer(rect);
    let h = ease_out_cubic(anim_bool(ui.ctx(), id.with("h"), hovered, 0.15));

    paint_liquid_glass_card(ui.painter(), rect, 14, h * 0.85, None);

    let pad = 16.0;
    let av_side = (card_w - pad * 2.0).clamp(84.0, 152.0);
    let av_rect = Rect::from_center_size(
        pos2(rect.center().x, rect.top() + pad + av_side * 0.5 - 1.5 * h),
        Vec2::splat(av_side),
    );
    let av_r = (av_side * 0.5).min(254.0);
    soft_shadow(ui.painter(), av_rect, av_r, 14.0, 0.34);

    if user.avatar_url.is_some() {
        paint_artwork(ui, artwork, user.avatar_url.as_deref(), av_rect, av_r);
    } else {
        let col = lerp_color(accent, Color32::BLACK, 0.36);
        ui.painter().circle_filled(av_rect.center(), av_r, col);
        let init = profile_display_name(user)
            .chars()
            .next()
            .unwrap_or('S')
            .to_uppercase()
            .to_string();
        ui.painter().text(
            av_rect.center(),
            Align2::CENTER_CENTER,
            init,
            bold(av_side * 0.36),
            Color32::WHITE,
        );
    }

    if user.verified {
        let badge_c = pos2(av_rect.right() - 14.0, av_rect.bottom() - 14.0);
        ui.painter()
            .circle_filled(badge_c, 11.0, Color32::from_rgb(56, 189, 248));
        ui.painter().circle_stroke(
            badge_c,
            11.0,
            Stroke::new(1.5_f32, Color32::from_rgb(12, 14, 20)),
        );
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_CHECK,
            badge_c,
            12.0,
            Color32::WHITE,
        );
    }

    let text_x = rect.left() + 10.0;
    let text_w = (rect.width() - 20.0).max(40.0);
    text_elided(
        ui,
        pos2(text_x, av_rect.bottom() + 10.0),
        profile_display_name(user),
        semibold(13.5),
        ui_text_primary(),
        text_w,
    );
    let sub = followers_tracks(
        lang,
        &format_compact_count(user.followers_count),
        user.track_count,
    );
    text_elided(
        ui,
        pos2(text_x, av_rect.bottom() + 29.0),
        &sub,
        regular(11.5),
        ui_text_secondary(),
        text_w,
    );

    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

pub fn render_profile_view(ui: &mut Ui, props: ProfileViewProps<'_>) -> ProfileViewAction {
    let mut action = ProfileViewAction::default();
    let s = tr(props.lang);

    if let Some(pl) = props.selected_playlist {
        let back_name = props
            .profile
            .map(|p| profile_display_name(p).to_string())
            .unwrap_or_else(|| s.artist_fallback_name.to_string());
        let d = render_playlist_detail(
            ui,
            &back_name,
            pl,
            false,
            props.playlists_busy,
            props.current_track_id,
            props.is_playing,
            props.active_pos_secs,
            props.compact_rows,
            props.track_layout,
            props.artwork,
            props.waveform,
            props.accent,
            props.time,
            props.lang,
        );
        if d.layout_changed {
            action.layout_changed = true;
        }
        if d.back {
            action.close_playlist = true;
        }
        if let Some(cid) = d.open_creator {
            if props.profile.is_none_or(|p| p.id != cid) {
                action.open_artist = Some(crate::ui::artist_links::ArtistTarget::ById(cid));
            } else {
                action.close_playlist = true;
            }
        }
        if let Some(list) = d.play_all {
            action.play_track_in_list = Some((0, list));
        }
        if let Some(list) = d.play_shuffled {
            action.play_shuffled_list = Some(list);
        }
        if d.toggle_play_pause {
            action.toggle_play_pause = true;
        }
        if d.seek_current_secs.is_some() {
            action.seek_current_secs = d.seek_current_secs;
        }
        if let Some(triple) = d.play_track_at_secs {
            action.play_track_in_list_at = Some(triple);
        }
        if let Some(pair) = d.play_track_at {
            action.play_track_in_list = Some(pair);
        }
        action.toggle_like = d.toggle_like;
        action.enqueue_track = d.enqueue_track;
        action.play_next_track = d.play_next_track;
        action.remove_track = d.remove_track_index.map(RemoveTrackTarget::ProfilePlaylist);
        action.copy_track_link = d.copy_track_link;
        if let Some(target) = d.open_artist {
            let same_profile = matches!(
                target,
                crate::ui::artist_links::ArtistTarget::ById(aid)
                    if props.profile.is_some_and(|p| p.id == aid)
            );
            if same_profile {
                action.close_playlist = true;
            } else {
                action.open_artist = Some(target);
            }
        }
        return action;
    }

    // Top Navigation Strip: Back + Refresh + Open External
    ui.horizontal(|ui| {
        let (br, bresp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
        let bresp = bresp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(s.back_tip);
        ui.painter().circle_filled(
            br.center(),
            15.0,
            glass(if bresp.hovered() { 0.14 } else { 0.07 }),
        );
        paint_lucide(
            ui.ctx(),
            ui.painter(),
            LUCIDE_CHEVRON_LEFT,
            br.center(),
            16.0,
            ui_text_primary(),
        );
        if bresp.clicked() {
            action.back = true;
        }
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(s.artist_profile_header)
                .font(semibold(13.5))
                .color(ui_text_secondary()),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (rr, rresp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
            let rresp = rresp
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(s.refresh_profile_tip);
            ui.painter().circle_filled(
                rr.center(),
                15.0,
                glass(if rresp.hovered() { 0.14 } else { 0.06 }),
            );
            paint_lucide(
                ui.ctx(),
                ui.painter(),
                LUCIDE_REFRESH,
                rr.center(),
                15.0,
                ui_text_primary(),
            );
            if rresp.clicked() && !props.loading {
                action.refresh = true;
            }

            if let Some(p) = props.profile {
                if let Some(ref url) = p.permalink_url {
                    ui.add_space(4.0);
                    let (er, eresp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                    let eresp = eresp
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(s.open_in_browser_tip);
                    ui.painter().circle_filled(
                        er.center(),
                        15.0,
                        glass(if eresp.hovered() { 0.14 } else { 0.06 }),
                    );
                    paint_lucide(
                        ui.ctx(),
                        ui.painter(),
                        LUCIDE_EXTERNAL_LINK,
                        er.center(),
                        14.5,
                        ui_text_primary(),
                    );
                    if eresp.clicked() {
                        action.open_external = Some(url.clone());
                    }
                }
            }
        });
    });

    ui.add_space(10.0);

    if let Some(err) = props.error {
        ui.label(
            egui::RichText::new(err)
                .font(regular(13.0))
                .color(ERROR_RED),
        );
        ui.add_space(6.0);
        if props.profile.is_none()
            && !props.loading
            && pill_button(ui, s.retry_btn, true, props.accent).clicked()
        {
            action.refresh = true;
        }
        if props.profile.is_none() {
            return action;
        }
    }

    let Some(p) = props.profile else {
        if props.loading {
            ui.add_space(64.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                paint_spinner(ui.painter(), r.center(), 12.0, props.time, props.accent);
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(s.loading_profile)
                        .font(regular(13.0))
                        .color(ui_text_secondary()),
                );
            });
        }
        return action;
    };

    // ── Hero Card ─────────────────────────────────────────────────────────────
    let hero_w = ui.available_width().max(280.0);
    let hero_fill = lerp_color(
        Color32::from_rgba_unmultiplied(18, 20, 28, 132),
        with_alpha(props.accent, 0.22),
        0.38,
    );
    let hero_resp = egui::Frame::NONE
        .fill(hero_fill)
        .stroke(Stroke::new(1.0_f32, with_alpha(props.accent, 0.38)))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(egui::Margin::same(18))
        .show(ui, |ui| {
            ui.set_min_width((hero_w - 36.0).max(220.0));
            ui.horizontal(|ui| {
                let av_side = 104.0;
                let (av_rect, _) = ui.allocate_exact_size(Vec2::splat(av_side), Sense::hover());
                let av_r = av_side * 0.5;
                soft_shadow(ui.painter(), av_rect, av_r, 20.0, 0.45);
                if p.avatar_url.is_some() {
                    paint_artwork(ui, props.artwork, p.avatar_url.as_deref(), av_rect, av_r);
                } else {
                    ui.painter().circle_filled(
                        av_rect.center(),
                        av_r,
                        lerp_color(props.accent, Color32::BLACK, 0.34),
                    );
                    let ch = profile_display_name(p)
                        .chars()
                        .next()
                        .unwrap_or('S')
                        .to_uppercase()
                        .to_string();
                    ui.painter().text(
                        av_rect.center(),
                        Align2::CENTER_CENTER,
                        ch,
                        bold(30.0),
                        Color32::WHITE,
                    );
                }

                ui.add_space(18.0);
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(s.creator_badge)
                                .font(semibold(10.5))
                                .color(ui_text_muted()),
                        );
                        if p.verified {
                            ui.add_space(6.0);
                            let (vr, _) = ui.allocate_exact_size(vec2(72.0, 18.0), Sense::hover());
                            ui.painter().rect_filled(
                                vr,
                                CornerRadius::same(9),
                                with_alpha(Color32::from_rgb(56, 189, 248), 0.18),
                            );
                            ui.painter().text(
                                vr.center(),
                                Align2::CENTER_CENTER,
                                s.verified_badge,
                                bold(8.5),
                                Color32::from_rgb(125, 211, 252),
                            );
                        }
                        let loc = match (&p.city, &p.country_code) {
                            (Some(c), Some(cc)) if !c.is_empty() && !cc.is_empty() => {
                                Some(format!("{c}, {cc}"))
                            }
                            (Some(c), _) if !c.is_empty() => Some(c.clone()),
                            (_, Some(cc)) if !cc.is_empty() => Some(cc.clone()),
                            _ => None,
                        };
                        if let Some(l) = loc {
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(display_text(&l))
                                    .font(regular(11.5))
                                    .color(ui_text_muted()),
                            );
                        }
                    });

                    ui.label(display_rich_text(
                        ui,
                        profile_display_name(p),
                        bold(24.0),
                        ui_text_primary(),
                    ));
                    if !p.full_name.trim().is_empty()
                        && !p.full_name.trim().eq_ignore_ascii_case(p.username.trim())
                    {
                        ui.label(
                            egui::RichText::new(display_text(&format!("@{}", p.username)))
                                .font(regular(12.5))
                                .color(ui_text_muted()),
                        );
                    }

                    let pending_delta = effective_profile_likes_delta(p.id);
                    let disp_likes_count = p.likes_count.saturating_add_signed(pending_delta);
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(profile_stats_line(
                            props.lang,
                            &format_compact_count(p.followers_count),
                            &format_compact_count(p.followings_count),
                            p.track_count,
                            &format_compact_count(disp_likes_count),
                        ))
                        .font(regular(12.5))
                        .color(ui_text_secondary()),
                    );

                    if let Some(ref bio) = p.description {
                        let collapsed = bio.split_whitespace().collect::<Vec<_>>().join(" ");
                        if !collapsed.is_empty() {
                            let mut chars = collapsed.chars();
                            let clean: String = chars.by_ref().take(150).collect();
                            let suffix = if chars.next().is_some() { "…" } else { "" };
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(display_rich_text(
                                    ui,
                                    &format!("{clean}{suffix}"),
                                    regular(12.0),
                                    ui_text_muted(),
                                ))
                                .wrap(),
                            );
                        }
                    }

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let play_src = if !props.popular.is_empty() || props.popular_cleared {
                            props.popular
                        } else {
                            props.tracks
                        };
                        if !play_src.is_empty() {
                            if pill_button(ui, s.play_popular_btn, true, props.accent).clicked() {
                                action.play_track_in_list = Some((0, play_src.to_vec()));
                            }
                            if pill_button(ui, s.shuffle_btn, false, props.accent).clicked() {
                                action.play_shuffled_list = Some(play_src.to_vec());
                            }
                        }

                        if props.current_user_id.is_some_and(|me| me != p.id) {
                            let lbl = if props.follow_busy {
                                s.updating_btn
                            } else if p.is_following {
                                s.following_btn
                            } else {
                                s.follow_btn
                            };
                            if pill_button(ui, lbl, !p.is_following, props.accent).clicked()
                                && !props.follow_busy
                            {
                                action.toggle_follow = Some((p.id, !p.is_following));
                            }
                        }
                    });
                });
            });
        });
    let panel_rect = hero_resp.response.rect;
    if panel_rect.width() > 40.0 {
        ui.painter().line_segment(
            [
                pos2(panel_rect.left() + 18.0, panel_rect.top() + 1.0),
                pos2(panel_rect.right() - 18.0, panel_rect.top() + 1.0),
            ],
            Stroke::new(1.0_f32, glass(0.20)),
        );
    }

    ui.add_space(12.0);

    // ── Sub-tab Switcher ──────────────────────────────────────────────────────
    ui.horizontal(|ui| {
        let tabs = [
            (
                ProfileTab::Popular,
                format!("{} ({})", s.prof_popular_label, props.popular.len()),
            ),
            (
                ProfileTab::Tracks,
                format!(
                    "{} ({})",
                    s.prof_tracks_label,
                    p.track_count.max(props.tracks.len() as u64)
                ),
            ),
            (
                ProfileTab::Reposts,
                if props.reposts_loaded {
                    format!("{} ({})", s.prof_reposts_label, props.reposts.len())
                } else {
                    s.prof_reposts_label.to_string()
                },
            ),
            (
                ProfileTab::Playlists,
                format!("{} ({})", s.prof_playlists_label, props.playlists.len()),
            ),
            (
                ProfileTab::Likes,
                format!(
                    "{} ({})",
                    s.prof_likes_label,
                    p.likes_count
                        .max(props.likes.len() as u64)
                        .saturating_add_signed(effective_profile_likes_delta(p.id))
                ),
            ),
        ];
        for (tab, label) in tabs {
            let selected = *props.active_tab == tab;
            if chip_toggle(ui, &label, selected, props.accent).clicked() {
                *props.active_tab = tab;
                if tab == ProfileTab::Reposts && !props.reposts_loaded && !props.reposts_busy {
                    action.switch_to_reposts = true;
                }
                if tab == ProfileTab::Likes && !props.likes_loaded && !props.likes_busy {
                    action.switch_to_likes = true;
                }
            }
        }
        if *props.active_tab != ProfileTab::Playlists {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if layout_mode_toggle(ui, props.track_layout, props.accent, props.lang) {
                    action.layout_changed = true;
                }
            });
        }
    });

    ui.add_space(10.0);

    // ── Active Tab Content ────────────────────────────────────────────────────
    let active_layout = *props.track_layout;
    let active_tab = *props.active_tab;
    if active_tab == ProfileTab::Playlists {
        if props.playlists.is_empty() {
            empty_state(ui, s.prof_no_playlists_title, s.prof_no_playlists_sub);
        } else {
            ScrollArea::vertical()
                .id_salt(("motly_prof_pl_grid", p.id))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let gap = 14.0;
                    let avail = ui.available_width().max(220.0);
                    let cols = ((avail + gap) / 186.0).floor().max(1.0) as usize;
                    let card_w =
                        ((avail - gap * (cols.saturating_sub(1)) as f32) / cols as f32).max(150.0);
                    for chunk in props.playlists.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for pl in chunk {
                                let c = playlist_card(
                                    ui,
                                    pl,
                                    card_w,
                                    props.artwork,
                                    props.accent,
                                    props.lang,
                                );
                                if c.open {
                                    action.open_playlist = Some(pl.clone());
                                }
                                if c.play {
                                    action.play_playlist = Some(pl.clone());
                                }
                            }
                        });
                        ui.add_space(10.0);
                    }
                    ui.add_space(crate::ui::player_bar::FLOATING_BAR_CLEARANCE);
                });
        }
    } else {
        let (scroll_id, list, has_more, busy, empty_title, empty_sub, show_more) = match active_tab
        {
            ProfileTab::Popular => {
                let list = if !props.popular.is_empty() || props.popular_cleared {
                    props.popular
                } else {
                    props.tracks
                };
                (
                    "motly_prof_pop",
                    list,
                    false,
                    props.loading,
                    s.prof_no_tracks_title,
                    s.prof_no_tracks_sub,
                    false,
                )
            }
            ProfileTab::Tracks => (
                "motly_prof_tracks",
                props.tracks,
                props.tracks_has_more,
                props.tracks_busy,
                s.prof_no_uploads_title,
                s.prof_no_uploads_sub,
                true,
            ),
            ProfileTab::Reposts => (
                "motly_prof_reposts",
                props.reposts,
                props.reposts_has_more,
                props.reposts_busy,
                s.prof_no_reposts_title,
                s.prof_no_reposts_sub,
                true,
            ),
            ProfileTab::Likes => (
                "motly_prof_likes",
                props.likes,
                props.likes_has_more,
                props.likes_busy,
                s.prof_no_likes_title,
                s.prof_no_likes_sub,
                true,
            ),
            ProfileTab::Playlists => unreachable!(),
        };
        let use_popular_list = !props.popular.is_empty() || props.popular_cleared;
        if render_profile_track_list(
            ui,
            scroll_id,
            list,
            has_more,
            busy,
            empty_title,
            empty_sub,
            props.current_track_id,
            props.is_playing,
            props.active_pos_secs,
            props.compact_rows,
            active_layout,
            props.artwork,
            props.waveform,
            props.accent,
            props.time,
            props.lang,
            &mut action,
            show_more,
            |idx| match active_tab {
                ProfileTab::Popular if use_popular_list => RemoveTrackTarget::ProfilePopular(idx),
                ProfileTab::Popular | ProfileTab::Tracks => RemoveTrackTarget::ProfileTracks(idx),
                ProfileTab::Reposts => RemoveTrackTarget::ProfileReposts(idx),
                ProfileTab::Likes => RemoveTrackTarget::ProfileLikes(idx),
                ProfileTab::Playlists => unreachable!(),
            },
        ) {
            match active_tab {
                ProfileTab::Tracks => action.load_more_tracks = true,
                ProfileTab::Reposts => action.load_more_reposts = true,
                ProfileTab::Likes => action.load_more_likes = true,
                ProfileTab::Popular | ProfileTab::Playlists => {}
            }
        }
    }

    action
}

#[allow(clippy::too_many_arguments)]
fn render_profile_track_list(
    ui: &mut Ui,
    scroll_id: &str,
    tracks: &[Track],
    has_more: bool,
    busy: bool,
    empty_title: &str,
    empty_sub: &str,
    current_id: Option<u64>,
    is_playing: bool,
    active_pos_secs: f64,
    compact: bool,
    layout: TrackLayout,
    artwork: &mut ArtworkCache,
    waveform: &mut WaveformCache,
    accent: Color32,
    time: f64,
    lang: Language,
    action: &mut ProfileViewAction,
    show_more_btn: bool,
    make_remove_target: impl FnOnce(usize) -> RemoveTrackTarget,
) -> bool {
    let s = tr(lang);
    let mut want_more = false;
    if tracks.is_empty() {
        if busy {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                paint_spinner(ui.painter(), r.center(), 11.0, time, accent);
            });
        } else {
            empty_state(ui, empty_title, empty_sub);
        }
        return false;
    }

    ScrollArea::vertical()
        .id_salt(scroll_id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if let Some((i, r)) = render_tracks_in_layout(
                ui,
                scroll_id,
                layout,
                tracks,
                current_id,
                is_playing,
                active_pos_secs,
                compact,
                artwork,
                waveform,
                accent,
                time,
                lang,
            ) {
                if let Some(t) = tracks.get(i) {
                    if r.toggle_play_pause {
                        action.toggle_play_pause = true;
                    } else if let Some(secs) = r.resolved_seek_secs(t) {
                        if current_id == Some(t.id) {
                            action.seek_current_secs = Some(secs);
                        } else {
                            action.play_track_in_list_at = Some((i, tracks.to_vec(), secs));
                        }
                    } else if r.play {
                        action.play_track_in_list = Some((i, tracks.to_vec()));
                    }
                    if r.toggle_like {
                        let (liked, _) = effective_track_like(t);
                        action.toggle_like = Some((t.id, !liked));
                    }
                    if r.enqueue {
                        action.enqueue_track = Some(t.clone());
                    }
                    if r.play_next {
                        action.play_next_track = Some(t.clone());
                    }
                    if r.remove {
                        action.remove_track = Some(make_remove_target(i));
                    }
                    if r.copy_link {
                        action.copy_track_link = t.permalink_url.clone();
                    }
                    if let Some(aid) = r.open_artist {
                        action.open_artist = Some(aid);
                    }
                }
            }
            if show_more_btn && has_more {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    if pill_button(
                        ui,
                        if busy { s.loading } else { s.load_more },
                        false,
                        accent,
                    )
                    .clicked()
                        && !busy
                    {
                        want_more = true;
                    }
                });
            }
            ui.add_space(crate::ui::player_bar::FLOATING_BAR_CLEARANCE);
        });

    want_more
}
