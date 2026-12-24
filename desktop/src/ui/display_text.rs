// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

use std::borrow::Cow;

use egui::{cache::FramePublisher, Color32, Context, FontId, Id, Response, RichText, Ui};
use unicode_bidi::{bidi_class, BidiClass, BidiInfo, Level};
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn needs_arabic_layout(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(|c| bidi_class(c) == BidiClass::AL)
}

pub(super) fn is_rtl_base(text: &str) -> bool {
    needs_arabic_layout(text)
        && BidiInfo::new(text, None)
            .paragraphs
            .first()
            .is_some_and(|p| p.level.is_rtl())
}

/// Formats a multi-artist separator slice (e.g. `", "`, `" (feat. "`, `")"`) for visual
/// placement between reversed RTL artist segments.
pub(super) fn display_rtl_separator(sep: &str) -> String {
    match sep {
        ", " => " ,".to_string(),
        "; " => " ;".to_string(),
        ", & " => " & ,".to_string(),
        _ => {
            if let Some(rest) = sep.strip_prefix(" (") {
                format!(" {}) ", rest.trim_end())
            } else {
                visual_line(sep, Some(Level::rtl()))
            }
        }
    }
}

/// egui lays out code points left to right without contextual Arabic shaping.
/// Convert display labels at the rendering boundary, keeping the original text
/// in models, search fields, and system media metadata.
pub(super) fn display_text(text: &str) -> Cow<'_, str> {
    if !needs_arabic_layout(text) {
        return Cow::Borrowed(text);
    }

    let mut output = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            output.push('\n');
        }
        output.push_str(&visual_line(line, None));
    }
    Cow::Owned(output)
}

fn visual_line(text: &str, base_level: Option<Level>) -> String {
    let bidi = BidiInfo::new(text, base_level);
    let mut visual = String::with_capacity(text.len());
    for paragraph in &bidi.paragraphs {
        let (levels, runs) = bidi.visual_runs(paragraph, paragraph.range.clone());
        for run in runs {
            let rtl = levels[run.start].is_rtl();
            let logical = &text[run];
            if rtl {
                let shaped = arabic::reshape_with(
                    logical,
                    arabic::Direction::Logical,
                    arabic::Options {
                        support_zwj: true,
                        ..Default::default()
                    },
                );
                // Keep combining marks after their base character and mirror
                // punctuation in odd-level runs (Unicode bidi rules L3 and L4).
                for cluster in shaped.graphemes(true).rev() {
                    visual.extend(
                        cluster
                            .chars()
                            .filter(|&c| visible(c))
                            .map(|c| unicode_bidi_mirroring::get_mirrored(c).unwrap_or(c)),
                    );
                }
            } else {
                visual.extend(logical.chars().filter(|&c| visible(c)));
            }
        }
    }
    visual
}

fn visible(c: char) -> bool {
    // These controls already affected bidi ordering. They have no visible glyph.
    !matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn width(ctx: &Context, text: String, font: &FontId) -> f32 {
    ctx.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text, font.clone(), Color32::WHITE)
            .size()
            .x
    })
}

pub(super) fn elided_text<'a>(
    ctx: &Context,
    text: &'a str,
    font: &FontId,
    max_width: f32,
) -> Cow<'a, str> {
    let first_line = text.lines().next().unwrap_or_default();
    if !needs_arabic_layout(first_line) {
        return Cow::Borrowed(text);
    }
    let base = BidiInfo::new(first_line, None)
        .paragraphs
        .first()
        .map(|p| p.level);
    let visual = visual_line(first_line, base);
    if first_line.len() == text.len() && width(ctx, visual.clone(), font) <= max_width {
        return Cow::Owned(visual);
    }

    // The ellipsis belongs at the logical end of the retained first line.
    // Measure each candidate independently: a ligature can narrow a longer prefix.
    let best = std::iter::once(first_line.len())
        .chain(
            first_line
                .grapheme_indices(true)
                .rev()
                .map(|(start, _)| start),
        )
        .map(|end| visual_line(&format!("{}…", first_line[..end].trim_end()), base))
        .find(|visual| width(ctx, visual.clone(), font) <= max_width)
        .unwrap_or_else(|| "…".to_owned());
    Cow::Owned(best)
}

pub(super) fn display_rich_text(ui: &Ui, text: &str, font: FontId, color: Color32) -> RichText {
    let text = if ui.wrap_mode() == egui::TextWrapMode::Wrap {
        wrapped_display_text(ui.ctx(), text, &font, ui.available_width())
    } else {
        display_text(text).into_owned()
    };
    RichText::new(text).font(font).color(color)
}

pub(super) fn display_tooltip(response: Response, text: &str) -> Response {
    if !needs_arabic_layout(text) {
        return response.on_hover_text(text);
    }
    response.on_hover_ui(|ui| {
        ui.set_max_width(ui.spacing().tooltip_width);
        let font = egui::FontSelection::Default.resolve(ui.style());
        let text = wrapped_display_text(ui.ctx(), text, &font, ui.available_width());
        ui.add(egui::Label::new(RichText::new(text).font(font)).extend());
    })
}

type WrappedTextCache = FramePublisher<Id, String>;

pub(super) fn clear_wrapped_text_cache(ctx: &Context) {
    ctx.memory_mut(|mem| *mem.caches.cache::<WrappedTextCache>() = Default::default());
}

pub(super) fn wrapped_display_text(
    ctx: &Context,
    text: &str,
    font: &FontId,
    max_width: f32,
) -> String {
    if !needs_arabic_layout(text) {
        return text.to_owned();
    }

    // Reuse the measured layout for repeated LRC lines and subsequent frames.
    // Include the font and scale so resizing or changing text size reflows it.
    let key = Id::new((
        text,
        font,
        max_width.to_bits(),
        ctx.pixels_per_point().to_bits(),
    ));
    let cached = ctx.memory_mut(|mem| mem.caches.cache::<WrappedTextCache>().get(&key).cloned());
    let visual = cached.unwrap_or_else(|| wrapped_text(ctx, text, font, max_width));
    ctx.memory_mut(|mem| {
        mem.caches
            .cache::<WrappedTextCache>()
            .set(key, visual.clone())
    });
    visual
}

fn wrapped_text(ctx: &Context, text: &str, font: &FontId, max_width: f32) -> String {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let base = BidiInfo::new(paragraph, None)
            .paragraphs
            .first()
            .map(|p| p.level);
        let mut start = 0;
        let mut last_break = 0;
        for (end, _) in unicode_linebreak::linebreaks(paragraph) {
            let visual = visual_line(paragraph[start..end].trim_end(), base);
            if width(ctx, visual, font) > max_width {
                if last_break > start {
                    lines.push(visual_line(paragraph[start..last_break].trim_end(), base));
                    start = last_break;
                }
                let span = paragraph[start..end].trim_end();
                if width(ctx, visual_line(span, base), font) <= max_width {
                    last_break = end;
                    continue;
                }
                let mut offset = 0;
                let mut previous = 0;
                let boundaries = span.grapheme_indices(true).skip(1).map(|(index, _)| index);
                for boundary in boundaries.chain(std::iter::once(span.len())) {
                    // Keep at least one grapheme, even if it cannot fit by itself.
                    if previous > offset
                        && width(ctx, visual_line(&span[offset..boundary], base), font) > max_width
                    {
                        lines.push(visual_line(&span[offset..previous], base));
                        offset = previous;
                    }
                    previous = boundary;
                }
                start += offset;
            }
            last_break = end;
        }
        lines.push(visual_line(paragraph[start..].trim_end(), base));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arabic_letters_use_contextual_forms_in_visual_order() {
        assert_eq!(display_text("سلام"), "\u{fee1}\u{fefc}\u{feb3}");
        assert_eq!(display_text("باب"), "\u{fe8f}\u{fe8e}\u{fe91}");
        assert_eq!(display_text("بَت"), "\u{fe96}\u{fe91}\u{064e}");
        assert_eq!(display_text("ب\u{200c}ت"), "\u{fe95}\u{fe8f}\u{200c}");
    }

    #[test]
    fn mixed_text_preserves_latin_words_digits_and_brackets() {
        assert_eq!(
            display_text("Live (سلام 2026)"),
            "Live (2026 \u{fee1}\u{fefc}\u{feb3})"
        );
        assert_eq!(
            display_text("سلام (Live 2026)"),
            "(Live 2026) \u{fee1}\u{fefc}\u{feb3}"
        );
    }

    #[test]
    fn line_breaks_and_non_arabic_text_are_preserved() {
        assert_eq!(
            display_text("سلام\n\nباب\n"),
            "\u{fee1}\u{fefc}\u{feb3}\n\n\u{fe8f}\u{fe8e}\u{fe91}\n"
        );
        for text in ["", "English 123", "Tiếng Việt", "日本語", "🎵"] {
            assert!(matches!(display_text(text), Cow::Borrowed(result) if result == text));
        }
    }

    #[test]
    fn narrow_labels_keep_the_logical_start_and_wrap_in_reading_order() {
        let ctx = Context::default();
        crate::ui::theme::apply_theme(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            let font = FontId::proportional(16.0);
            let single_word = width(ctx, display_text("سلام…").into_owned(), &font);
            let two_words = width(ctx, display_text("سلام باب").into_owned(), &font);
            assert!(two_words > single_word);
            let max_width = (single_word + two_words) / 2.0;
            let elided = elided_text(ctx, "سلام باب", &font, max_width);
            assert_eq!(elided, display_text("سلام…"));
            assert_eq!(
                elided_text(ctx, "سلام باب\nعنوان طويل", &font, max_width),
                elided
            );
            assert_eq!(
                wrapped_text(ctx, "سلام باب", &font, max_width),
                display_text("سلام\nباب")
            );
        });
    }
    #[test]
    fn oversized_spans_wrap_before_reordering() {
        let ctx = Context::default();
        crate::ui::theme::apply_theme(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            let font = FontId::proportional(16.0);
            let text = "دَرز";
            let first = display_text("دَر");
            let max_width = width(ctx, first.to_string(), &font);
            assert!(width(ctx, display_text(text).into_owned(), &font) > max_width);
            assert_eq!(
                wrapped_display_text(ctx, text, &font, max_width),
                format!("{first}\n{}", display_text("ز"))
            );
            // At a width of zero, each grapheme still advances to another row.
            assert_eq!(
                wrapped_display_text(ctx, text, &font, 0.0),
                display_text("دَ\nر\nز")
            );
        });
    }

    #[test]
    fn elision_checks_ligature_candidates_after_a_wider_prefix() {
        let ctx = Context::default();
        crate::ui::theme::apply_theme(&ctx);
        let _ = ctx.run(Default::default(), |ctx| {
            let font = crate::ui::theme::semibold(14.0);
            let longer = display_text("ببسلام لا…");
            let max_width = width(ctx, longer.to_string(), &font);
            assert_eq!(elided_text(ctx, "ببسلام لاسسسسسسس", &font, max_width), longer);
        });
    }

    #[test]
    fn rtl_base_and_separator_mirroring_preserve_multi_artist_reading_order() {
        assert!(is_rtl_base("أحمد, محمد"));
        assert!(!is_rtl_base("Sơn Tùng M-TP, Snoop Dogg"));
        assert_eq!(display_rtl_separator(", "), " ,");
        assert_eq!(display_rtl_separator(", & "), " & ,");
        assert_eq!(display_rtl_separator(" (feat. "), " feat.) ");
        assert_eq!(display_rtl_separator(")"), "(");
    }
}
