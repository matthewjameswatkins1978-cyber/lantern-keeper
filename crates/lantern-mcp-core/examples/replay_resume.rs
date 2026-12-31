//! Offline replay. Read one JSON case per line on stdin. Never print payloads.
use lantern_mcp_core::everyday::signals;
use serde::Deserialize;
use std::io::{self, BufRead, Read};

#[derive(Deserialize)]
struct Case {
    query: String,
    expected: usize,
    results: Vec<Row>,
}
#[derive(Deserialize)]
struct Row {
    payload: String,
    score: u32,
    current_revision: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(query) = std::env::args().nth(1) {
        let mut body = String::new();
        io::stdin().read_to_string(&mut body)?;
        let p = lantern_mcp_core::passage::passage(&body, &query, 480);
        println!(
            "start={} end={} heading={} matched={}",
            p["span_start"],
            p["span_end"],
            p["heading"].is_string(),
            p["payload"].as_str().unwrap_or_default().contains(&query)
        );
        return Ok(());
    }
    for line in io::stdin().lock().lines() {
        let case: Case = serde_json::from_str(&line?)?;
        assert!((1..=case.results.len()).contains(&case.expected));
        let mut hits: Vec<_> = case.results.into_iter().enumerate().collect();
        hits.sort_by_cached_key(|(_, row)| {
            let info = signals(&case.query, &row.payload);
            (
                info.fixture,
                std::cmp::Reverse(info.score(row.score)),
                std::cmp::Reverse(row.current_revision.clone()),
            )
        });
        let pos = hits
            .iter()
            .position(|(i, _)| i + 1 == case.expected)
            .map(|i| i + 1);
        println!(
            "before={} after={pos:?} count={}",
            case.expected,
            hits.len()
        );
    }
    Ok(())
}
