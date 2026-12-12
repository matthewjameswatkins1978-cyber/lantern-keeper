//! The transport contract every Lantern MCP surface shares.
//!
//! Three surfaces exist today — native stdio, native Streamable-HTTP and the hosted
//! worker — and they do not expose the same tools. That divergence is real and is
//! documented in `docs/lk-deepseek-003-m3-transport-inventory.md`; this module exists
//! so it cannot drift *silently*.
//!
//! One authority for the names, referenced by both implementations:
//!
//! * [`SHARED_CORE_TOOLS`] must be present, and mean the same thing, on every
//!   surface. A client written against one surface can rely on these.
//! * [`NATIVE_ONLY_TOOLS`] and [`HOSTED_ONLY_TOOLS`] are the declared asymmetries.
//!   Naming them here is the point: an accidental addition fails a test on the side
//!   that changed, instead of being discovered by a client at runtime.
//!
//! What this module does **not** claim is behavioural parity. Two surfaces can agree
//! on a name and still differ in scope enforcement, error codes or persistence. The
//! contract is a name-and-shape floor, not a proof of equivalence.

/// Tools that every surface exposes and that must behave consistently.
pub const SHARED_CORE_TOOLS: [&str; 6] = [
    "lantern_context",
    "lantern_correct",
    "lantern_remember",
    "lantern_search",
    "lantern_status",
    "lantern_why",
];

/// Tools only the native surfaces expose: the foreman review pair has no hosted
/// equivalent because the hosted lane has no foreman queue.
pub const NATIVE_ONLY_TOOLS: [&str; 2] = ["lantern_foreman_queue", "lantern_foreman_review"];

/// Tools only the hosted seam exposes. Source and note retrieval are addressed
/// differently natively; the access plane exists hosted-first (the native boundary
/// has no control-plane routes yet).
pub const HOSTED_ONLY_TOOLS: [&str; 7] = [
    "lantern_access_bind_credential",
    "lantern_access_get",
    "lantern_access_list",
    "lantern_access_set",
    "lantern_get_section",
    "lantern_get_source",
    "lantern_list_notes",
];

/// The full native stdio catalogue: shared core plus the native-only pair.
pub fn native_stdio_tools() -> Vec<&'static str> {
    let mut tools = SHARED_CORE_TOOLS.to_vec();
    tools.extend(NATIVE_ONLY_TOOLS);
    tools.sort_unstable();
    tools
}

/// The full hosted catalogue: shared core plus the hosted-only tools.
pub fn hosted_tools() -> Vec<&'static str> {
    let mut tools = SHARED_CORE_TOOLS.to_vec();
    tools.extend(HOSTED_ONLY_TOOLS);
    tools.sort_unstable();
    tools
}

/// The read-only subset the native HTTP surface may serve.
///
/// Remote exposure is a deliberate narrowing, not the full catalogue: a Streamable-
/// HTTP listener is reachable beyond the local machine, so it carries reads only.
pub const NATIVE_HTTP_READ_TOOLS: [&str; 4] = [
    "lantern_context",
    "lantern_search",
    "lantern_status",
    "lantern_why",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn assert_partition(lists: &[(&str, &[&str])]) {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for (label, list) in lists {
            for name in *list {
                assert!(
                    name.starts_with("lantern_"),
                    "{label} tool {name} must keep the lantern_ prefix so one namespace owns them"
                );
                assert!(
                    seen.insert(name),
                    "{name} appears in more than one category, so a surface could claim it twice \
                     with different meanings"
                );
            }
        }
    }

    #[test]
    fn every_tool_belongs_to_exactly_one_category() {
        assert_partition(&[
            ("shared", &SHARED_CORE_TOOLS),
            ("native-only", &NATIVE_ONLY_TOOLS),
            ("hosted-only", &HOSTED_ONLY_TOOLS),
        ]);
    }

    #[test]
    fn surfaces_are_their_categories_combined() {
        assert_eq!(native_stdio_tools().len(), 8);
        assert_eq!(hosted_tools().len(), 13);
        for shared in SHARED_CORE_TOOLS {
            assert!(
                native_stdio_tools().contains(&shared),
                "{shared} is shared, so the native surface must expose it"
            );
            assert!(
                hosted_tools().contains(&shared),
                "{shared} is shared, so the hosted surface must expose it"
            );
        }
    }

    #[test]
    fn http_read_subset_is_a_subset_of_shared_core() {
        for name in NATIVE_HTTP_READ_TOOLS {
            assert!(
                SHARED_CORE_TOOLS.contains(&name),
                "the HTTP surface may only serve shared-core tools read-only, but {name} is not one"
            );
        }
        // The remote surface must stay a strict narrowing of the local catalogue.
        assert!(NATIVE_HTTP_READ_TOOLS.len() < SHARED_CORE_TOOLS.len());
    }

    #[test]
    fn category_lists_are_sorted_and_unique() {
        for list in [
            SHARED_CORE_TOOLS.as_slice(),
            NATIVE_ONLY_TOOLS.as_slice(),
            HOSTED_ONLY_TOOLS.as_slice(),
            NATIVE_HTTP_READ_TOOLS.as_slice(),
        ] {
            let mut sorted = list.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(
                sorted,
                list.to_vec(),
                "keep the constants sorted and unique"
            );
        }
    }
}
