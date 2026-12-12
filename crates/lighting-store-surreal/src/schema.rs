/// Highest native schema version this build writes and restores.
///
/// A restore refuses an export whose manifest declares a newer version, because
/// the older binary cannot know what the newer schema means. Restoring an older
/// export is allowed: its records still satisfy the current schema, and migrations
/// have already run on the target.
pub const NATIVE_SCHEMA_VERSION: i64 = 13;

pub const BOOTSTRAP_QUERY: &str = r#"
DEFINE TABLE IF NOT EXISTS __lighting_schema SCHEMALESS;
UPSERT __lighting_schema:bootstrap CONTENT {
    project: "Lantern Keeper",
    service: "Lighting",
    version: 1,
    updated_at: time::now()
};
"#;
