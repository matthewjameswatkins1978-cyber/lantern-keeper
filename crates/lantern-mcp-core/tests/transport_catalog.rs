//! The hosted catalogue must match the shared transport contract.
//!
//! `lighting-core::mcp_contract` is the single authority for which tool names exist
//! on which surface. This test is the hosted side of that agreement: if somebody adds
//! or renames a hosted tool, the change either updates the contract deliberately or
//! fails here.

use std::collections::BTreeSet;

use lantern_mcp_core::tool_catalog;
use lighting_core::mcp_contract::{HOSTED_ONLY_TOOLS, SHARED_CORE_TOOLS, hosted_tools};

fn catalog_names() -> Vec<String> {
    tool_catalog()["tools"]
        .as_array()
        .expect("catalogue has a tools array")
        .iter()
        .map(|tool| {
            tool["name"]
                .as_str()
                .expect("every catalogue entry names itself")
                .to_owned()
        })
        .collect()
}

#[test]
fn hosted_catalogue_matches_the_shared_contract() {
    let mut names = catalog_names();
    names.sort();
    let expected: Vec<String> = hosted_tools().into_iter().map(str::to_owned).collect();
    assert_eq!(
        names, expected,
        "the hosted catalogue drifted from lighting_core::mcp_contract; update the contract \
         deliberately or revert the tool change"
    );
}

#[test]
fn every_shared_core_tool_is_present_and_declares_its_scope_requirement() {
    let tools = tool_catalog();
    let entries = tools["tools"].as_array().expect("tools array");
    let mut without_scope = Vec::new();
    for shared in SHARED_CORE_TOOLS {
        let entry = entries
            .iter()
            .find(|tool| tool["name"].as_str() == Some(shared))
            .unwrap_or_else(|| panic!("{shared} is a shared-core tool and must be hosted"));
        let schema = entry["inputSchema"]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{shared} must declare an input schema"));
        if !schema.contains_key("scope") {
            without_scope.push(shared);
        }
    }
    // `lantern_status` reports on the deployment rather than acting on a scope, so it
    // is the one shared tool that legitimately omits it. Anything else missing scope
    // is a scope-partitioning hole on the hosted seam.
    assert_eq!(
        without_scope,
        vec!["lantern_status"],
        "only lantern_status may omit the required scope; every other shared-core tool \
         must take one because the hosted seam partitions on it"
    );
}

#[test]
fn hosted_only_tools_are_not_claimed_as_shared() {
    let names = catalog_names();
    for hosted_only in HOSTED_ONLY_TOOLS {
        assert!(
            names.contains(&hosted_only.to_owned()),
            "{hosted_only} is declared hosted-only, so the hosted catalogue must expose it"
        );
        assert!(
            !SHARED_CORE_TOOLS.contains(&hosted_only),
            "{hosted_only} cannot be both hosted-only and shared-core"
        );
    }
    // Nothing may sit in the catalogue without being declared on one of the lists.
    let declared: BTreeSet<&str> = SHARED_CORE_TOOLS.into_iter().collect();
    for name in &names {
        if !declared.contains(name.as_str()) {
            assert!(
                HOSTED_ONLY_TOOLS.contains(&name.as_str()),
                "{name} is in the hosted catalogue but declared on neither list"
            );
        }
    }
}
