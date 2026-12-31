//! Exact UTF-8 offsets in the stored note. Never re-encode or normalise the excerpt.
use crate::{context_score, source_span};
use serde_json::{Value, json};

pub fn passage(body: &str, query: &str, limit: usize) -> Value {
    let mut best = (false, 0u32);
    let mut anchor = 0;
    let needle = query.trim().to_ascii_lowercase();
    let mut pos = 0;
    let width = limit.clamp(64, 480);
    if let Some(offset) = body
        .to_ascii_lowercase()
        .find(&needle)
        .filter(|_| !needle.is_empty() && needle.len() <= limit)
    {
        best = (true, 0);
        anchor = offset;
    } else {
        while pos < body.len() {
            let end = body.floor_char_boundary((pos + width).min(body.len()));
            let part = &body[pos..end];
            let score = (false, context_score(part, query));
            if score > best {
                best = score;
                anchor = pos;
            }
            if end == body.len() {
                break;
            }
            pos = body.ceil_char_boundary(pos + width / 2);
        }
    }
    let start = if body.len() <= limit {
        0
    } else if best.0 {
        anchor.saturating_sub((limit.saturating_sub(needle.len()) / 2).min(100))
    } else {
        anchor
    };
    let excerpt = source_span(body, body.ceil_char_boundary(start), limit);
    let heading = body[..anchor]
        .lines()
        .rev()
        .map(str::trim)
        .find(|s| s.starts_with('#') && s.trim_start_matches('#').starts_with(' '))
        .map(|s| {
            s.trim_start_matches('#')
                .trim()
                .chars()
                .take(160)
                .collect::<String>()
        });
    let reason = if best.0 {
        "literal phrase"
    } else if best.1 > 0 {
        "token overlap"
    } else {
        "no literal passage located"
    };
    json!({"payload":excerpt.text,"span_start":excerpt.span_start,"span_end":excerpt.span_end,"heading":heading,
 "payload_truncated":excerpt.span_start!=0 || excerpt.truncated,"passage_reason":reason})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_utf8_phrase_and_heading() {
        let body = format!(
            "# A\n{}\n## Evidence\nWe postponed the lunar atlas.\n{}",
            "雨".repeat(700),
            "🌍".repeat(100)
        );
        let p = passage(&body, "Lunar Atlas", 256);
        assert_eq!(p["heading"], "Evidence");
        assert!(p["payload"].as_str().unwrap().contains("lunar atlas"));
        let (a, b) = (
            p["span_start"].as_u64().unwrap() as usize,
            p["span_end"].as_u64().unwrap() as usize,
        );
        assert_eq!(p["payload"], &body[a..b]);
        assert!(b - a <= 256);
    }
}
