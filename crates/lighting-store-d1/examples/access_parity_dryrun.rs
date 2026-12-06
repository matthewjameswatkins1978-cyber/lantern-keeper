//! ACCESS-001 migration dry-run parity report generator — ZERO WRITES.
//!
//! Usage:
//!   cargo run -p lighting-store-d1 --example access_parity_dryrun -- <credentials.json>
//!
//! Input is the owner-supplied credential entries file (the deployment
//! credential secret's JSON: SHA-256 digests only, never raw bearer
//! material). The owner supplies it at session time; this tool holds no
//! credentials of its own.
//!
//! Output: planned managed rows (access_principal / access_credential /
//! access_grant), a side-by-side entry-vs-planned parity table, and
//! validation failures reported by the strict `load_credentials` authority.
//!
//! It never opens a database, never executes the migration, and never
//! sets the cutover flag. Mapping mirrors the worker's access_set path:
//! flat permissions fan out over the entry's scopes; per-scope grants map
//! one-to-one; workshop_steward maps to the principal flag; token_sha256
//! maps to the credential binding row verbatim.

use lantern_mcp_core::{CredentialEntry, Scope, load_credentials};
use std::process::ExitCode;

fn canonical_scope(scope: &Scope) -> Result<String, String> {
    let normalised =
        lighting_core::normalize_scope(scope).map_err(|error| format!("scope: {error}"))?;
    serde_json::to_string(&normalised).map_err(|error| format!("scope serialisation: {error}"))
}

fn bits(permissions: &[String]) -> (bool, bool) {
    (
        permissions.iter().any(|p| p == "read"),
        permissions.iter().any(|p| p == "write"),
    )
}

fn planned_grants(entry: &CredentialEntry) -> Result<Vec<(String, bool, bool)>, String> {
    let mut rows = Vec::new();
    if !entry.grants.is_empty() {
        for grant in &entry.grants {
            let (can_read, can_write) = bits(&grant.permissions);
            rows.push((canonical_scope(&grant.scope)?, can_read, can_write));
        }
    } else {
        for scope in &entry.scopes {
            let (can_read, can_write) = bits(&entry.permissions);
            rows.push((canonical_scope(scope)?, can_read, can_write));
        }
    }
    rows.sort();
    rows.dedup();
    Ok(rows)
}

fn main() -> ExitCode {
    let path = std::env::args().nth(1).unwrap_or_default();
    if path.is_empty() {
        eprintln!("usage: access_parity_dryrun <credentials.json>");
        return ExitCode::from(2);
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("cannot read {path}: {error}");
            return ExitCode::from(2);
        }
    };

    // Strict validation through the same authority the worker uses: an
    // entry with an unknown permission or malformed digest invalidates the
    // whole configuration (fail closed) and is reported verbatim.
    let entries = match load_credentials(&text) {
        Ok(entries) => entries,
        Err(error) => {
            println!("VALIDATION FAILED (fail closed, nothing planned):");
            println!("  {error:?}");
            return ExitCode::FAILURE;
        }
    };

    println!("ACCESS-001 migration dry-run parity report — NO WRITES PERFORMED");
    println!("input: {path}");
    println!("note: migration not executed; cutover flag not set; no database opened.");
    println!();

    let mut failures = 0usize;
    println!("== planned rows (post-migration managed state) ==");
    for entry in &entries {
        println!("access_principal:");
        println!(
            "  ({:?}, workshop_steward={}, state='active', revision=0, cas_nonce=NULL)",
            entry.principal,
            if entry.workshop_steward { 1 } else { 0 }
        );
        println!("access_credential:");
        println!(
            "  (token_sha256={:?}, principal={:?}, state='active', created_at=<owner>, revoked_at=NULL)",
            entry.token_sha256, entry.principal
        );
        match planned_grants(entry) {
            Ok(grants) => {
                if grants.is_empty() {
                    println!("access_grant: (none — steward flag carries authority)");
                } else {
                    println!("access_grant:");
                    for (scope_json, can_read, can_write) in grants {
                        println!(
                            "  (principal={:?}, scope_json={:?}, can_read={}, can_write={})",
                            entry.principal,
                            scope_json,
                            u8::from(can_read),
                            u8::from(can_write)
                        );
                    }
                }
            }
            Err(error) => {
                failures += 1;
                println!("access_grant: VALIDATION FAILURE — {error}");
            }
        }
        println!();
    }

    println!("== parity table (entry vs planned) ==");
    println!(
        "{:<20} {:<8} {:<7} {:<44} {:<28} planned grants",
        "principal", "steward", "form", "entry scopes", "entry permissions"
    );
    for entry in &entries {
        let form = if entry.grants.is_empty() {
            "flat"
        } else {
            "grants"
        };
        let scopes = entry
            .scopes
            .iter()
            .map(|scope| {
                canonical_scope(scope).unwrap_or_else(|error| format!("<invalid: {error}>"))
            })
            .collect::<Vec<_>>()
            .join(";");
        let scopes = if scopes.is_empty() { "-" } else { &scopes };
        let permissions = if entry.grants.is_empty() {
            entry.permissions.join(",")
        } else {
            entry
                .grants
                .iter()
                .map(|grant| {
                    format!(
                        "{}:{}",
                        canonical_scope(&grant.scope).unwrap_or_default(),
                        grant.permissions.join("+")
                    )
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        let permissions = if permissions.is_empty() {
            "-"
        } else {
            &permissions
        };
        let planned = planned_grants(entry).map_or_else(
            |error| format!("<invalid: {error}>"),
            |grants| {
                if grants.is_empty() {
                    "(steward only)".to_owned()
                } else {
                    grants
                        .iter()
                        .map(|(scope, read, write)| {
                            format!("{scope}:r{}w{}", u8::from(*read), u8::from(*write))
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                }
            },
        );
        println!(
            "{:<20} {:<8} {:<7} {:<44} {:<28} {}",
            entry.principal,
            u8::from(entry.workshop_steward),
            form,
            scopes,
            permissions,
            planned
        );
    }

    println!();
    if failures == 0 {
        println!(
            "PARITY OK: {} entr{} validated by load_credentials; planned rows above are exactly what the one-time migration would insert.",
            entries.len(),
            if entries.len() == 1 { "y" } else { "ies" }
        );
        ExitCode::SUCCESS
    } else {
        println!("PARITY FAILED: {failures} entr{} failed planning.", {
            if failures == 1 { "y" } else { "ies" }
        });
        ExitCode::FAILURE
    }
}
