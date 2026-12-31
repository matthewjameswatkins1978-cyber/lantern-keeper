//! Read-only project resumption. These labels are retrieval hints, never beliefs.
use super::{RecallPack, ScoredRecall, pack_ranked};

const SIGNALS: &[(&str, &[&str])] = &[
    (
        "direction",
        &[
            "decision",
            "decided",
            "direction",
            "agreed",
            "approved",
            "requires",
            "must",
        ],
    ),
    (
        "unfinished",
        &[
            "outstanding",
            "unfinished",
            "todo",
            "pending",
            "blocked",
            "next step",
            "remaining",
            "planned",
            "in progress",
        ],
    ),
    (
        "rejected",
        &["rejected", "ruled out", "abandoned", "instead of", "failed"],
    ),
    (
        "questions",
        &["open question", "unresolved", "whether", "?"],
    ),
    (
        "participants",
        &[
            "assigned",
            "owner",
            "author",
            "coordinator",
            "reports to",
            "requested by",
        ],
    ),
    (
        "repositories",
        &["github.com/", "gitlab.com/", "repository", "repo "],
    ),
    (
        "checkpoint",
        &[
            "checkpoint",
            "handoff",
            "milestone",
            "completed",
            "complete",
            "shipped",
            "released",
            "verified",
        ],
    ),
];

pub fn hints(content: &str) -> Vec<&'static str> {
    let lower = content.to_lowercase();
    SIGNALS
        .iter()
        .filter(|(_, words)| words.iter().any(|word| lower.contains(word)))
        .map(|(label, _)| *label)
        .collect()
}

fn test_record(content: &str) -> bool {
    let head = content.trim_start().to_ascii_lowercase();
    [
        "[synthetic test",
        "[synthetic fixture",
        "synthetic acceptance fixture",
    ]
    .iter()
    .any(|marker| head.starts_with(marker))
}

// Calendar aliases affect rank only. Explicit recorded windows are enforced in storage.
fn dates(text: &str) -> Vec<String> {
    let normal = text
        .replace("christmas day", "25 december")
        .replace("christmas eve", "24 december")
        .replace("new year's day", "1 january")
        .replace("new year's eve", "31 december");
    let words: Vec<_> = normal
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let months = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    for w in words.windows(3) {
        let month = |word: &str| months.iter().position(|m| *m == word).map(|i| i + 1);
        let (y, m, d) = if let Some(m) = month(w[1]) {
            (w[2], m, w[0])
        } else if let Some(m) = month(w[0]) {
            (w[2], m, w[1])
        } else if let Ok(m) = w[1].parse::<usize>() {
            (w[0], m, w[2])
        } else {
            continue;
        };
        if y.len() != 4 || !y.bytes().all(|x| x.is_ascii_digit()) || !(1..=12).contains(&m) {
            continue;
        }
        if let Ok(d @ 1..=31) = d.parse::<usize>() {
            let name = months[m - 1];
            return vec![
                format!("{y}-{m:02}-{d:02}"),
                format!("{d} {name} {y}"),
                format!("{name} {d}, {y}"),
            ];
        }
    }
    Vec::new()
}

#[derive(Default)]
pub struct Signals {
    pub phrase_pairs: usize,
    pub state: bool,
    pub calendar: bool,
    pub fixture: bool,
}
impl Signals {
    pub fn score(&self, base: u32) -> usize {
        base as usize
            + 3 * self.phrase_pairs
            + 3 * usize::from(self.state)
            + 6 * usize::from(self.calendar)
    }
}
pub fn signals(query: &str, content: &str) -> Signals {
    let q = query.to_lowercase();
    let terms: Vec<_> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| {
            t.len() > 2
                && !matches!(
                    *t,
                    "the"
                        | "and"
                        | "for"
                        | "what"
                        | "was"
                        | "did"
                        | "why"
                        | "how"
                        | "with"
                        | "are"
                        | "our"
                        | "were"
                )
        })
        .collect();
    let mut wanted = hints(q.trim_end_matches('?'));
    if q.contains("why") {
        wanted.push("direction");
    }
    if q.contains("never finish") || q.contains("still open") {
        wanted.push("unfinished");
    }
    if q.contains("reject") {
        wanted.push("rejected");
    }

    let doc = content.to_lowercase();
    let tags = hints(&doc);
    Signals {
        phrase_pairs: terms
            .windows(2)
            .filter(|w| doc.contains(&w.join(" ")))
            .take(3)
            .count(),
        state: wanted.iter().any(|tag| tags.contains(tag)),
        calendar: dates(&q).iter().any(|d| doc.contains(d)),
        fixture: test_record(&doc) && !q.contains("synthetic"),
    }
}

/// Reward adjacent meaningful words, explicit state and dates. Preserve exact handles.
/// Reorder only authorised hits. Do not invent matches on a state word alone.
pub fn resume(
    mut ranked: Vec<ScoredRecall>,
    query: &str,
    items: usize,
    tokens: usize,
) -> RecallPack {
    ranked.sort_by_cached_key(|hit| {
        let info = signals(query, &hit.candidate.content);
        (
            hit.named_match.is_none(),
            info.fixture,
            std::cmp::Reverse(info.score(hit.score)),
            std::cmp::Reverse(hit.candidate.revision.clone()),
        )
    });
    // Cap previews before packing so a long checkpoint can still contribute.
    let bytes = (tokens.clamp(128, 8000) - 24).saturating_mul(4).min(900);
    for hit in &mut ranked {
        hit.preview_byte_limit = Some(bytes);
    }
    pack_ranked(ranked, items.clamp(1, 32), tokens.clamp(128, 8000))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RecallCandidate, rank_recall};
    fn pick(query: &str, docs: &[&str]) -> RecallPack {
        resume(
            rank_recall(
                docs.iter().enumerate().map(|(i, d)| {
                    RecallCandidate::note(
                        i.to_string(),
                        d.to_string(),
                        "2026".into(),
                        format!("source-{i}"),
                    )
                }),
                query,
            ),
            query,
            1,
            128,
        )
    }
    #[test]
    fn retains_source_and_reports_long_preview() {
        let doc = format!("Orbit checkpoint {}", "雪".repeat(2000));
        let pack = pick("Orbit", &["[SYNTHETIC TEST] Orbit", &doc]);
        assert_eq!(pack.items[0].candidate.id, "1");
        assert!(pack.items[0].preview().truncated);
        assert_eq!(pack.items[0].candidate.content, doc);
        assert!(pack.estimated_tokens <= 128);
    }
    #[test]
    fn questions_select_state_date_and_phrase() {
        for (query, other, target) in [
            (
                "What happened on 2026-03-12 for Orbit?",
                "Orbit 2026 plan",
                "Orbit 12 March 2026",
            ),
            (
                "What was completed for Orbit on Christmas Day 2026?",
                "Orbit 2026 plan for Christmas Day",
                "Orbit complete 25 December 2026",
            ),
            (
                "Why did the cover page change?",
                "Page of change requests for cover",
                "Decision on cover page",
            ),
            (
                "Orion still open?",
                "Orion released",
                "Orion pending review",
            ),
            (
                "What did Orion reject?",
                "Orion approved",
                "Orion ruled out polling",
            ),
        ] {
            assert_eq!(
                pick(query, &[other, target]).items[0].candidate.id,
                "1",
                "{query}"
            );
        }
        assert!(pick("unrelated", &["pending"]).items.is_empty());
    }
}
