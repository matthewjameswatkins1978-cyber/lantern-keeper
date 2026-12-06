//! Read-only ACCESS-001 production credential migration planner.
//!
//! Usage: access_parity_dryrun <credentials.json> [--owner-decisions <decisions.json>]
//! Keep inputs and the digest-bearing report in approved local custody.
//! This tool never opens a database or applies a migration.

use lantern_mcp_core::{CredentialEntry, Scope, load_credentials};
use std::collections::BTreeMap;
use std::process::ExitCode;

const MUSE: &str = "muse-personal";
const READ_SCOPES: [&str; 4] = ["lantern", "main", MUSE, "nisaba"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Profile {
    steward: bool,
    grants: BTreeMap<String, (bool, bool)>,
}

#[derive(Debug, Default)]
struct OwnerDecisions {
    muse: Option<(String, String)>,
    steward: Option<String>,
}

impl OwnerDecisions {
    fn load(path: &str) -> Result<Self, String> {
        let input = std::fs::read_to_string(path)
            .map_err(|_| "could not read the owner decisions file".to_owned())?;
        let mut decisions: BTreeMap<String, String> = serde_json::from_str(&input)
            .map_err(|_| "owner decisions must be a JSON object of digest selectors".to_owned())?;
        let muse = match (
            decisions.remove("muse_retain_sha256"),
            decisions.remove("muse_retire_sha256"),
        ) {
            (None, None) => None,
            (Some(retain), Some(retire)) => {
                let retain = digest_key(&retain)?;
                let retire = digest_key(&retire)?;
                if retain == retire {
                    return Err("Muse retain and retire selectors must differ".into());
                }
                Some((retain, retire))
            }
            _ => return Err("Muse consolidation needs both retain and retire selectors".into()),
        };
        let steward = decisions
            .remove("lucy_steward_sha256")
            .map(|digest| digest_key(&digest))
            .transpose()?;
        if !decisions.is_empty() {
            return Err("unrecognized fields in owner decisions".into());
        }
        Ok(Self { muse, steward })
    }
}

#[derive(Debug)]
struct Binding {
    principal: String,
    profile: Option<Profile>,
}

#[derive(Debug)]
struct Plan {
    principals: BTreeMap<String, Profile>,
    bindings: BTreeMap<String, Binding>,
}

fn digest_key(digest: &str) -> Result<String, String> {
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("a credential selector is not a SHA-256 digest".into());
    }
    Ok(digest.to_ascii_lowercase())
}

fn canonical_scope(scope: &Scope) -> Result<String, String> {
    let normalized =
        lighting_core::normalize_scope(scope).map_err(|_| "invalid grant scope".to_owned())?;
    serde_json::to_string(&normalized).map_err(|_| "could not encode grant scope".into())
}

fn profile(entry: &CredentialEntry) -> Result<Profile, String> {
    let mut grants = BTreeMap::new();
    let mut insert = |scope: &Scope, permissions: &[String]| -> Result<(), String> {
        let bits = (
            permissions.iter().any(|p| p == "read"),
            permissions.iter().any(|p| p == "write"),
        );
        grants.insert(canonical_scope(scope)?, bits);
        Ok(())
    };
    if entry.grants.is_empty() {
        for scope in &entry.scopes {
            insert(scope, &entry.permissions)?;
        }
    } else {
        for grant in &entry.grants {
            insert(&grant.scope, &grant.permissions)?;
        }
    }
    Ok(Profile {
        steward: entry.workshop_steward,
        grants,
    })
}

fn muse_profile(scopes: &[&str], personal_write: bool) -> Profile {
    let grants = scopes
        .iter()
        .map(|scope| {
            (
                serde_json::json!({"project": scope}).to_string(),
                (true, *scope == MUSE && personal_write),
            )
        })
        .collect();
    Profile {
        steward: false,
        grants,
    }
}

fn plan(entries: &[CredentialEntry], decisions: &OwnerDecisions) -> Result<Plan, String> {
    let mut bindings = BTreeMap::new();
    for entry in entries {
        let digest = digest_key(&entry.token_sha256)?;
        if bindings
            .insert(
                digest,
                Binding {
                    principal: entry.principal.clone(),
                    profile: Some(profile(entry)?),
                },
            )
            .is_some()
        {
            return Err("repeated credential digest across production entries".into());
        }
    }

    if let Some((retain, retire)) = &decisions.muse {
        let matches_binding = |digest: &str, expected: Profile| {
            bindings.get(digest).is_some_and(|binding| {
                binding.principal == MUSE && binding.profile.as_ref() == Some(&expected)
            })
        };
        if !matches_binding(retain, muse_profile(&READ_SCOPES, false))
            || !matches_binding(retire, muse_profile(&[MUSE], true))
            || bindings
                .values()
                .filter(|binding| binding.principal == MUSE)
                .count()
                != 2
        {
            return Err("Muse consolidation does not match the exact legacy reader and redundant writer profiles".into());
        }
        bindings
            .get_mut(retain)
            .ok_or("missing Muse reader")?
            .profile = Some(muse_profile(&READ_SCOPES, true));
        bindings
            .get_mut(retire)
            .ok_or("missing redundant Muse writer")?
            .profile = None;
    }

    if let Some(steward) = &decisions.steward {
        let binding = bindings
            .get_mut(steward)
            .ok_or("approved Lucy credential is missing from the inventory")?;
        let profile = binding
            .profile
            .as_mut()
            .ok_or("a retired credential cannot become steward")?;
        if binding.principal == MUSE
            || !profile
                .grants
                .values()
                .any(|permissions| *permissions == (true, true))
        {
            return Err("Lucy steward selection must be her existing read/write credential".into());
        }
        profile.steward = true;
    }

    let mut principals = BTreeMap::new();
    for binding in bindings.values() {
        let Some(profile) = &binding.profile else {
            continue;
        };
        if let Some(previous) = principals.insert(binding.principal.clone(), profile.clone())
            && previous != *profile
        {
            return Err(format!(
                "principal {:?} has conflicting effective profiles across active bindings",
                binding.principal
            ));
        }
    }
    Ok(Plan {
        principals,
        bindings,
    })
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, decisions) = match args.as_slice() {
        [input] => (input, OwnerDecisions::default()),
        [input, flag, decisions] if flag == "--owner-decisions" => {
            (input, OwnerDecisions::load(decisions)?)
        }
        _ => return Err(
            "usage: access_parity_dryrun <credentials.json> [--owner-decisions <decisions.json>]"
                .into(),
        ),
    };
    let input = std::fs::read_to_string(path)
        .map_err(|_| "could not read the production inventory".to_owned())?;
    let entries = load_credentials(&input)
        .map_err(|_| "production registry failed credential validation".to_owned())?;
    let plan = plan(&entries, &decisions)?;

    println!("ACCESS-001 planned managed rows (read-only)");
    for (principal, profile) in &plan.principals {
        println!(
            "access_principal: ({principal:?}, workshop_steward={}, state='active', revision=0, cas_nonce=NULL)",
            u8::from(profile.steward)
        );
        for (scope, (read, write)) in &profile.grants {
            println!(
                "access_grant: ({principal:?}, scope_json={scope:?}, can_read={}, can_write={})",
                u8::from(*read),
                u8::from(*write)
            );
        }
    }
    for (digest, binding) in &plan.bindings {
        let (state, revoked_at) = if binding.profile.is_some() {
            ("active", "NULL")
        } else {
            ("revoked", "<owner>")
        };
        println!(
            "access_credential: (token_sha256={digest:?}, principal={:?}, state='{state}', created_at=<owner>, revoked_at={revoked_at})",
            binding.principal
        );
    }
    if decisions.muse.is_some() {
        println!(
            "Owner-approved change: Muse's original binding is RW on muse-personal and R on lantern, main and nisaba. The redundant binding is revoked."
        );
    }
    if decisions.steward.is_some() {
        println!(
            "Owner-approved change: Lucy's selected existing credential gains steward authority."
        );
    }
    println!(
        "PARITY OK: {} credential profiles verified ({} active, {} retired, {} active steward principals).",
        plan.bindings.len(),
        plan.bindings
            .values()
            .filter(|binding| binding.profile.is_some())
            .count(),
        plan.bindings
            .values()
            .filter(|binding| binding.profile.is_none())
            .count(),
        plan.principals
            .values()
            .filter(|profile| profile.steward)
            .count(),
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("PARITY FAILED: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, params};
    use serde_json::json;

    fn muse_entries() -> Vec<CredentialEntry> {
        load_credentials(
            &json!({"credentials": [
                {"principal": MUSE, "token_sha256": "a".repeat(64),
                 "scopes": READ_SCOPES.map(|scope| json!({"project": scope})),
                 "permissions": ["read"]},
                {"principal": MUSE, "token_sha256": "b".repeat(64),
                 "scopes": [{"project": MUSE}], "permissions": ["read", "write"]},
                {"principal": "other", "token_sha256": "c".repeat(64),
                 "scopes": [{"project": "lantern"}], "permissions": ["read"]}
            ]})
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn consolidation_requires_the_explicit_matching_owner_decision() {
        let entries = muse_entries();
        assert!(plan(&entries, &OwnerDecisions::default()).is_err());
        let inverted = OwnerDecisions {
            muse: Some(("b".repeat(64), "a".repeat(64))),
            steward: None,
        };
        assert!(plan(&entries, &inverted).is_err());
    }

    #[test]
    fn consolidated_rows_keep_only_original_muse_binding_usable() {
        let entries = muse_entries();
        let decisions = OwnerDecisions {
            muse: Some(("a".repeat(64), "b".repeat(64))),
            steward: None,
        };
        let planned = plan(&entries, &decisions).unwrap();
        assert_eq!(planned.principals["other"], profile(&entries[2]).unwrap());

        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
            .unwrap();
        db.execute_batch(lighting_store_d1::ACCESS_SCHEMA_SQL)
            .unwrap();
        for (principal, profile) in planned.principals {
            db.execute("INSERT INTO access_principal (principal, state, updated_at) VALUES (?, 'active', 'fixture')",
                [&principal]).unwrap();
            for (scope, (read, write)) in profile.grants {
                db.execute(
                    "INSERT INTO access_grant VALUES (?, ?, ?, ?)",
                    params![principal, scope, read, write],
                )
                .unwrap();
            }
        }
        for (digest, binding) in planned.bindings {
            let state = if binding.profile.is_some() {
                "active"
            } else {
                "revoked"
            };
            db.execute("INSERT INTO access_credential (token_sha256, principal, state, created_at) VALUES (?, ?, ?, 'fixture')",
                params![digest, binding.principal, state]).unwrap();
        }
        let mut stmt = db.prepare("SELECT scope_json, can_read, can_write FROM access_credential c JOIN access_grant g ON c.principal = g.principal WHERE c.token_sha256 = ? AND c.state = 'active'").unwrap();
        let grants_for = |digest: String| {
            stmt.query_map([digest], |row| {
                Ok((row.get(0)?, (row.get(1)?, row.get(2)?)))
            })
            .unwrap()
            .collect::<rusqlite::Result<BTreeMap<String, (bool, bool)>>>()
            .unwrap()
        };
        let mut grants_for = grants_for;
        assert_eq!(
            grants_for("a".repeat(64)),
            muse_profile(&READ_SCOPES, true).grants
        );
        assert!(grants_for("b".repeat(64)).is_empty());
    }

    #[test]
    fn steward_elevation_cannot_spread_to_a_sibling_binding() {
        let entries = load_credentials(
            &json!({"credentials": [
                {"principal":"lucy", "token_sha256":"a".repeat(64),
                 "scopes":[{"project":"lantern"}], "permissions":["read","write"]},
                {"principal":"lucy", "token_sha256":"b".repeat(64),
                 "scopes":[{"project":"lantern"}], "permissions":["read","write"]}
            ]})
            .to_string(),
        )
        .unwrap();
        let baseline = plan(&entries, &OwnerDecisions::default()).unwrap();
        assert_eq!(baseline.principals.len(), 1);
        assert_eq!(baseline.bindings.len(), 2);
        let decisions = OwnerDecisions {
            muse: None,
            steward: Some("a".repeat(64)),
        };
        assert!(plan(&entries, &decisions).is_err());
        assert!(plan(&entries[..1], &decisions).unwrap().principals["lucy"].steward);
    }
}
