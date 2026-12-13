// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Dedicated Following Feed UI view (Uploads + Reposts).
//! - Uses `ScrollArea::vertical().show_rows(...)` so layout & paint cost stay strictly O(visible rows).
//! - Pure in-memory filter (`All` vs `UploadsOnly`) with zero extra network calls.
//! - Zero background polling: refreshes only when explicitly opened or clicked by the user.

use egui::{Color32, ScrollArea, Sense, Ui, Vec2};

use crate::artwork::ArtworkCache;
use crate::config::TrackLayout;
use crate::i18n::{tr, Language};
use crate::models::{FeedFilter, FeedItem, Track};
use crate::ui::theme::{bold, regular, ERROR_RED, TEXT_PRIMARY, TEXT_SECONDARY};
use crate::ui::widgets::{
    chip_toggle, empty_state, layout_mode_toggle, paint_spinner, pill_button, render_track_grid,
    track_row_with_repost, TrackRowAction,
};

#[derive(Default)]
pub struct FeedViewAction {
    pub play_track_in_list: Option<(usize, Vec<Track>)>,
    pub toggle_like: Option<(u64, bool)>,
    pub enqueue_track: Option<Track>,
    pub play_next_track: Option<Track>,
    pub copy_track_link: Option<String>,
    pub open_artist: Option<u64>,
    pub open_sign_in: bool,
    pub refresh: bool,
    pub load_more: bool,
    pub layout_changed: bool,
}

impl FeedViewAction {
    fn apply_track_action(
        &mut self,
        track: &Track,
        r: TrackRowAction,
        make_queue: impl FnOnce() -> (usize, Vec<Track>),
    ) {
        if r.play {
            self.play_track_in_list = Some(make_queue());
        }
        if r.toggle_like {
            self.toggle_like = Some((track.id, !track.liked));
        }
        if r.enqueue {
            self.enqueue_track = Some(track.clone());
        }
        if r.play_next {
            self.play_next_track = Some(track.clone());
        }
        if r.copy_link {
            self.copy_track_link = track.permalink_url.clone();
        }
        if let Some(aid) = r.open_artist {
            self.open_artist = Some(aid);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_following_view(
    ui: &mut Ui,
    signed_in: bool,
    items: &[FeedItem],
    filter: &mut FeedFilter,
    has_more: bool,
    busy: bool,
    error: Option<&str>,
    current_id: Option<u64>,
    is_playing: bool,
    compact: bool,
    track_layout: &mut TrackLayout,
    artwork: &mut ArtworkCache,
    accent: Color32,
    time: f64,
    lang: Language,
) -> FeedViewAction {
    let mut action = FeedViewAction::default();
    let s = tr(lang);

    if !signed_in {
        ui.add_space(48.0);
        empty_state(ui, s.feed_signin_title, s.feed_signin_sub);
        ui.add_space(14.0);
        ui.vertical_centered(|ui| {
            if pill_button(ui, s.signin_btn, true, accent).clicked() {
                action.open_sign_in = true;
            }
        });
        return action;
    }

    // Header: Title + Refresh button
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(s.feed_title)
                .font(bold(24.0))
                .color(TEXT_PRIMARY),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if layout_mode_toggle(ui, track_layout, accent, lang) {
                action.layout_changed = true;
            }
            ui.add_space(6.0);
            if pill_button(
                ui,
                if busy { s.loading } else { s.feed_refresh_btn },
                false,
                accent,
            )
            .clicked()
                && !busy
            {
                action.refresh = true;
            }
        });
    });
    ui.add_space(3.0);
    ui.label(
        egui::RichText::new(s.feed_sub)
            .font(regular(12.5))
            .color(TEXT_SECONDARY),
    );
    ui.add_space(10.0);

    // Filter chips: All (Uploads + Reposts) vs Uploads only (pure in-memory, 0 API calls)
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if chip_toggle(ui, s.feed_filter_all, *filter == FeedFilter::All, accent).clicked() {
            *filter = FeedFilter::All;
        }
        if chip_toggle(
            ui,
            s.feed_filter_uploads,
            *filter == FeedFilter::UploadsOnly,
            accent,
        )
        .clicked()
        {
            *filter = FeedFilter::UploadsOnly;
        }
    });

    if let Some(err) = error {
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(err)
                .font(regular(13.0))
                .color(ERROR_RED),
        );
    }
    ui.add_space(10.0);

    // Collect indices matching active filter (max 200 items -> tiny stack-friendly slice).
    let visible: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| *filter == FeedFilter::All || !it.is_repost)
        .map(|(idx, _)| idx)
        .collect();

    if visible.is_empty() {
        if busy {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                paint_spinner(ui.painter(), r.center(), 11.0, time, accent);
            });
        } else {
            ui.add_space(28.0);
            empty_state(ui, s.feed_empty_title, s.feed_empty_sub);
        }
        return action;
    }

    if *track_layout == TrackLayout::Grid {
        let grid_tracks: Vec<Track> = visible.iter().map(|&idx| items[idx].track.clone()).collect();
        let badges: Vec<Option<&str>> = visible
            .iter()
            .map(|&idx| items[idx].is_repost.then_some(s.feed_repost_badge))
            .collect();
        ScrollArea::vertical()
            .id_salt("motly_following_feed_grid_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some((row_idx, r)) = render_track_grid(
                    ui,
                    "ff_grid",
                    &grid_tracks,
                    Some(&badges),
                    current_id,
                    is_playing,
                    artwork,
                    accent,
                    time,
                    lang,
                ) {
                    if let Some(track) = grid_tracks.get(row_idx) {
                        action.apply_track_action(track, r, || (row_idx, grid_tracks.clone()));
                    }
                }
                if has_more {
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| {
                        if pill_button(
                            ui,
                            if busy { s.loading } else { s.feed_load_more },
                            false,
                            accent,
                        )
                        .clicked()
                            && !busy
                        {
                            action.load_more = true;
                        }
                    });
                }
                ui.add_space(16.0);
            });
        return action;
    }

    let row_h = if compact { 48.0 } else { 58.0 };
    let total_rows = visible.len() + usize::from(has_more);

    ScrollArea::vertical()
        .id_salt("motly_following_feed_scroll")
        .auto_shrink([false, false])
        .show_rows(ui, row_h, total_rows, |ui, row_range| {
            for row_idx in row_range {
                if row_idx == visible.len() {
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| {
                        if pill_button(
                            ui,
                            if busy { s.loading } else { s.feed_load_more },
                            false,
                            accent,
                        )
                        .clicked()
                            && !busy
                        {
                            action.load_more = true;
                        }
                    });
                    continue;
                }

                let item = &items[visible[row_idx]];
                let repost_badge = item.is_repost.then_some(s.feed_repost_badge);
                let r = track_row_with_repost(
                    ui,
                    ("ff", row_idx, item.track.id),
                    row_idx,
                    &item.track,
                    current_id == Some(item.track.id),
                    is_playing,
                    false,
                    compact,
                    artwork,
                    accent,
                    time,
                    lang,
                    repost_badge,
                    item.reposter.as_deref(),
                );
                action.apply_track_action(&item.track, r, || {
                    let list: Vec<Track> =
                        visible.iter().map(|&idx| items[idx].track.clone()).collect();
                    (row_idx, list)
                });
            }
            ui.add_space(16.0);
        });

    action
}
