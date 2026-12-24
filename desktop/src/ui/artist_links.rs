// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Interactive per-artist egui link renderer for collaboration tracks.
//!
//! Pure name parsing and SoundCloud profile disambiguation live in [`crate::artist_names`].

use std::sync::Arc;

use egui::{pos2, vec2, Color32, CursorIcon, FontId, Galley, Id, Pos2, Rect, Sense, Stroke, Ui};

pub use crate::artist_names::{
    parse_artist_segments, pick_best_artist_match, resolve_segment_target, ArtistTarget,
};
use crate::i18n::{view_artist_profile_tip, Language};
use crate::models::Track;

use super::display_text::{
    display_rtl_separator, display_text, display_tooltip, elided_text, is_rtl_base,
};

/// Visual configuration for [`render_artist_links`].
#[derive(Debug, Clone)]
pub struct ArtistLinksStyle {
    pub font: FontId,
    pub color: Color32,
    pub hover_color: Color32,
    pub sep_color: Color32,
    pub underline_color: Option<Color32>,
    pub centered: bool,
}

/// Result returned by [`render_artist_links`].
#[derive(Debug)]
pub struct ArtistLinksOutcome {
    pub clicked: Option<ArtistTarget>,
    pub rect: Rect,
}

fn layout_elided_galley(
    ctx: &egui::Context,
    text: &str,
    font: &FontId,
    max_width: f32,
) -> Arc<Galley> {
    let w = max_width.max(12.0);
    let mut job = egui::text::LayoutJob::single_section(
        elided_text(ctx, text, font, w).into_owned(),
        egui::text::TextFormat::simple(font.clone(), Color32::PLACEHOLDER),
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(w);
    ctx.fonts_mut(|f| f.layout_job(job))
}

fn layout_plain_galley(ctx: &egui::Context, text: &str, font: &FontId) -> Arc<Galley> {
    let job = egui::text::LayoutJob::single_section(
        display_text(text).into_owned(),
        egui::text::TextFormat::simple(font.clone(), Color32::PLACEHOLDER),
    );
    ctx.fonts_mut(|f| f.layout_job(job))
}

fn layout_sep_galley(ctx: &egui::Context, sep: &str, font: &FontId, rtl: bool) -> Arc<Galley> {
    let visual = if rtl {
        display_rtl_separator(sep)
    } else {
        display_text(sep).into_owned()
    };
    let job = egui::text::LayoutJob::single_section(
        visual,
        egui::text::TextFormat::simple(font.clone(), Color32::PLACEHOLDER),
    );
    ctx.fonts_mut(|f| f.layout_job(job))
}

struct PreparedPiece<'a> {
    galley: Arc<Galley>,
    artist: Option<(usize, &'a str, Option<ArtistTarget>)>,
    /// `Some(true)` for RTL artist tokens, `Some(false)` for LTR artist tokens, `None` for separators.
    rtl_dir: Option<bool>,
}

/// Orders logical pieces into visual left-to-right display order for an RTL base line while
/// preserving consecutive LTR artist runs (e.g. `"أحمد, DJ One, DJ Two"` renders visually as
/// `DJ One, DJ Two ,أحمد` rather than reversing `DJ Two` before `DJ One`).
fn reorder_rtl_visual_pieces<T>(pieces: &mut [T], dir_of: impl Fn(&T) -> Option<bool>) {
    pieces.reverse();
    let len = pieces.len();
    let mut i = 0;
    while i < len {
        if dir_of(&pieces[i]) != Some(false) {
            i += 1;
            continue;
        }
        let run_start = i;
        let mut run_end = i;
        let mut j = i + 1;
        while j < len {
            match dir_of(&pieces[j]) {
                Some(false) => {
                    run_end = j;
                    j += 1;
                }
                None => j += 1,
                Some(true) => break,
            }
        }
        if run_end > run_start {
            pieces[run_start..=run_end].reverse();
        }
        i = run_end + 1;
    }
}

/// Renders `track.artist` as individual per-artist hoverable/clickable links within `max_width`.
///
/// Only the specific artist token under the pointer highlights/underlines, displays a tooltip
/// naming that exact artist, and navigates to that artist's profile (instead of always routing
/// multi-artist collaborations to the first artist / uploader).
pub fn render_artist_links(
    ui: &mut Ui,
    pos: Pos2,
    max_width: f32,
    id: Id,
    track: &Track,
    lang: Language,
    style: &ArtistLinksStyle,
) -> ArtistLinksOutcome {
    render_artist_links_with_menu(
        ui,
        Rect::from_min_size(pos, vec2(max_width, style.font.size)),
        id,
        track,
        lang,
        style,
        |_| {},
    )
}

/// Same as [`render_artist_links`], while attaching `on_context` to each interactive artist
/// token so right-clicking directly on an artist link still opens the row/card context menu.
pub fn render_artist_links_with_menu(
    ui: &mut Ui,
    bounds: Rect,
    id: Id,
    track: &Track,
    lang: Language,
    style: &ArtistLinksStyle,
    mut on_context: impl FnMut(&egui::Response),
) -> ArtistLinksOutcome {
    let pos = bounds.min;
    let max_w = bounds.width().max(16.0);
    let segments = parse_artist_segments(&track.artist, track.uploader_name.as_deref());
    if segments.is_empty() {
        return ArtistLinksOutcome {
            clicked: None,
            rect: Rect::from_min_size(pos, vec2(0.0, style.font.size)),
        };
    }

    let ctx = ui.ctx();
    let rtl = is_rtl_base(&track.artist);
    let total_segments = segments.len();
    let mut pieces: Vec<PreparedPiece<'_>> = Vec::with_capacity(total_segments * 2 + 1);
    let mut used_w = 0.0_f32;
    let mut line_h = style.font.size;

    for (idx, seg) in segments.iter().enumerate() {
        let seg_is_rtl = rtl && is_rtl_base(seg.name);
        if !seg.sep_before.is_empty() {
            // Keep separators between two consecutive LTR artists inside an RTL line in LTR form
            // (e.g. `", "` between `DJ One` and `DJ Two`), while mirroring RTL boundary separators.
            let prev_is_ltr = idx > 0 && !is_rtl_base(segments[idx - 1].name);
            let sep_is_rtl = rtl && !(prev_is_ltr && !seg_is_rtl);
            let sep_g = layout_sep_galley(ctx, seg.sep_before, &style.font, sep_is_rtl);
            let sep_w = sep_g.size().x;
            // Require enough space for the separator plus a readable snippet of the next artist.
            if used_w + sep_w + 18.0 > max_w {
                let ell = layout_plain_galley(ctx, "…", &style.font);
                let ell_w = ell.size().x;
                let rem = max_w - used_w;
                if rem >= ell_w - 1.0 {
                    used_w += ell_w;
                    line_h = line_h.max(ell.size().y);
                    pieces.push(PreparedPiece {
                        galley: ell,
                        artist: None,
                        rtl_dir: None,
                    });
                } else if let Some(last_artist) =
                    pieces.iter_mut().rev().find(|p| p.artist.is_some())
                {
                    // Avoid silently hiding co-artists when the previous token filled `max_w`:
                    // elide the last visible artist slightly so `…` signals more collaborators.
                    if let Some((_, prev_name, _)) = last_artist.artist {
                        let old_w = last_artist.galley.size().x;
                        let target_w = (old_w - ell_w.max(6.0)).max(16.0);
                        if target_w < old_w - 1.0 {
                            let elided = layout_elided_galley(ctx, prev_name, &style.font, target_w);
                            used_w = (used_w - old_w + elided.size().x).max(0.0);
                            line_h = line_h.max(elided.size().y);
                            last_artist.galley = elided;
                        }
                    }
                }
                break;
            }
            used_w += sep_w;
            line_h = line_h.max(sep_g.size().y);
            pieces.push(PreparedPiece {
                galley: sep_g,
                artist: None,
                rtl_dir: None,
            });
        }

        let rem_w = (max_w - used_w).max(0.0);
        if rem_w < 12.0 {
            break;
        }
        let full_g = layout_plain_galley(ctx, seg.name, &style.font);
        let (galley, was_truncated) = if full_g.size().x <= rem_w + 0.5 {
            (full_g, false)
        } else {
            (layout_elided_galley(ctx, seg.name, &style.font, rem_w), true)
        };
        let tok_w = galley.size().x;
        line_h = line_h.max(galley.size().y);
        used_w += tok_w;
        let target = resolve_segment_target(track, seg.name, total_segments);
        pieces.push(PreparedPiece {
            galley,
            artist: Some((idx, seg.name, target)),
            rtl_dir: Some(seg_is_rtl),
        });
        if was_truncated {
            break;
        }
        if !seg.sep_after.is_empty() {
            let after_g = layout_sep_galley(ctx, seg.sep_after, &style.font, rtl);
            if used_w + after_g.size().x <= max_w + 1.0 {
                used_w += after_g.size().x;
                line_h = line_h.max(after_g.size().y);
                pieces.push(PreparedPiece {
                    galley: after_g,
                    artist: None,
                    rtl_dir: None,
                });
            }
        }
    }

    if rtl {
        reorder_rtl_visual_pieces(&mut pieces, |p| p.rtl_dir);
    }

    let start_x = if style.centered {
        pos.x + ((max_w - used_w) * 0.5).max(0.0)
    } else {
        pos.x
    };
    let mut cursor_x = start_x;
    let mut clicked = None;

    for piece in pieces {
        let size = piece.galley.size();
        let piece_pos = pos2(cursor_x, pos.y + (line_h - size.y) * 0.5);
        let piece_rect = Rect::from_min_size(piece_pos, size);
        cursor_x += size.x;

        match piece.artist {
            Some((idx, name, Some(target))) => {
                // Zero horizontal expansion keeps adjacent artist hitboxes pixel-disjoint;
                // compact 1px vertical padding prevents overlapping tight neighbors (e.g. player seekbar).
                let hit_rect = piece_rect.expand2(vec2(0.0, 1.0));
                let resp = ui
                    .interact(hit_rect, id.with(("art", idx)), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                on_context(&resp);
                let resp = display_tooltip(resp, &view_artist_profile_tip(lang, name));
                let hovered = resp.hovered();
                let color = if hovered {
                    style.hover_color
                } else {
                    style.color
                };
                ui.painter().galley(piece_pos, piece.galley, color);
                if hovered {
                    if let Some(ul) = style.underline_color {
                        ui.painter().line_segment(
                            [
                                pos2(piece_rect.left(), piece_rect.bottom() - 1.0),
                                pos2(piece_rect.right(), piece_rect.bottom() - 1.0),
                            ],
                            Stroke::new(1.0_f32, ul),
                        );
                    }
                }
                if resp.clicked() {
                    clicked = Some(target);
                }
            }
            Some((_, _, None)) => {
                ui.painter().galley(piece_pos, piece.galley, style.color);
            }
            None => {
                ui.painter()
                    .galley(piece_pos, piece.galley, style.sep_color);
            }
        }
    }

    ArtistLinksOutcome {
        clicked,
        rect: Rect::from_min_size(pos2(start_x, pos.y), vec2(used_w, line_h)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtl_reordering_preserves_consecutive_ltr_artist_runs() {
        // Pure RTL: "أحمد, محمد" -> visual left-to-right: "محمد" " ," "أحمد"
        let mut pure_rtl = vec![
            ("أحمد", Some(true)),
            (" ,", None),
            ("محمد", Some(true)),
        ];
        reorder_rtl_visual_pieces(&mut pure_rtl, |p| p.1);
        assert_eq!(
            pure_rtl.iter().map(|p| p.0).collect::<Vec<_>>(),
            vec!["محمد", " ,", "أحمد"]
        );

        // Mixed RTL + consecutive LTR artists: "أحمد, DJ One, DJ Two" -> "DJ One" ", " "DJ Two" " ," "أحمد"
        let mut mixed = vec![
            ("أحمد", Some(true)),
            (" ,", None),
            ("DJ One", Some(false)),
            (", ", None),
            ("DJ Two", Some(false)),
        ];
        reorder_rtl_visual_pieces(&mut mixed, |p| p.1);
        assert_eq!(
            mixed.iter().map(|p| p.0).collect::<Vec<_>>(),
            vec!["DJ One", ", ", "DJ Two", " ,", "أحمد"]
        );

        // Mixed RTL + LTR run + trailing RTL: "أحمد, DJ One, DJ Two, محمد"
        let mut sandwiched = vec![
            ("أحمد", Some(true)),
            (" ,", None),
            ("DJ One", Some(false)),
            (", ", None),
            ("DJ Two", Some(false)),
            (" ,", None),
            ("محمد", Some(true)),
        ];
        reorder_rtl_visual_pieces(&mut sandwiched, |p| p.1);
        assert_eq!(
            sandwiched.iter().map(|p| p.0).collect::<Vec<_>>(),
            vec!["محمد", " ,", "DJ One", ", ", "DJ Two", " ,", "أحمد"]
        );
    }
}
