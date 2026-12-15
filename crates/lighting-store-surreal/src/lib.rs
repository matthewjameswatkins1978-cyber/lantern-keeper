//! SurrealDB-backed store for Lighting.
//!
//! Not wired into the service in LK-001.

pub mod authority_store;
pub mod bounded_store;
pub mod bridge_intent_store;
pub mod config;
pub mod connection;
pub mod envelope_native;
pub mod epistemic_store;
pub mod export;
pub mod hosted_notes;
pub mod identity_store;
pub mod invalidation_bridge;
pub mod knockknock_store;
pub mod ledger_store;
pub mod logical;
pub mod memory_path_store;
pub mod memory_store;
pub mod receipt_store;
pub mod schema;
pub mod source_store;

pub use authority_store::{AuthorityRepository, SurrealAuthorityError, SurrealAuthorityRepository};
pub use bounded_store::SurrealBoundedRepository;
pub use bridge_intent_store::{SurrealBridgeIntentError, SurrealBridgeIntentRepository};
pub use config::{RedactedStoreConfig, StoreConfig};
pub use connection::{StoreError, SurrealStore};
pub use envelope_native::{NATIVE_PARTIAL_COMMIT_RISK, NativeStagedEnvelopeWriter};
pub use epistemic_store::{SurrealEpistemicError, SurrealEpistemicRepository};
pub use export::{
    CHANGE_REPORT_LIMIT, ChangeSet, ExportError, ExportSummary, RESTORE_BATCH_RECORDS,
    RestoreBatchProgress, RestoreSummary, RestoreVerification, SnapshotDescriptor,
    describe_snapshot, diff_snapshots, record_in_snapshot,
};
pub use identity_store::{SurrealIdentityError, SurrealIdentityRepository, identity_record_key};
pub use ledger_store::SurrealLedgerRepository;
pub use logical::{EXPORT_FORMAT, EXPORT_GROUPS, LogicalRecord, write_logical_export};
pub use memory_path_store::SurrealMemoryPathRepository;
pub use memory_store::{
    MAX_RANKED_ROWS, RankedLane, RankedMemories, RankedMemory, SurrealMemoryRepository,
};
pub use receipt_store::{SurrealReceiptError, SurrealReceiptRepository};
pub use source_store::SurrealSourceRepository;
