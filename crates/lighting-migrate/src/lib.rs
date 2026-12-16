//! `lighting-migrate` — conversion between representations that are not the live
//! store.
//!
//! Today this is the D1 (hosted) export → native logical export path. It exists as
//! its own crate because migration is neither a store adapter nor a client: it
//! reads one representation and writes the logical format that
//! `lighting-store-surreal` already restores, and it must not drag the hosted SQL
//! builder or the service surface into that job.
//!
//! The contract the conversion keeps:
//!
//! * a record is converted with every field accounted for, or refused with a named
//!   reason — never dropped quietly;
//! * a field the native schema cannot carry is reported as a warning on a record
//!   that *was* converted, so fidelity limits are visible;
//! * families with no native home are counted and named as incompatible, not
//!   invented into something that looks migrated;
//! * the same input always produces the same output bytes, so a re-run is
//!   idempotent and an interrupted run can be repeated.

pub mod convert;
pub mod d1_sql;

pub use convert::{
    ConversionOutcome, ConversionReport, Disposition, FamilyReport, NATIVE_SCHEMA_VERSION,
    convert_d1_export, normalize_timestamp, semantic_canonical_hash,
};
pub use d1_sql::{D1Export, D1ImportError, D1Row, D1Value, parse_d1_export};

use std::path::Path;

use lighting_store_surreal::{ExportError, ExportSummary};

/// Parse a D1 export, convert it, and write a native logical export directory.
///
/// The written directory is the same format a live store produces, including the
/// manifest content hash, so `restore_from` accepts it and refuses nothing for
/// being foreign. A conversion with refusals still writes what converted — the
/// caller decides whether to restore it — but the report says so.
pub async fn convert_d1_file_to_logical_export(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    fence: Option<&str>,
) -> Result<(ConversionOutcome, ExportSummary), D1MigrationError> {
    let sql = tokio::fs::read_to_string(input.as_ref())
        .await
        .map_err(D1MigrationError::File)?;
    write_logical_export(&sql, output, fence).await
}

/// Convert D1 export SQL text and write it as a native logical export.
pub async fn write_logical_export(
    sql: &str,
    output: impl AsRef<Path>,
    fence: Option<&str>,
) -> Result<(ConversionOutcome, ExportSummary), D1MigrationError> {
    let parsed = parse_d1_export(sql)?;
    let outcome = convert_d1_export(&parsed);
    let summary = lighting_store_surreal::write_logical_export(
        output,
        &outcome.records,
        Some(NATIVE_SCHEMA_VERSION),
        "D1 export converted to Lantern Keeper logical records",
        fence,
    )
    .await?;
    Ok((outcome, summary))
}

#[derive(Debug, thiserror::Error)]
pub enum D1MigrationError {
    #[error("reading the D1 export failed: {0}")]
    File(#[source] std::io::Error),
    #[error("parsing the D1 export failed: {0}")]
    Parse(#[from] D1ImportError),
    #[error("writing the logical export failed: {0}")]
    Export(#[from] ExportError),
}
