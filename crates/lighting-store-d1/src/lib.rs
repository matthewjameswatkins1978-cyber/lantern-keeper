//! D1/SQLite storage seam for the LK-CUTOVER-001 hosted candidate.
//!
//! This crate owns the **SQL batch construction** for the hosted write path
//! and the bounded scoped reads. It deliberately does not own a database
//! handle: callers hand the produced statements to a D1 `batch()` (or a
//! local SQLite executor in tests) so the same construction is what both
//! the deployed worker and the proof tests exercise.
//!
//! Atomicity model (see `docs/hosted-m1-d1-atomicity.md`):
//! * one logical transition is one D1 batch, which is transactional and
//!   rolls back entirely if any statement fails;
//! * the expected-revision precondition is enforced in the database by two
//!   cooperating guards: UNIQUE on `belief_revision (belief_id,
//!   from_updated_at)` aborts reuse of a consumed token, and the
//!   `belief_cas_expected` trigger aborts a token the database never
//!   issued. A conditional `UPDATE` returning zero rows is deliberately
//!   not used as rollback — it cannot abort anything;
//! * the idempotency receipt is written inside the same boundary and its
//!   primary key aborts a racing duplicate.
//!
//! Batch-construction honesty note: there is no executor or worker in this
//! crate, so "the same statements test and deploy paths use" is a design
//! property (both consume [`build_correction_batch`]), not yet a
//! demonstrated one, and the rusqlite harness emulates D1 batch semantics.
//! Do not report this as D1-proven until the deployed lane runs it.

pub use lighting_core::WRITE_ENVELOPE_VERSION;

/// The checked-in hosted schema, applied by Work at deployment.
pub const SCHEMA_SQL: &str = include_str!("../migrations/0001_hosted_schema.sql");

/* LK-Q17: remember-path migration (additive). Tests apply both; Work
/// applies 0002 after the already-deployed 0001. */
pub const REMEMBER_SCHEMA_SQL: &str = include_str!("../migrations/0002_hosted_remember.sql");

pub const REMEMBER_ATTR_SCHEMA_SQL: &str = include_str!("../migrations/0003_hosted_actor.sql");

/// LK-12A explicit source-alias migration (additive). Tests apply it;
/// deployment applies 0005 after the already-deployed migrations. Applying
/// the schema creates no alias rows and grants nothing.
pub const SOURCE_ALIAS_SCHEMA_SQL: &str = include_str!("../migrations/0005_source_alias.sql");

/// Hard bound on candidates returned by a scoped read (v1.1: <=128 total).
pub const MAX_CANDIDATES: usize = 128;

/// Canonical hosted timestamp: RFC3339 UTC, nanosecond precision,
/// trailing Z — exactly `YYYY-MM-DDTHH:MM:SS.fffffffffZ` (30 chars).
/// String ordering is only chronological at fixed width.
pub fn is_canonical_timestamp(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 30 {
        return false;
    }
    const DIGITS: [usize; 19] = [
        0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18, 20, 21, 22, 23, 24,
    ];
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'.'
        || bytes[29] != b'Z'
    {
        return false;
    }
    DIGITS.iter().all(|i| bytes[*i].is_ascii_digit())
}

#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Text(String),
    Integer(i64),
    Real(f64),
    Null,
}

impl From<&str> for SqlValue {
    fn from(value: &str) -> Self {
        SqlValue::Text(value.to_owned())
    }
}

impl From<String> for SqlValue {
    fn from(value: String) -> Self {
        SqlValue::Text(value.to_owned())
    }
}

impl From<i64> for SqlValue {
    fn from(value: i64) -> Self {
        SqlValue::Integer(value)
    }
}

#[derive(Debug, Clone)]
pub struct SqlStatement {
    pub sql: String,
    pub params: Vec<SqlValue>,
}

impl SqlStatement {
    pub fn new(sql: impl Into<String>, params: Vec<SqlValue>) -> Self {
        Self {
            sql: sql.into(),
            params,
        }
    }
}

/// Everything one accepted keyed correction needs, pre-resolved by the
/// service layer. Keeping it a plain struct means the batch builder stays
/// pure and testable without a store.
#[derive(Debug, Clone)]
pub struct KeyedCorrection {
    pub revision_id: String,
    pub target_belief_id: String,
    /// The belief's current `updated_at` token; the CAS precondition.
    pub expected_revision: String,
    /// The `updated_at` token this transition moves the belief to.
    pub new_revision: String,
    /// The governed human-readable value after this transition. Stored in
    /// `belief.current_value` by the same batch so the projection, the
    /// revision token and the readable value can never disagree.
    pub new_value: String,
    pub revision_payload: String,
    pub belief_payload: String,
    pub principal: String,
    pub scope_hash: String,
    pub idempotency_key: String,
    pub payload_hash: String,
    pub receipt_id: String,
    pub accepted_at: String,
    pub result_json: String,
}

/// Why a correction batch was refused before touching the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchRefusal {
    /// The transition advances nowhere; accepting it would burn an
    /// idempotency token for a no-op.
    NoOpAdvance,
    /// A key part contains the `|` composite separator, which would make
    /// two distinct bindings collide on one composite key.
    KeySeparator,
    /// `accepted_at` is not a canonical hosted timestamp; accepting it
    /// would silently break chronological ordering.
    NonCanonicalTimestamp,
    /// The note content is blank: an empty note must never be stored.
    BlankContent,
    /// An access-mutation input is malformed (blank principal, negative
    /// revision, unknown state, blank scope). Fail closed before any SQL.
    InvalidInput(String),
}

impl std::fmt::Display for BatchRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BatchRefusal::NoOpAdvance => write!(f, "new_revision equals expected_revision"),
            BatchRefusal::KeySeparator => write!(f, "key part contains '|'"),
            BatchRefusal::NonCanonicalTimestamp => write!(f, "accepted_at is not canonical"),
            BatchRefusal::BlankContent => write!(f, "content is blank"),
            BatchRefusal::InvalidInput(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for BatchRefusal {}

/// Build the single atomic batch for an accepted keyed correction.
///
/// Refusals ([`BatchRefusal`]) are returned before any statement is built,
/// so a refused correction can never be half-constructed. Statement order
/// is chosen for the constraint interactions, not for partial application:
/// the batch is all-or-nothing regardless of order, so the guard insert
/// goes first to make the failure mode obvious in logs.
pub fn build_correction_batch(w: &KeyedCorrection) -> Result<Vec<SqlStatement>, BatchRefusal> {
    if w.new_revision == w.expected_revision {
        return Err(BatchRefusal::NoOpAdvance);
    }
    if w.principal.contains('|') || w.scope_hash.contains('|') || w.idempotency_key.contains('|') {
        return Err(BatchRefusal::KeySeparator);
    }
    if !is_canonical_timestamp(&w.accepted_at) {
        return Err(BatchRefusal::NonCanonicalTimestamp);
    }
    Ok(vec![
        // 1. CAS guard + immutable revision history. UNIQUE(belief_id,
        //    from_updated_at) aborts the batch when the transition is stale
        //    or a duplicate; the belief_cas_expected trigger aborts a
        //    forged token. Both fire before anything else is written.
        SqlStatement::new(
            "INSERT INTO belief_revision (id, belief_id, from_updated_at, payload, created_at) VALUES (?, ?, ?, ?, ?)",
            vec![
                w.revision_id.clone().into(),
                w.target_belief_id.clone().into(),
                w.expected_revision.clone().into(),
                w.revision_payload.clone().into(),
                w.accepted_at.clone().into(),
            ],
        ),
        // 2. Advance the governed projection: token, value and payload
        // move together or the batch rolls back.
        SqlStatement::new(
            "UPDATE belief SET updated_at = ?, current_value = ?, payload = ? WHERE id = ?",
            vec![
                w.new_revision.clone().into(),
                w.new_value.clone().into(),
                w.belief_payload.clone().into(),
                w.target_belief_id.clone().into(),
            ],
        ),
        // 3. Idempotency receipt inside the boundary. PRIMARY KEY aborts a
        //    racing writer that reuses the same composite key.
        SqlStatement::new(
            "INSERT INTO correction_idempotency (key, principal, scope_hash, idempotency_key, payload_hash, result_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                idempotency_composite_key(&w.principal, &w.scope_hash, &w.idempotency_key).into(),
                w.principal.clone().into(),
                w.scope_hash.clone().into(),
                w.idempotency_key.clone().into(),
                w.payload_hash.clone().into(),
                w.result_json.clone().into(),
                w.accepted_at.clone().into(),
            ],
        ),
        // 4. Mutation receipt, also inside the boundary. `staged` counts
        //    governed domain writes in this batch (the projection advance
        //    = 1); receipts are bookkeeping, not staged.
        SqlStatement::new(
            "INSERT INTO mutation_receipt (receipt_id, envelope_version, principal, scope_hash, payload_hash, staged, accepted_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                w.receipt_id.clone().into(),
                WRITE_ENVELOPE_VERSION.into(),
                w.principal.clone().into(),
                w.scope_hash.clone().into(),
                w.payload_hash.clone().into(),
                1i64.into(),
                w.accepted_at.clone().into(),
            ],
        ),
    ])
}

/// Composite idempotency key: principal + scope hash + caller key.
///
/// Deliberately *binding*, not global contention: the same caller key under
/// a different principal or scope is a distinct write and can never replay
/// this receipt. A cross-principal conflict would itself be an existence
/// oracle, so a global key space would violate the no-leakage rule.
pub fn idempotency_composite_key(principal: &str, scope_hash: &str, caller_key: &str) -> String {
    format!("{principal}|{scope_hash}|{caller_key}")
}

/// Scoped belief candidate read: bounded, indexed, zero-write.
///
/// `limit == 0` returns no rows — the hosted surface never represents an
/// unbounded result. Anything above [`MAX_CANDIDATES`] is clamped.
/// Ordering is chronological only for canonical timestamps (see schema).
pub fn scoped_belief_candidates(
    scope_hash: &str,
    include_stale: bool,
    limit: usize,
) -> SqlStatement {
    let effective = limit.min(MAX_CANDIDATES);
    if effective == 0 {
        return SqlStatement::new("SELECT id, payload, updated_at FROM belief WHERE 0", vec![]);
    }
    if include_stale {
        SqlStatement::new(
            "SELECT id, payload, updated_at FROM belief WHERE scope_hash = ? ORDER BY updated_at DESC, id ASC LIMIT ?",
            vec![scope_hash.into(), (effective as i64).into()],
        )
    } else {
        SqlStatement::new(
            "SELECT id, payload, updated_at FROM belief WHERE scope_hash = ? AND stale = 0 ORDER BY updated_at DESC, id ASC LIMIT ?",
            vec![scope_hash.into(), (effective as i64).into()],
        )
    }
}

/// Scoped search: LIKE patterns bound as parameters (never interpolated),
/// scoped by index, clamped to [`MAX_CANDIDATES`]. Zero-write. Empty
/// patterns return no rows rather than an unscoped scan. Superseded (stale)
/// beliefs are suppressed here exactly as in [`scoped_belief_candidates`];
/// explicit history reads are the only stale-visible path.
pub fn search_beliefs(scope_hash: &str, patterns: &[String], limit: usize) -> SqlStatement {
    search_beliefs_between(scope_hash, patterns, limit, None)
}

/// [`search_beliefs`] restricted to an optional recorded-time window over
/// `updated_at`. The window narrows the candidate set; it never makes a
/// superseded belief visible — `stale = 0` still applies first.
pub fn search_beliefs_between(
    scope_hash: &str,
    patterns: &[String],
    limit: usize,
    window: Option<&RecordedWindow>,
) -> SqlStatement {
    let effective = limit.min(MAX_CANDIDATES);
    if effective == 0 || patterns.is_empty() {
        return SqlStatement::new("SELECT id, payload, updated_at FROM belief WHERE 0", vec![]);
    }
    let mut sql = String::from(
        "SELECT id, payload, updated_at FROM belief WHERE scope_hash = ? AND stale = 0 AND (",
    );
    for index in 0..patterns.len() {
        if index > 0 {
            sql.push_str(" OR ");
        }
        sql.push_str("(payload LIKE ? COLLATE NOCASE)");
    }
    sql.push(')');
    let mut params = vec![SqlValue::Text(scope_hash.to_owned())];
    for pattern in patterns {
        params.push(SqlValue::Text(pattern.clone()));
    }
    push_window(&mut sql, &mut params, "updated_at", window);
    sql.push_str(" ORDER BY updated_at DESC, id ASC LIMIT ?");
    params.push(SqlValue::Integer(effective as i64));
    SqlStatement::new(sql, params)
}

/// Point lookup of one belief inside its scope. Read-only; a missing row is
/// a typed not-found upstream, never an existence oracle across scopes.
pub fn belief_detail(belief_id: &str, scope_hash: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT id, scope, scope_hash, holder_key, subject_key, predicate_key, current_value, state, stale, updated_at, payload FROM belief WHERE id = ? AND scope_hash = ? LIMIT 1",
        vec![belief_id.into(), scope_hash.into()],
    )
}

/// Revision lineage for one belief, newest first, clamped (max 64).
/// `from_updated_at` is the consumed token; `created_at` orders history.
pub fn belief_revisions(belief_id: &str, limit: usize) -> SqlStatement {
    let effective = limit.clamp(1, 64);
    SqlStatement::new(
        "SELECT from_updated_at, created_at, payload FROM belief_revision WHERE belief_id = ? ORDER BY created_at DESC, id DESC LIMIT ?",
        vec![belief_id.into(), (effective as i64).into()],
    )
}

/// Replay lookup for a keyed write. Returns the stored result row if this
/// exact composite key was already accepted.
pub fn lookup_idempotency(composite_key: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT key, payload_hash, result_json FROM correction_idempotency WHERE key = ?",
        vec![composite_key.into()],
    )
}

/* ---------------------------------------------------------------------------
 * LK-Q17 hosted capture: ordinary remember (note, not claim).
 *
 * A remembered note is a Source row (kind 'note', byte-exact content) plus
 * a scoped memory_item row pointing at it. It is NEVER an epistemic_claim:
 * the schema has no claim write here by construction, so ordinary capture
 * cannot silently promote a note into a verified claim.
 *
 * Replay uses remember_idempotency with the same binding rule as
 * corrections (principal|scope|caller key). Source/memory rows use
 * deterministic ids so a replayed batch collides benignly instead of
 * duplicating, but the receipt lookup short-circuits first.
 * ---------------------------------------------------------------------------
 */

/// Everything one accepted keyed remember needs, pre-resolved by the worker.
#[derive(Debug, Clone)]
pub struct RememberInput {
    pub source_id: String,
    pub memory_id: String,
    pub principal: String,
    pub scope_hash: String,
    pub actor: String,
    pub content: String,
    /// Raw content fingerprint (sha256 of bytes): identifies WHAT was
    /// remembered, independent of who/where/with-what-key. Two keys over
    /// the same bytes MUST yield the same fingerprint.
    pub fingerprint: String,
    /// Replay envelope digest (envelope|composite|content): identifies the
    /// keyed write for idempotency. NEVER reuse as the content fingerprint.
    pub payload_hash: String,
    pub receipt_id: String,
    pub accepted_at: String,
    pub result_json: String,
    pub idempotency_key: String,
}

/// Build the single atomic batch for an accepted keyed remember.
///
/// Statement 1 (source) uses INSERT ... ON CONFLICT DO NOTHING: the same
/// bytes re-remembered resolve to the same source row instead of failing.
/// Statements 2-3 carry the write's identity and abort duplicates.
/// Statement 4 is the mutation receipt inside the same boundary, so a
/// remember carries durable proof exactly like a correction (LK pairing
/// repair gate): `staged` counts the one governed domain write (the
/// memory row); receipts are bookkeeping, not staged.
pub fn build_remember_batch(w: &RememberInput) -> Result<Vec<SqlStatement>, BatchRefusal> {
    if w.content.trim().is_empty() {
        return Err(BatchRefusal::BlankContent);
    }
    if w.principal.contains('|') || w.scope_hash.contains('|') || w.idempotency_key.contains('|') {
        return Err(BatchRefusal::KeySeparator);
    }
    if !is_canonical_timestamp(&w.accepted_at) {
        return Err(BatchRefusal::NonCanonicalTimestamp);
    }
    Ok(vec![
        SqlStatement::new(
            "INSERT INTO source (id, kind, title, content, fingerprint, created_at) VALUES (?, 'note', ?, ?, ?, ?) ON CONFLICT(id) DO NOTHING",
            vec![
                w.source_id.clone().into(),
                w.receipt_id.clone().into(),
                w.content.clone().into(),
                w.fingerprint.clone().into(),
                w.accepted_at.clone().into(),
            ],
        ),
        SqlStatement::new(
            "INSERT INTO memory_item (id, scope_hash, content, kind, salience, archived, payload, created_at, source_id, actor) VALUES (?, ?, ?, 'note', 0.0, 0, ?, ?, ?, ?)",
            vec![
                w.memory_id.clone().into(),
                w.scope_hash.clone().into(),
                w.content.clone().into(),
                w.content.clone().into(),
                w.accepted_at.clone().into(),
                w.source_id.clone().into(),
                w.actor.clone().into(),
            ],
        ),
        SqlStatement::new(
            "INSERT INTO remember_idempotency (key, principal, scope_hash, idempotency_key, payload_hash, result_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                idempotency_composite_key(&w.principal, &w.scope_hash, &w.idempotency_key).into(),
                w.principal.clone().into(),
                w.scope_hash.clone().into(),
                w.idempotency_key.clone().into(),
                w.payload_hash.clone().into(),
                w.result_json.clone().into(),
                w.accepted_at.clone().into(),
            ],
        ),
        SqlStatement::new(
            "INSERT INTO mutation_receipt (receipt_id, envelope_version, principal, scope_hash, payload_hash, staged, accepted_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            vec![
                w.receipt_id.clone().into(),
                WRITE_ENVELOPE_VERSION.into(),
                w.principal.clone().into(),
                w.scope_hash.clone().into(),
                w.payload_hash.clone().into(),
                1i64.into(),
                w.accepted_at.clone().into(),
            ],
        ),
    ])
}

/// Replay lookup for a keyed remember. Same shape as corrections.
pub fn lookup_remember(composite_key: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT key, payload_hash, result_json FROM remember_idempotency WHERE key = ?",
        vec![composite_key.into()],
    )
}

/// Half-open recorded-time window over canonical timestamps.
///
/// `after` is inclusive, `before` is exclusive, and either side may be absent.
/// This filters by the timestamp the row *records*, not by any validity window:
/// the hosted schema carries `created_at` / `known_at` / `updated_at` only, so
/// "what was true then" is not answerable here and must not be implied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedWindow {
    pub after: Option<String>,
    pub before: Option<String>,
}

impl RecordedWindow {
    /// A window with neither side set is not a window at all: callers should
    /// pass `None` so the read stays exactly as it was before EW5.
    pub fn is_empty(&self) -> bool {
        self.after.is_none() && self.before.is_none()
    }
}

/// Append the window predicate and its bound parameters. Values are never
/// interpolated: the caller's timestamps stay bound parameters, like every
/// other read in this module.
fn push_window(
    sql: &mut String,
    params: &mut Vec<SqlValue>,
    column: &str,
    window: Option<&RecordedWindow>,
) {
    let Some(window) = window.filter(|window| !window.is_empty()) else {
        return;
    };
    if let Some(after) = &window.after {
        sql.push_str(&format!(" AND {column} >= ?"));
        params.push(SqlValue::Text(after.clone()));
    }
    if let Some(before) = &window.before {
        sql.push_str(&format!(" AND {column} < ?"));
        params.push(SqlValue::Text(before.clone()));
    }
}

/// Bounded scoped note list, newest first, with the `source_id` handle that
/// [`source_bytes`] resolves to exact content. Zero-write. A row written
/// before schema 0002 reports a NULL handle honestly; none is invented.
pub fn memory_note_list(scope_hash: &str, limit: usize) -> SqlStatement {
    memory_note_list_between(scope_hash, limit, None)
}

/// [`memory_note_list`] restricted to an optional recorded-time window over
/// `created_at`. Archived notes stay invisible: the window narrows what is
/// current, it cannot resurrect what was archived.
pub fn memory_note_list_between(
    scope_hash: &str,
    limit: usize,
    window: Option<&RecordedWindow>,
) -> SqlStatement {
    let effective = limit.min(MAX_CANDIDATES);
    if effective == 0 {
        return SqlStatement::new(
            "SELECT id, content, created_at, source_id FROM memory_item WHERE 0",
            vec![],
        );
    }
    let mut sql = String::from(
        "SELECT id, content, created_at, source_id FROM memory_item WHERE scope_hash = ? AND archived = 0",
    );
    let mut params = vec![SqlValue::Text(scope_hash.to_owned())];
    push_window(&mut sql, &mut params, "created_at", window);
    sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT ?");
    params.push(SqlValue::Integer(effective as i64));
    SqlStatement::new(sql, params)
}

pub fn search_memory_notes(scope_hash: &str, patterns: &[String], limit: usize) -> SqlStatement {
    search_memory_notes_between(scope_hash, patterns, limit, None)
}

/// [`search_memory_notes`] restricted to an optional recorded-time window.
pub fn search_memory_notes_between(
    scope_hash: &str,
    patterns: &[String],
    limit: usize,
    window: Option<&RecordedWindow>,
) -> SqlStatement {
    let effective = limit.min(MAX_CANDIDATES);
    if effective == 0 || patterns.is_empty() {
        return SqlStatement::new(
            "SELECT id, content, created_at, source_id FROM memory_item WHERE 0",
            vec![],
        );
    }
    let mut sql = String::from(
        "SELECT id, content, created_at, source_id FROM memory_item WHERE scope_hash = ? AND archived = 0 AND (",
    );
    for index in 0..patterns.len() {
        if index > 0 {
            sql.push_str(" OR ");
        }
        sql.push_str("(content LIKE ? COLLATE NOCASE)");
    }
    sql.push(')');
    let mut params = vec![SqlValue::Text(scope_hash.to_owned())];
    for pattern in patterns {
        params.push(SqlValue::Text(pattern.clone()));
    }
    push_window(&mut sql, &mut params, "created_at", window);
    sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT ?");
    params.push(SqlValue::Integer(effective as i64));
    SqlStatement::new(sql, params)
}

/// Max independently selected named notes, not a larger broad recall cap.
pub const MAX_TITLE_CANDIDATES: usize = 8;

/// Scoped read for stored source titles (imports), independent of broad body
/// search. Match the literal title or a name before a subtitle separator;
/// incidental body mentions and bare word-prefixes are not title evidence.
/// Case-insensitivity here is SQLite's ASCII NOCASE, not a Unicode fold.
pub fn search_note_titles(
    scope_hash: &str,
    title: &str,
    window: Option<&RecordedWindow>,
) -> SqlStatement {
    // A colon and conventional subtitle separators are equivalent for name
    // lookup: e.g. "Name: Guide" can match the stored "Name — Guide".
    let cue = title
        .replace(" — ", ": ")
        .replace(" – ", ": ")
        .replace(" - ", ": ")
        .replace(" | ", ": ");
    let mut sql = String::from(
        "WITH RECURSIVE paths AS (
           SELECT m.id, m.created_at, m.source_id, s.created_at AS source_time,
                  trim(s.title) AS title,
                  CASE WHEN s.kind = 'markdown' AND lower(substr(trim(s.title), -3)) = '.md'
                       THEN 1 ELSE 0 END AS file_title
           FROM memory_item m INNER JOIN source s ON s.id = m.source_id
           WHERE m.scope_hash = ? AND m.archived = 0 AND m.kind = 'note'",
    );
    let mut params = vec![scope_hash.into()];
    push_window(&mut sql, &mut params, "m.created_at", window);
    params.push(cue.into());
    // Exact title first, then newest stored source. Time is only a tie-break;
    // this does not infer which version is canonical or more authoritative.
    // Numbered cue follows any timestamp parameters that are already bound.
    let cue_index = params.len();
    sql.push_str(&format!(
        " AND instr(lower(replace(replace(replace(replace(trim(s.title),
                      ' — ', ': '), ' – ', ': '), ' - ', ': '), ' | ', ': ')),
                    lower(?{cue_index})) > 0
           UNION ALL
           SELECT id, source_id, created_at, source_time,
                  substr(title, instr(title, '/') + 1), file_title
           FROM paths WHERE file_title = 1 AND instr(title, '/') > 0
         ), named AS (
           SELECT id, source_id, created_at, source_time,
                  replace(replace(replace(replace(
                    CASE WHEN file_title = 1 THEN substr(title, 1, length(title) - 3)
                         ELSE title END,
                    ' — ', ': '), ' – ', ': '), ' - ', ': '), ' | ', ': ') AS title
           FROM paths WHERE file_title = 0 OR instr(title, '/') = 0
         )
         SELECT id, (SELECT content FROM memory_item
                     WHERE id = named.id AND scope_hash = ?1) AS content,
                created_at, source_id FROM named
         WHERE title = ?{cue_index} COLLATE NOCASE
           OR substr(title, 1, length(?{cue_index}) + 2) = (?{cue_index} || ': ') COLLATE NOCASE
         ORDER BY (title = ?{cue_index} COLLATE NOCASE) DESC,
                  source_time DESC, created_at DESC, id ASC LIMIT ?"
    ));
    params.push(SqlValue::Integer(MAX_TITLE_CANDIDATES as i64));
    SqlStatement::new(sql, params)
}

/// Maximum normalized alias length in characters. Registration and lookup
/// share this one bound (the worker's cue gate uses the same constant), so
/// an alias that could never be probed can never be registered either.
pub const MAX_ALIAS_CHARS: usize = 120;

/// Canonical form for an explicit alias: Unicode lowercase with every
/// whitespace run collapsed to one space and edges trimmed. This is an
/// exact-equality key, not a fuzzy or substring match: dropped accents,
/// substituted letters, or reordered words are different keys. Welsh and
/// English names normalize through the same rule; no transliteration is
/// invented.
pub fn normalize_alias(alias: &str) -> String {
    alias
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Register one explicit alias for a source inside one scope. Registration
/// is idempotent (`INSERT OR IGNORE` on the composite key) and creates no
/// authority: it only makes this exact normalized name resolvable later.
/// The statement itself enforces the pairing: it inserts only when an
/// active (unarchived) note with this source already exists **in this same
/// scope** — a mismatched scope, a missing source, or an archived target
/// inserts nothing. An alias normalizing to empty or longer than
/// [`MAX_ALIAS_CHARS`] likewise registers nothing. The builder has no
/// database handle, so enforcement lives in the executed statement, not in
/// caller discipline. Executing against a pre-0005 schema errors visibly.
pub fn register_source_alias(
    scope_hash: &str,
    alias: &str,
    source_id: &str,
    created_at: &str,
) -> SqlStatement {
    let alias_norm = normalize_alias(alias);
    if alias_norm.is_empty() || alias_norm.chars().count() > MAX_ALIAS_CHARS {
        return SqlStatement::new(
            "INSERT OR IGNORE INTO source_alias (scope_hash, alias_norm, source_id, created_at) SELECT ?1, ?2, ?3, ?4 WHERE 0",
            vec![
                scope_hash.into(),
                alias_norm.into(),
                source_id.into(),
                created_at.into(),
            ],
        );
    }
    SqlStatement::new(
        "INSERT OR IGNORE INTO source_alias (scope_hash, alias_norm, source_id, created_at) SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM memory_item m WHERE m.scope_hash = ?1 AND m.source_id = ?3 AND m.archived = 0 AND m.kind = 'note')",
        vec![
            scope_hash.into(),
            alias_norm.into(),
            source_id.into(),
            created_at.into(),
        ],
    )
}

/// Resolve an explicit alias inside the authorised scope: an alias-first
/// indexed exact-equality point lookup (`CROSS JOIN` pins `source_alias`
/// as the outer loop — the planner may not flip it behind a scope scan),
/// then a scoped source lookup per alias row via
/// `memory_item_source_scope`. It never scans source titles or note
/// bodies, never crosses scope (alias scope, note scope, and caller scope
/// must agree), and returns every in-scope source the alias points at —
/// capped at [`MAX_TITLE_CANDIDATES`], newest first only as a display
/// order, never as a canonicality claim. More than one row is ambiguity
/// the caller must disclose, not a version to pick silently. Aliases
/// normalizing to empty or longer than [`MAX_ALIAS_CHARS`] resolve to
/// nothing, matching registration.
pub fn search_note_aliases(
    scope_hash: &str,
    alias: &str,
    window: Option<&RecordedWindow>,
) -> SqlStatement {
    let alias_norm = normalize_alias(alias);
    if alias_norm.is_empty() || alias_norm.chars().count() > MAX_ALIAS_CHARS {
        return SqlStatement::new(
            "SELECT id, content, created_at, source_id FROM memory_item WHERE 0",
            vec![],
        );
    }
    let mut sql = String::from(
        "SELECT m.id, m.content, m.created_at, m.source_id FROM source_alias a CROSS JOIN memory_item m ON m.source_id = a.source_id WHERE a.scope_hash = ? AND a.alias_norm = ? AND m.scope_hash = a.scope_hash AND m.archived = 0 AND m.kind = 'note'",
    );
    let mut params = vec![scope_hash.into(), alias_norm.into()];
    push_window(&mut sql, &mut params, "m.created_at", window);
    sql.push_str(" ORDER BY m.created_at DESC, m.id ASC LIMIT ?");
    params.push(SqlValue::Integer(MAX_TITLE_CANDIDATES as i64));
    SqlStatement::new(sql, params)
}

/// Resolve a source handle inside the active scoped note projection.
pub fn note_by_source_id(
    scope_hash: &str,
    source_id: &str,
    window: Option<&RecordedWindow>,
) -> SqlStatement {
    let mut sql = String::from(
        "SELECT id, content, created_at, source_id FROM memory_item
         WHERE scope_hash = ? AND source_id = ? AND archived = 0 AND kind = 'note'",
    );
    let mut params = vec![scope_hash.into(), source_id.into()];
    push_window(&mut sql, &mut params, "created_at", window);
    sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT 1");
    SqlStatement::new(sql, params)
}

/// Exact source-bytes point read, scope-confined through the owning note.
/// A source with no note in the caller's scope is invisible (no cross-scope
/// oracle), and a missing row is a typed not-found upstream.
pub fn source_bytes(source_id: &str, scope_hash: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT s.id, s.content, s.kind, s.fingerprint, s.created_at FROM source s INNER JOIN memory_item m ON m.source_id = s.id WHERE s.id = ? AND m.scope_hash = ? LIMIT 1",
        vec![source_id.into(), scope_hash.into()],
    )
}

/* ---------------------------------------------------------------------------
 * ACCESS-001 §6: managed grant authority (additive, provider-enforced).
 *
 * Pure statement builders only — the worker executes them against the live
 * D1 binding. Truth semantics live in the 0004 migration header and the
 * worker: after the owner-authorised cutover flag is set, a database outage
 * fails closed and a managed revoked identity can never be revived by the
 * legacy secret registry. No raw bearer token is ever stored here; only
 * the SHA-256 digest binding identifier.
 * ---------------------------------------------------------------------------
 */

/// The 0004 managed-grant DDL, applied by tests and the one-time deployment
/// migration step.
pub const ACCESS_SCHEMA_SQL: &str = include_str!("../migrations/0004_access_grants.sql");

/// schema_meta key that only the explicit owner-authorised cutover step sets.
pub const ACCESS_CUTOVER_KEY: &str = "access_managed_cutover";

/// Managed credential lookup by bearer digest: `(principal, state)` or no
/// row. The digest is the binding identifier.
pub fn access_credential_state(token_sha256: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT principal, state FROM access_credential WHERE token_sha256 = ? LIMIT 1",
        vec![token_sha256.into()],
    )
}

/// Principal state read: steward flag, active/revoked, current revision.
pub fn access_principal_state(principal: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT workshop_steward, state, revision, cas_nonce FROM access_principal WHERE principal = ? LIMIT 1",
        vec![principal.into()],
    )
}

/// Current per-scope grants for a principal, canonical scope JSON first so
/// the worker can rebuild the validated ScopeGrant form byte-identically.
pub fn access_grants_for(principal: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT scope_json, can_read, can_write FROM access_grant WHERE principal = ? ORDER BY scope_json ASC",
        vec![principal.into()],
    )
}

/// Bounded principal list for the admin readback surface.
pub fn access_principals_list(limit: usize) -> SqlStatement {
    let effective = limit.min(MAX_CANDIDATES);
    SqlStatement::new(
        "SELECT principal, workshop_steward, state, revision, updated_at FROM access_principal ORDER BY principal ASC LIMIT ?",
        vec![SqlValue::Integer(effective as i64)],
    )
}

/// Credential metadata for conversational access readback.
pub fn access_credentials_for(principal: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT state, created_at FROM access_credential WHERE principal = ? ORDER BY created_at ASC, token_sha256 ASC",
        vec![principal.into()],
    )
}

/// Access receipts bind (principal, request_kind, caller idempotency key);
/// the composite string is the primary key, like remember/correction.
pub fn access_idempotency_composite_key(
    principal: &str,
    request_kind: &str,
    caller_key: &str,
) -> String {
    format!("{principal}|{request_kind}|{caller_key}")
}

pub fn access_receipt_lookup(composite_key: &str) -> SqlStatement {
    SqlStatement::new(
        "SELECT payload_hash, result_json FROM access_idempotency WHERE key = ?",
        vec![composite_key.into()],
    )
}

/// The owner-authorised cutover flag. Present (any value) means the managed
/// grant store is authoritative and the legacy secret registry must not
/// authenticate ordinary credentials. Absent means pre-cutover: identities
/// absent from managed state may still authenticate through deployment
/// secrets. The flag is set only by the explicit one-time migration step,
/// never by ordinary grant operations.
pub fn access_cutover_flag() -> SqlStatement {
    SqlStatement::new(
        "SELECT value FROM schema_meta WHERE key = ?",
        vec![ACCESS_CUTOVER_KEY.into()],
    )
}

/// Everything one accepted access mutation needs, pre-resolved by the worker.
#[derive(Debug, Clone)]
pub struct AccessMutationInput {
    /// Idempotency composite key (principal|request_kind|caller key).
    pub receipt_key: String,
    /// Receipt kind labelling: "access_set" (grants/state) or
    /// "access_bind" (dedicated credential binding). Must match the kind
    /// embedded in `receipt_key`.
    pub request_kind: String,
    /// Envelope digest of the mutation arguments; replay detection.
    pub payload_hash: String,
    /// Unique for each execution attempt, including same-key contenders.
    pub cas_nonce: String,
    /// Canonical RFC3339 UTC timestamp.
    pub accepted_at: String,
    pub principal: String,
    /// CAS guard: applies only when the stored revision equals this.
    /// Fresh principals are created at revision 0.
    pub expected_revision: i64,
    /// Create the principal row when it does not exist yet (revision 0).
    pub create_principal: bool,
    /// None leaves state unchanged; Some("active"|"revoked") sets it.
    /// Regrant of a revoked principal is allowed via explicit
    /// state="active" (revoke removes access, not the identity).
    pub set_state: Option<String>,
    /// Full replacement grant set: (canonical scope JSON, can_read,
    /// can_write). Empty clears all grants.
    pub grants: Vec<(String, bool, bool)>,
    /// Credential digests to bind as active for this principal.
    pub bind_credentials: Vec<String>,
    /// Credential digests to revoke permanently (a revoked digest can
    /// never be reactivated; re-binding means a fresh token).
    pub revoke_credentials: Vec<String>,
    /// Replay result stored in the receipt; must never contain a raw token.
    pub result_json: String,
}

/// Build one atomic D1 batch. Each execution uses a fresh CAS nonce.
/// Dependent statements require the exact CAS and its receipt.
pub fn build_access_mutation_batch(
    input: &AccessMutationInput,
) -> Result<Vec<SqlStatement>, BatchRefusal> {
    if input.principal.trim().is_empty() {
        return Err(BatchRefusal::InvalidInput(
            "access mutation needs a principal".into(),
        ));
    }
    if input.expected_revision < 0 {
        return Err(BatchRefusal::InvalidInput(
            "expected revision must be >= 0".into(),
        ));
    }
    if let Some(state) = &input.set_state
        && state != "active"
        && state != "revoked"
    {
        return Err(BatchRefusal::InvalidInput(format!(
            "invalid access state: {state}"
        )));
    }
    for (scope_json, _, _) in &input.grants {
        if scope_json.trim().is_empty() {
            return Err(BatchRefusal::InvalidInput(
                "access grant needs a canonical scope JSON".into(),
            ));
        }
    }
    let post_revision = input.expected_revision.checked_add(1).ok_or_else(|| {
        BatchRefusal::InvalidInput("access revision exceeds the supported range".into())
    })?;
    let mut batch: Vec<SqlStatement> = Vec::new();
    if input.create_principal {
        if input.expected_revision != 0 || !input.revoke_credentials.is_empty() {
            return Err(BatchRefusal::InvalidInput(
                "new principals require revision zero and no credential revocation".into(),
            ));
        }
        batch.push(SqlStatement::new(
            "INSERT INTO access_principal (principal, workshop_steward, state, revision, updated_at) VALUES (?, 0, 'active', 0, ?)",
            vec![
                input.principal.clone().into(),
                input.accepted_at.clone().into(),
            ],
        ));
    }
    // CAS update: advances only when the stored revision still matches the
    // caller's expectation, and stamps this request's unique receipt id as
    // the nonce that authorises its follow-up statements. Grant-only
    // changes on a revoked principal are refused here; explicit
    // set_state="active" regrants (revoke removes access, not identity).
    let set_state_param = input.set_state.clone().unwrap_or_default();
    let mut cas_sql = String::from(
        "UPDATE access_principal SET state = COALESCE(NULLIF(?, ''), state), revision = revision + 1, updated_at = ?, cas_nonce = ? WHERE principal = ? AND revision = ? AND workshop_steward = 0 AND (state = 'active' OR ? = 'active')",
    );
    let mut cas_params = vec![
        set_state_param.clone().into(),
        input.accepted_at.clone().into(),
        input.cas_nonce.clone().into(),
        input.principal.clone().into(),
        SqlValue::Integer(input.expected_revision),
        set_state_param.into(),
    ];
    for digest in &input.revoke_credentials {
        cas_sql.push_str(
            " AND EXISTS (SELECT 1 FROM access_credential WHERE token_sha256 = ? AND principal = access_principal.principal AND state = 'active')",
        );
        cas_params.push(digest.clone().into());
    }
    batch.push(SqlStatement::new(cas_sql, cas_params));
    // Receipt guarded on the exact CAS above: revision AND nonce must both
    // match this request, so a missed CAS writes no receipt.
    batch.push(SqlStatement::new(
        "INSERT INTO access_idempotency (key, principal, request_kind, payload_hash, result_json, created_at) SELECT ?, ?, ?, ?, ?, ? WHERE (SELECT revision FROM access_principal WHERE principal = ?) = ? AND (SELECT cas_nonce FROM access_principal WHERE principal = ?) = ?",
        vec![
            input.receipt_key.clone().into(),
            input.principal.clone().into(),
            input.request_kind.clone().into(),
            input.payload_hash.clone().into(),
            input.result_json.clone().into(),
            input.accepted_at.clone().into(),
            input.principal.clone().into(),
            SqlValue::Integer(post_revision),
            input.principal.clone().into(),
            input.cas_nonce.clone().into(),
        ],
    ));
    let current_receipt = "EXISTS (SELECT 1 FROM access_principal WHERE principal = ? AND revision = ? AND cas_nonce = ?) AND EXISTS (SELECT 1 FROM access_idempotency WHERE key = ? AND request_kind = ? AND payload_hash = ? AND result_json = ?)";
    let guarded = |sql: &str, mut params: Vec<SqlValue>| {
        params.extend([
            input.principal.clone().into(),
            SqlValue::Integer(post_revision),
            input.cas_nonce.clone().into(),
            input.receipt_key.clone().into(),
            input.request_kind.clone().into(),
            input.payload_hash.clone().into(),
            input.result_json.clone().into(),
        ]);
        SqlStatement::new(format!("{sql} {current_receipt}"), params)
    };

    if input.request_kind != "access_bind" {
        batch.push(guarded(
            "DELETE FROM access_grant WHERE principal = ? AND",
            vec![input.principal.clone().into()],
        ));
        for (scope_json, can_read, can_write) in &input.grants {
            batch.push(guarded(
                "INSERT INTO access_grant (principal, scope_json, can_read, can_write) SELECT ?, ?, ?, ? WHERE",
                vec![
                    input.principal.clone().into(),
                    scope_json.clone().into(),
                    SqlValue::Integer(i64::from(*can_read)),
                    SqlValue::Integer(i64::from(*can_write)),
                ],
            ));
        }
    }
    for digest in &input.bind_credentials {
        batch.push(guarded(
            "INSERT INTO access_credential (token_sha256, principal, state, created_at) SELECT ?, ?, 'active', ? WHERE",
            vec![digest.clone().into(), input.principal.clone().into(), input.accepted_at.clone().into()],
        ));
    }
    for digest in &input.revoke_credentials {
        batch.push(guarded(
            "UPDATE access_credential SET state = 'revoked', revoked_at = ? WHERE token_sha256 = ? AND principal = ? AND state = 'active' AND",
            vec![input.accepted_at.clone().into(), digest.clone().into(), input.principal.clone().into()],
        ));
    }
    Ok(batch)
}
