//! Canonical lexical tokenisation shared by the native context compiler and
//! the hosted MCP adapter.
//!
//! This is deliberately one semantic authority. Token text decides lexical
//! relevance for both surfaces, so hosted search/context cannot quietly rank
//! differently from the native engine. A stopword or a one-character fragment
//! must never create a "match": a spurious match is false confidence about
//! what memory was recalled, and abstaining honestly is cheaper than guessing.

/// Split text into comparable lexical tokens.
///
/// Splits on non-alphanumeric ASCII, keeps tokens of at least two characters,
/// lowercases them, and drops common English stopwords. Returned order follows
/// the input, which keeps caller-side scoring deterministic.
pub fn context_tokens(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|token| token.len() >= 2)
        .map(str::to_ascii_lowercase)
        .filter(|token| !is_lexical_stopword(token))
        .collect()
}

/// Shortest token length allowed to match on a shared prefix.
///
/// Below this an inflectional guess becomes noise ("her" matching "heron"), so
/// only exact equality counts.
const STEM_MIN_LEN: usize = 4;

/// Do two tokens mean the same thing for retrieval?
///
/// Exact equality, or a shared prefix where the shorter token is at least
/// [`STEM_MIN_LEN`] long. That covers the inflections a whole-token comparison
/// would drop — `otter`/`otters`, `migration`/`migrations`,
/// `report`/`reporting` — while keeping the rule deterministic, bounded and
/// model-free. It is a small stem approximation, not linguistics.
pub fn tokens_match(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    let (shorter, longer) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    shorter.len() >= STEM_MIN_LEN && longer.starts_with(shorter)
}

/// Stopwords carry no retrieval signal on their own. Keeping the list closed
/// and explicit avoids a model-driven or locale-dependent rule.
fn is_lexical_stopword(token: &str) -> bool {
    matches!(
        token,
        "a" | "an"
            | "and"
            | "are"
            | "as"
            | "at"
            | "be"
            | "but"
            | "by"
            | "do"
            | "does"
            | "for"
            | "from"
            | "how"
            | "i"
            | "if"
            | "in"
            | "is"
            | "it"
            | "me"
            | "my"
            | "of"
            | "on"
            | "or"
            | "that"
            | "the"
            | "this"
            | "to"
            | "was"
            | "what"
            | "when"
            | "where"
            | "which"
            | "who"
            | "why"
            | "with"
            | "you"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_punctuation_lowercases_and_drops_short_tokens() {
        assert_eq!(
            context_tokens("Heron, on shelf-9!"),
            vec!["heron".to_owned(), "shelf".to_owned()]
        );
    }

    #[test]
    fn stopwords_never_become_matches() {
        // A pure stopword question has no lexical signal.
        assert!(context_tokens("where is the metal bird kept").contains(&"metal".to_owned()));
        assert!(context_tokens("the is on of").is_empty());
    }

    #[test]
    fn token_order_follows_the_input() {
        assert_eq!(
            context_tokens("copper heron shelf"),
            vec!["copper".to_owned(), "heron".to_owned(), "shelf".to_owned()]
        );
    }

    #[test]
    fn inflections_match_but_short_prefixes_do_not() {
        assert!(tokens_match("otter", "otters"));
        assert!(tokens_match("otters", "otter"));
        assert!(tokens_match("migration", "migrations"));
        assert!(tokens_match("report", "reporting"));
        assert!(tokens_match("heron", "heron"));
        // Below the stem floor a shared prefix is not evidence.
        assert!(!tokens_match("her", "heron"));
        assert!(!tokens_match("cat", "category"));
        // Different words with no shared prefix never match.
        assert!(!tokens_match("heron", "stonecutter"));
    }
}
