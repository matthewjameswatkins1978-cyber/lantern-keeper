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
}
