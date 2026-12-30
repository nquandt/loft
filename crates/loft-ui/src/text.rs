//! Pure text helpers: words, links, highlights, directions, times.

use std::ops::Range;

use gpui::HighlightStyle;
use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};
use unicode_segmentation::UnicodeSegmentation;

/// The word (or space, or symbol) at a byte offset.
pub fn word_at(text: &str, at: usize) -> Range<usize> {
    let at = at.min(text.len());
    let mut last = 0..0;
    for (start, word) in text.split_word_bound_indices() {
        last = start..start + word.len();
        if last.contains(&at) {
            break;
        }
    }
    last
}

/// The web addresses in a text.
pub fn links(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) =
        ["https://", "http://"].iter().filter_map(|start| text[from..].find(start)).min()
    {
        let start = from + at;
        let rest = &text[start..];
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let link =
            rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '"', '\'', '>']);
        let end = start + link.len();
        if !link.ends_with("://") {
            found.push(start..end);
        }
        from = end.max(start + 7);
    }
    found
}

/// Merge styles whose ranges can overlap (a link inside a selection) into the sorted, separate
/// ranges that `StyledText` needs.
pub fn highlights(
    layers: &[(Range<usize>, HighlightStyle)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut edges: Vec<usize> = layers.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    edges.sort_unstable();
    edges.dedup();
    edges
        .windows(2)
        .filter_map(|edge| {
            let mut style: Option<HighlightStyle> = None;
            for (_, layer) in layers.iter().filter(|(r, _)| r.start <= edge[0] && r.end >= edge[1])
            {
                let s = style.get_or_insert_default();
                s.color = layer.color.or(s.color);
                s.underline = layer.underline.or(s.underline);
                s.background_color = layer.background_color.or(s.background_color);
            }
            style.map(|style| (edge[0]..edge[1], style))
        })
        .collect()
}

/// GPUI orders the letters of a line, but does not align a paragraph by its direction.
pub fn right_to_left(text: &str) -> bool {
    text.chars().find(|c| c.is_alphabetic()).is_some_and(
        |c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}'),
    )
}

fn local(at_ms: u64) -> ZonedDateTime {
    let at = i64::try_from(at_ms).ok().and_then(|ms| Timestamp::from_millisecond(ms).ok());
    at.unwrap_or(Timestamp::UNIX_EPOCH).to_zoned_datetime(TimeZone::system())
}

/// "21:04"
pub fn clock(at_ms: u64) -> String {
    local(at_ms).strftime("%H:%M").to_string()
}

/// "Today", "Yesterday", "Monday" in the last week, else "Monday 7 December 2026".
pub fn day(at_ms: u64) -> String {
    day_from(&local(at_ms), &ZonedDateTime::now())
}

/// For the conversation list: the time today, else the day in short.
pub fn when(at_ms: u64) -> String {
    let (at, now) = (local(at_ms), ZonedDateTime::now());
    match days_ago(&at, &now) {
        0 => clock(at_ms),
        1 => "Yesterday".into(),
        2..=6 => at.strftime("%A").to_string(),
        _ if at.year() == now.year() => at.strftime("%-d %b").to_string(),
        _ => at.strftime("%-d %b %Y").to_string(),
    }
}

fn day_from(at: &ZonedDateTime, now: &ZonedDateTime) -> String {
    match days_ago(at, now) {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => at.strftime("%A").to_string(),
        _ => at.strftime("%A %-d %B %Y").to_string(),
    }
}

fn days_ago(at: &ZonedDateTime, now: &ZonedDateTime) -> i32 {
    now.date().since(at.date()).map_or(i32::MAX, |span| span.get_days())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_words() {
        assert_eq!(word_at("hello big world", 7), 6..9);
        assert_eq!(word_at("hello", 5), 0..5);
        assert_eq!(word_at("", 0), 0..0);
    }

    #[test]
    fn finds_links() {
        let text = "See https://a.example/x?y=1, or (http://b.example). https://";
        let found: Vec<_> = links(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, ["https://a.example/x?y=1", "http://b.example"]);
    }

    #[test]
    fn splits_overlapping_styles() {
        let a = HighlightStyle { color: Some(gpui::red()), ..Default::default() };
        let b = HighlightStyle { background_color: Some(gpui::blue()), ..Default::default() };
        let out = highlights(&[(0..5, a), (3..8, b)]);
        let ranges: Vec<_> = out.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(ranges, [0..3, 3..5, 5..8]);
        assert!(out[1].1.color.is_some() && out[1].1.background_color.is_some());
    }

    #[test]
    fn names_days() {
        let at = |s: &str| s.parse::<ZonedDateTime>().unwrap();
        let now = at("2026-12-30T09:00[UTC]");
        for (then, name) in [
            ("2026-12-30T00:01[UTC]", "Today"),
            ("2026-12-29T23:59[UTC]", "Yesterday"),
            ("2026-12-26T12:00[UTC]", "Saturday"),
            ("2026-12-07T12:00[UTC]", "Monday 7 December 2026"),
        ] {
            assert_eq!(day_from(&at(then), &now), name);
        }
    }
}
