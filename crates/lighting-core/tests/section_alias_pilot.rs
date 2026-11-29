use lighting_core::{lexical::context_tokens, parse_outline};

#[test]
fn outline_preserves_nested_duplicate_sections_as_exact_source_ranges() {
    let source = concat!(
        "# Llyfr\r\n",
        "## Pont\r\ncafé\r\n",
        "## Pont\r\nsecond\r\n",
        "~~~\r\n## Hidden\r\n~~~\r\n",
        "# End\r\n",
    );
    let outline = parse_outline(source);
    let headings = &outline.headings;
    assert_eq!(
        headings
            .iter()
            .map(|heading| (heading.level, heading.title.as_str()))
            .collect::<Vec<_>>(),
        [(1, "Llyfr"), (2, "Pont"), (2, "Pont"), (1, "End")]
    );
    assert_eq!(headings[0].end_byte, headings[3].start_byte);
    assert_eq!(headings[1].end_byte, headings[2].start_byte);
    assert_eq!(
        source.get(headings[1].start_byte..headings[1].end_byte),
        Some("## Pont\r\ncafé\r\n")
    );
    assert_eq!(
        headings
            .iter()
            .filter(|heading| heading.title == "Pont")
            .count(),
        2
    );
    assert!(!headings.iter().any(|heading| heading.title == "Absent"));
}

#[test]
fn synthetic_exact_alias_pilot_measures_missing_lexical_matches() {
    // Proposed fixture pairs only. They confer no translation authority.
    let pairs = [("llyfr", "book"), ("pont", "bridge")];
    let cases = [
        ("llyfr", "book", false, true),
        ("book", "llyfr", false, true),
        ("pont", "bridge", false, true),
        ("bridge", "pont", false, true),
        ("pont", "pont", true, false),
        ("pont", "book", false, false),
        ("pontoon", "bridge", false, false),
        ("pont llyfr", "bridge", false, false),
    ];
    for (query, heading, expect_exact, expect_alias) in cases {
        let title_tokens = context_tokens(heading);
        let query_tokens = context_tokens(query);
        let exact = query_tokens == title_tokens;
        // Bound the experiment to one complete label and one explicit edge.
        let alias = !exact
            && pairs.iter().any(|(left, right)| {
                (query_tokens == [*left] && title_tokens == [*right])
                    || (query_tokens == [*right] && title_tokens == [*left])
            });
        assert_eq!(
            (exact, alias),
            (expect_exact, expect_alias),
            "{query} / {heading}"
        );
    }
}
