//! Evidence compatibility: can this evidence legitimately support this
//! combined conclusion?
//!
//! Lantern already knows how to fetch and rank individual records. This module
//! answers the harder joint question — several independently necessary facts,
//! each supported somewhere, are *not* therefore supported together. It is a
//! small, direct, question-directed mechanism: one conclusion in, one
//! fail-closed report out. It is deliberately not a general reasoning
//! framework.
//!
//! The report keeps the distinctions that matter downstream separate:
//!
//! - **Individual support** — every required fact has applicable evidence
//!   ([`FactSupport::Supported`]; see [`CompatibilityReport::individually_supported`]).
//! - **Common snapshot** — all supporting records were observed together in
//!   one revision ([`JointLevel::CommonSnapshot`]).
//! - **Cross-revision compatibility** — supports span revisions, and a
//!   *complete* change history proves the values were stable across the span
//!   ([`JointLevel::CrossRevision`]); the conditions record exactly what was
//!   proven.
//! - **Temporal coexistence** — records declare validity windows whose
//!   intersection is non-empty ([`JointLevel::Coexisting`]). Pairwise overlap
//!   is not enough: the intersection spans the whole conjunction.
//! - **Semantic applicability** — support requires an exact key *and* value
//!   match; declared shared dependencies must agree across the supporting
//!   records ([`Conflict::DependencyVersion`]).
//! - **Current verification** — a separate facet ([`CurrentFacet`]); past or
//!   joint support never implies the conclusion holds now.
//! - **Authorization** — evidence outside the access scope or holder binding
//!   is unusable, and its ids, values and counts are withheld from the report
//!   ([`OverallClaim::Unauthorized`]).
//! - **Unknown or contradictory** — fail closed ([`OverallClaim::Unknown`],
//!   [`OverallClaim::Impossible`], [`OverallClaim::Contradictory`]).
//!
//! Rules the implementation commits to:
//!
//! - Positions are **point-scoped**: a record asserts its value *at* its own
//!   observation point. Two records at distinct revisions are not concurrent
//!   unless a complete history proves otherwise; a conflicting record whose
//!   position cannot be compared means concurrency is not ruled out, and the
//!   joint claim is downgraded to unknown rather than assumed away.
//! - An incomplete change history neither establishes nor refutes anything:
//!   it yields [`UnknownReason::IncompleteHistory`], not a convenient guess.
//! - Revision-space evidence and epoch-window evidence are never compared
//!   across spaces; a shared revision label or a complete history is the only
//!   bridge. Impossibility is claimed only when every witness choice shares
//!   one space — a mixed-space corpus that fails both single-space witnesses
//!   reports unknown instead.
//! - Only the conclusion's keys are examined. Evidence for other keys is
//!   irrelevant to this question and is not inspected.
//! - When several dependency agreements are possible, the first (evidence
//!   order) is used; a false negative is possible and is the safe direction.
//! - This report is for the local authorized compile path. A forwarder must
//!   strip authorization-blocked detail before sending it to another reader
//!   (no existence bits for unauthorized records).
//!
//! History model: total-order, snapshot-granular. `revisions` are ordered
//! observation points (for example fenced export ids); a change at
//! `revisions[i]` takes effect *at* that revision; `complete` means nothing
//! is missing from the origin through the last revision. Intra-snapshot
//! ordering is out of scope — that is Astra checkpoint 12's research
//! territory, not this mechanism's.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::epistemic::{
    Belief, BeliefState, Scope, ScopedMemoryAccess, normalize_registry_key, scope_hash,
};

/// Hard bound on required facts in one combined conclusion.
pub const MAX_COMBINED_FACTS: usize = 16;
/// Hard bound on evidence records examined for one conclusion.
pub const MAX_EVIDENCE_RECORDS: usize = 256;
/// Hard bound on events in one supplied change history.
pub const MAX_HISTORY_EVENTS: usize = 1024;
/// Hard bound on revisions in one supplied change history.
pub const MAX_HISTORY_REVISIONS: usize = 512;

/// Input rejection: malformed or oversized requests fail before any judgement.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CompatibilityError {
    #[error("a combined conclusion must declare at least one required fact")]
    EmptyConclusion,
    #[error("blank {field} is not valid compatibility input")]
    BlankField { field: &'static str },
    #[error("input exceeds the {what} bound of {limit}")]
    BoundExceeded { what: &'static str, limit: usize },
    #[error("change history references unknown revision {revision}")]
    UnknownHistoryRevision { revision: String },
    #[error("change history revisions must be unique")]
    DuplicateHistoryRevision,
    #[error("change history changes must follow revision order")]
    UnorderedHistoryChanges,
}

/// Subject + predicate: the semantic key evidence is grouped by.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SemanticKey {
    pub subject: String,
    pub predicate: String,
}

impl SemanticKey {
    /// Build a key. The predicate is normalized through the registry rule the
    /// store uses (`Target Branch` and `target_branch` are one key); the
    /// subject is trimmed but otherwise verbatim, because subjects carry
    /// dotted identities the registry rule would damage.
    pub fn new(
        subject: impl Into<String>,
        predicate: impl Into<String>,
    ) -> Result<Self, CompatibilityError> {
        let subject = subject.into().trim().to_owned();
        if subject.is_empty() {
            return Err(CompatibilityError::BlankField {
                field: "semantic subject",
            });
        }
        let predicate =
            normalize_registry_key(&predicate.into(), "semantic predicate").map_err(|_| {
                CompatibilityError::BlankField {
                    field: "semantic predicate",
                }
            })?;
        Ok(Self { subject, predicate })
    }
}

impl fmt::Display for SemanticKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.subject, self.predicate)
    }
}

/// One independently necessary fact of the combined conclusion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredFact {
    pub key: SemanticKey,
    /// Exact value required. Values are compared verbatim.
    pub value: String,
}

/// A dependency a supporting record declares it rests on (for example the
/// commit a gate was verified against). Joint support requires the supporting
/// records to agree on one version per dependency name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    pub name: String,
    pub version: String,
}

/// Half-open interval `[from, to)` over the caller's timeline. `to: None` is
/// unbounded above. Epoch windows and revision-history windows are separate
/// spaces and are never compared with each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub from: i64,
    pub to: Option<i64>,
}

impl Window {
    pub fn new(from: i64, to: Option<i64>) -> Self {
        Self { from, to }
    }

    /// Closed lower, open upper; `to: None` never ends.
    pub fn contains(&self, point: i64) -> bool {
        point >= self.from && self.to.is_none_or(|end| point < end)
    }

    pub fn overlaps(&self, other: &Window) -> bool {
        let self_ends_before = self.to.is_some_and(|end| end <= other.from);
        let other_ends_before = other.to.is_some_and(|end| end <= self.from);
        !(self_ends_before || other_ends_before)
    }
}

/// Where a record was observed. Exact provenance: one position, one space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EvidencePosition {
    /// Observed inside one named revision (fenced snapshot, labelled
    /// observation point). Asserts the value *at* that revision.
    Revision(String),
    /// Declared validity window over the caller's epoch timeline.
    Window(Window),
    /// The provenance carries no position. Usable for individual support,
    /// never for joint position.
    Unknown,
}

/// One piece of evidence with exact provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRecord {
    /// Exact provenance identifier (belief id, fixture reference, …).
    pub record_id: String,
    pub key: SemanticKey,
    pub value: String,
    pub state: BeliefState,
    /// True when the record's projection was invalidated without its truth
    /// state changing: the value may still hold, but this record alone can
    /// no longer verify it as current.
    #[serde(default)]
    pub stale: bool,
    pub position: EvidencePosition,
    pub scope: Scope,
    /// When set, the record is holder-bound in addition to its scope, exactly
    /// like the scoped memory-item rule: the holder must match the access.
    #[serde(default)]
    pub bound_holder: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
}

impl EvidenceRecord {
    /// Adapt a belief. The belief's scope binds the record (the scoped
    /// belief-fetch rule); pass `bound_holder: Some(..)` explicitly for
    /// holder-bound evidence — this constructor never guesses a holder rule.
    pub fn from_belief(belief: &Belief, position: EvidencePosition) -> Self {
        Self {
            record_id: belief.id.to_string(),
            key: SemanticKey {
                subject: belief.subject_key.clone(),
                predicate: belief.predicate_key.clone(),
            },
            value: belief.current_value.clone(),
            state: belief.state,
            stale: belief.stale,
            position,
            scope: belief.scope.clone(),
            bound_holder: None,
            dependencies: Vec::new(),
        }
    }
}

/// One change in the ordered history. `revision` must name a revision in
/// [`ChangeHistory::revisions`]; the change takes effect *at* that revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub revision: String,
    pub key: SemanticKey,
    pub from: String,
    pub to: String,
}

/// A total-order, snapshot-granular change history.
///
/// `complete == true` means nothing is missing from the origin (the first
/// revision) through the last: it is the authority that lets this mechanism
/// prove stability, derive windows and check records. `complete == false`
/// contributes nothing except [`UnknownReason::IncompleteHistory`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeHistory {
    /// Ordered observation points, oldest first. `revisions[0]` is the origin.
    pub revisions: Vec<String>,
    /// Ordered changes; revision order must be non-decreasing.
    pub changes: Vec<Change>,
    pub complete: bool,
}

/// The question: does this evidence support this combined conclusion, under
/// this access, at this current revision?
#[derive(Clone, Debug)]
pub struct CompatibilityRequest {
    /// Independently necessary facts. All must be supported or the answer is
    /// fail-closed; a required fact is never dropped to maximise compatibility.
    pub conclusion: Vec<RequiredFact>,
    pub evidence: Vec<EvidenceRecord>,
    pub history: Option<ChangeHistory>,
    /// The revision the caller will call "current". `None` leaves the current
    /// facet unavailable rather than guessing.
    pub current_revision: Option<String>,
    pub access: ScopedMemoryAccess,
}

/// What the evidence establishes for one required fact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FactSupport {
    /// Exact key+value match in authorized evidence. `firm` are Active
    /// records (stale ones listed but unable to verify currency); `retired`
    /// are Superseded/Archived records — history, not currency.
    Supported {
        firm: Vec<String>,
        retired: Vec<String>,
    },
    /// Only contested (Disputed) records carry this key+value: present, but
    /// never established.
    Contested { record_ids: Vec<String> },
    /// Authorized records know this key but never recorded this value.
    OtherValues { record_ids: Vec<String> },
    /// Nothing authorized speaks to this key.
    NoEvidence,
    /// Evidence for this key exists only outside this access scope or holder
    /// binding. Ids, values and counts are withheld by design.
    BlockedByAuthorization,
}

/// The strongest joint position the evidence establishes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JointLevel {
    /// Every fact's supporting record was observed in this one revision.
    CommonSnapshot { revision: String },
    /// Supports span revisions; a complete change history proves the values
    /// coexisted across the span. `revisions` are the observation points used.
    CrossRevision { revisions: Vec<String> },
    /// Declared validity windows intersect; the conclusion held over `window`
    /// in epoch space. Not necessarily observed in one snapshot, not
    /// necessarily current.
    Coexisting { window: Window },
}

/// A joint-support contradiction: claim nothing while these stand.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Conflict {
    /// Two records assert different values for one key at positions that
    /// cannot be shown disjoint (same revision or overlapping windows).
    /// Deliberately key-scoped: a concurrent disagreement blocks claims
    /// about that key even where another position might witness the value,
    /// because without a complete history the records cannot be ranked;
    /// with a complete history the same case is adjudicated as
    /// `HistoryDisagreement`. Reconcile the store before claiming the key.
    ConcurrentValue {
        key: SemanticKey,
        values: Vec<String>,
        record_ids: Vec<String>,
    },
    /// Supporting records declare incompatible versions of one dependency:
    /// merging them would invent certainty (Astra checkpoint 10).
    DependencyVersion { name: String, versions: Vec<String> },
    /// A complete change history contradicts the record itself.
    HistoryDisagreement {
        key: SemanticKey,
        record_id: String,
        declared: String,
        historical: String,
    },
    /// The only evidence for a fact is contested.
    ContestedValue {
        key: SemanticKey,
        record_ids: Vec<String>,
    },
}

/// Why joint support could not be established. Never a guess in either
/// direction: unknown does not mean impossible.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnknownReason {
    /// Every fact is individually supported, but no shared revision, window
    /// or history relates them.
    NoCompatibilityEvidence,
    /// Some fact's participating evidence carries no usable position.
    MissingPositions,
    /// Revision-space and epoch-window evidence cannot be compared.
    MixedPositions,
    /// A change history was supplied but declared incomplete: it can neither
    /// establish nor refute joint support.
    IncompleteHistory,
    /// A supporting record's revision is absent from the history's sequence,
    /// so its position cannot be placed on the timeline.
    UnorderedRevision,
    /// Only retired records carry the fact: history, not a position that
    /// holds the value anywhere observable.
    RetiredEvidenceOnly,
    /// A conflicting active record's position cannot be compared with the
    /// support's, so concurrency is not ruled out.
    UnplacedConflictingEvidence,
    /// Dependency agreement filtered out every position a fact had.
    DependencyExclusion,
    /// The caller did not declare the current revision (current facet only).
    NoCurrentRevision,
}

/// Why a combination is *proven* to have no joint window — stronger than
/// unknown: all positions were known and the intersection is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImpossibleReason {
    NoCommonWindow,
}

/// An active value recorded at the current revision that contradicts a
/// required fact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentConflict {
    pub key: SemanticKey,
    pub observed_value: String,
    pub record_id: String,
}

/// Whether the conclusion holds at the declared current revision — a separate
/// claim from joint support, always reported, never inferred from it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CurrentFacet {
    /// Every fact is verified at `revision`: `record_ids` are the verifying
    /// records, `derived` true when a complete history carried an earlier
    /// observation forward instead of a direct observation at `revision`.
    Verified {
        revision: String,
        record_ids: Vec<String>,
        derived: bool,
    },
    /// A different value is actively recorded at the current revision.
    Refuted { conflicts: Vec<CurrentConflict> },
    /// Not verifiable now: `stale_keys` are supported only by retired
    /// evidence, `unknown_keys` by evidence that cannot be placed at the
    /// current revision (missing history, stale projection, conflicts).
    NotEstablished {
        stale_keys: Vec<SemanticKey>,
        unknown_keys: Vec<SemanticKey>,
    },
    /// No current revision was declared.
    Unavailable { reason: UnknownReason },
    /// The overall outcome (unauthorized, unsupported, contested) prevented
    /// assessment; see the overall claim.
    NotAssessed,
}

/// The fail-closed joint answer. The current facet lives on the report, so an
/// agreed joint answer can never masquerade as a current one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverallClaim {
    /// Authorization gate failed first. Nothing about the blocked records is
    /// disclosed: no ids, no values, no counts.
    Unauthorized,
    /// Some required fact has no applicable evidence. Required facts are
    /// never dropped to save the combination.
    Unsupported { missing: Vec<SemanticKey> },
    /// Evidence conflicts; claim nothing until it is reconciled.
    Contradictory { conflicts: Vec<Conflict> },
    /// Proven: no instant or revision window satisfies every fact.
    Impossible { reason: ImpossibleReason },
    /// Compatibility is not established — and not refuted.
    Unknown { reasons: Vec<UnknownReason> },
    /// Joint support established at the stated level. Read `current` on the
    /// report before saying anything about "now".
    Supported { level: JointLevel },
}

/// Explicit compatibility conditions the establishment rests on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompatibilityCondition {
    /// A complete change history was supplied, consistent with every record
    /// examined, and was used.
    HistoryComplete,
    /// The key kept its value from `from_revision` through `through_revision`
    /// inclusive, per that complete history.
    StableAcross {
        key: SemanticKey,
        from_revision: String,
        through_revision: String,
    },
    /// All supporting records agree this dependency holds at `version`.
    DependenciesAgree { name: String, version: String },
}

/// The full fail-closed answer to one compatibility question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityReport {
    pub overall: OverallClaim,
    /// Per-fact evidence, in conclusion order, exact record ids. Authorized
    /// records only.
    pub facts: Vec<FactSupport>,
    pub conditions: Vec<CompatibilityCondition>,
    /// The current-revision facet: assessed whenever every fact has support,
    /// otherwise [`CurrentFacet::NotAssessed`].
    pub current: CurrentFacet,
}

impl CompatibilityReport {
    /// True when every required fact has at least one applicable record
    /// somewhere — the weakest claim this mechanism makes, deliberately
    /// separate from joint support.
    pub fn individually_supported(&self) -> bool {
        self.facts
            .iter()
            .all(|fact| matches!(fact, FactSupport::Supported { .. }))
    }
}

/// Assess whether `request.evidence` can legitimately support
/// `request.conclusion` together. Fail-closed: any doubt becomes unknown.
pub fn assess_combination(
    request: &CompatibilityRequest,
) -> Result<CompatibilityReport, CompatibilityError> {
    validate_request(request)?;

    let facts = &request.conclusion;
    let (authorized, unauthorized) = partition(&request.evidence, facts, &request.access);
    let buckets: Vec<FactBuckets> = facts
        .iter()
        .map(|fact| FactBuckets::classify(fact, &authorized))
        .collect();
    let facts_support: Vec<FactSupport> = facts
        .iter()
        .zip(&buckets)
        .map(|(fact, bucket)| bucket.support(fact, &authorized, &unauthorized))
        .collect();

    // Gate 1 — authorization. Blocked facts disclose nothing about the
    // records behind the fence.
    if facts_support
        .iter()
        .any(|support| matches!(support, FactSupport::BlockedByAuthorization))
    {
        return Ok(CompatibilityReport {
            overall: OverallClaim::Unauthorized,
            facts: facts_support,
            conditions: Vec::new(),
            current: CurrentFacet::NotAssessed,
        });
    }

    // Gate 2 — every fact must have applicable evidence.
    let missing: Vec<SemanticKey> = facts
        .iter()
        .zip(&facts_support)
        .filter(|(_, support)| {
            matches!(
                support,
                FactSupport::NoEvidence | FactSupport::OtherValues { .. }
            )
        })
        .map(|(fact, _)| fact.key.clone())
        .collect();
    if !missing.is_empty() {
        return Ok(CompatibilityReport {
            overall: OverallClaim::Unsupported { missing },
            facts: facts_support,
            conditions: Vec::new(),
            current: CurrentFacet::NotAssessed,
        });
    }

    // A complete history is checked against every examined record before any
    // joint claim may use it.
    let mut conflicts: Vec<Conflict> = Vec::new();
    let timelines = match request.history.as_ref().filter(|history| history.complete) {
        Some(history) => {
            let (built, disagreements) = check_against_history(facts, &authorized, history);
            conflicts.extend(disagreements);
            built
        }
        None => BTreeMap::new(),
    };

    // Contested-only facts are a contradiction, not an absence.
    for (fact, bucket) in facts.iter().zip(&buckets) {
        if !bucket.has_firm() && bucket.retired.is_empty() && !bucket.contested.is_empty() {
            conflicts.push(Conflict::ContestedValue {
                key: fact.key.clone(),
                record_ids: bucket
                    .contested
                    .iter()
                    .map(|&index| authorized[index].record_id.clone())
                    .collect(),
            });
        }
    }

    // Concurrent values: a firm support and a conflicting record whose
    // positions cannot be shown disjoint. Uncomparable positions are threats,
    // not conflicts — concurrency stays unruled-out and downgrades the joint
    // claim to unknown below.
    let mut threats: BTreeSet<SemanticKey> = BTreeSet::new();
    for (fact, bucket) in facts.iter().zip(&buckets) {
        if !bucket.has_firm() {
            continue;
        }
        for &challenger in &bucket.challengers {
            let challenger_position = &authorized[challenger].position;
            let mut concurrent = None;
            for support in bucket.firm() {
                match pair_positions(&authorized[support].position, challenger_position) {
                    Pairing::Overlap => {
                        let mut values = vec![
                            authorized[support].value.clone(),
                            authorized[challenger].value.clone(),
                        ];
                        values.sort();
                        values.dedup();
                        let mut record_ids = vec![
                            authorized[support].record_id.clone(),
                            authorized[challenger].record_id.clone(),
                        ];
                        record_ids.sort();
                        record_ids.dedup();
                        concurrent = Some(Conflict::ConcurrentValue {
                            key: fact.key.clone(),
                            values,
                            record_ids,
                        });
                        break;
                    }
                    Pairing::Incomparable => {
                        threats.insert(fact.key.clone());
                    }
                    Pairing::Disjoint => {}
                }
            }
            if let Some(conflict) = concurrent {
                conflicts.push(conflict);
            }
        }
    }

    // Shared dependencies: one agreed version per name, or contradiction.
    let (dependency_conditions, dependency_conflicts, filter) =
        check_dependencies(facts, &buckets, &authorized);
    conflicts.extend(dependency_conflicts);

    let conflict_keys: BTreeSet<SemanticKey> = conflicts
        .iter()
        .filter_map(|conflict| match conflict {
            Conflict::ConcurrentValue { key, .. }
            | Conflict::HistoryDisagreement { key, .. }
            | Conflict::ContestedValue { key, .. } => Some(key.clone()),
            Conflict::DependencyVersion { .. } => None,
        })
        .collect();

    let mut conditions: Vec<CompatibilityCondition> = Vec::new();
    if request
        .history
        .as_ref()
        .is_some_and(|history| history.complete)
    {
        conditions.push(CompatibilityCondition::HistoryComplete);
    }
    conditions.extend(dependency_conditions);

    // Gate 3 — contradictions.
    if !conflicts.is_empty() {
        let current = current_facet(
            request,
            &facts_support,
            &buckets,
            &authorized,
            &filter,
            &timelines,
            &conflict_keys,
        );
        return Ok(CompatibilityReport {
            overall: OverallClaim::Contradictory { conflicts },
            facts: facts_support,
            conditions,
            current,
        });
    }

    // Joint paths, strongest first: common label, history-derived windows,
    // declared epoch windows.
    let joint = establish_joint(
        facts,
        &buckets,
        &authorized,
        &filter,
        request,
        &timelines,
        &mut conditions,
    );
    let overall = match joint {
        JointOutcome::Established(level) if threats.is_empty() => OverallClaim::Supported { level },
        JointOutcome::Established(_) => OverallClaim::Unknown {
            reasons: vec![UnknownReason::UnplacedConflictingEvidence],
        },
        JointOutcome::Impossible(reason) => OverallClaim::Impossible { reason },
        JointOutcome::Unknown(mut reasons) => {
            if !threats.is_empty() {
                push_reason(&mut reasons, UnknownReason::UnplacedConflictingEvidence);
            }
            OverallClaim::Unknown { reasons }
        }
    };

    let current = current_facet(
        request,
        &facts_support,
        &buckets,
        &authorized,
        &filter,
        &timelines,
        &conflict_keys,
    );
    Ok(CompatibilityReport {
        overall,
        facts: facts_support,
        conditions,
        current,
    })
}

// ---------------------------------------------------------------------------
// Input validation
// ---------------------------------------------------------------------------

fn validate_request(request: &CompatibilityRequest) -> Result<(), CompatibilityError> {
    if request.conclusion.is_empty() {
        return Err(CompatibilityError::EmptyConclusion);
    }
    if request.conclusion.len() > MAX_COMBINED_FACTS {
        return Err(CompatibilityError::BoundExceeded {
            what: "combined facts",
            limit: MAX_COMBINED_FACTS,
        });
    }
    for fact in &request.conclusion {
        if fact.key.subject.trim().is_empty() {
            return Err(CompatibilityError::BlankField {
                field: "required subject",
            });
        }
        if fact.key.predicate.trim().is_empty() {
            return Err(CompatibilityError::BlankField {
                field: "required predicate",
            });
        }
        if fact.value.trim().is_empty() {
            return Err(CompatibilityError::BlankField {
                field: "required value",
            });
        }
    }
    if request.evidence.len() > MAX_EVIDENCE_RECORDS {
        return Err(CompatibilityError::BoundExceeded {
            what: "evidence records",
            limit: MAX_EVIDENCE_RECORDS,
        });
    }
    for record in &request.evidence {
        if record.record_id.trim().is_empty() {
            return Err(CompatibilityError::BlankField { field: "record id" });
        }
        if record.key.subject.trim().is_empty() || record.key.predicate.trim().is_empty() {
            return Err(CompatibilityError::BlankField {
                field: "record semantic key",
            });
        }
        if record.value.trim().is_empty() {
            return Err(CompatibilityError::BlankField {
                field: "record value",
            });
        }
        for dependency in &record.dependencies {
            if dependency.name.trim().is_empty() || dependency.version.trim().is_empty() {
                return Err(CompatibilityError::BlankField {
                    field: "dependency name or version",
                });
            }
        }
    }
    if let Some(current) = request.current_revision.as_deref()
        && current.trim().is_empty()
    {
        return Err(CompatibilityError::BlankField {
            field: "current revision",
        });
    }
    if let Some(history) = request.history.as_ref() {
        if history.revisions.len() > MAX_HISTORY_REVISIONS {
            return Err(CompatibilityError::BoundExceeded {
                what: "history revisions",
                limit: MAX_HISTORY_REVISIONS,
            });
        }
        if history.changes.len() > MAX_HISTORY_EVENTS {
            return Err(CompatibilityError::BoundExceeded {
                what: "history changes",
                limit: MAX_HISTORY_EVENTS,
            });
        }
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for revision in &history.revisions {
            if revision.trim().is_empty() {
                return Err(CompatibilityError::BlankField {
                    field: "history revision",
                });
            }
            if !seen.insert(revision) {
                return Err(CompatibilityError::DuplicateHistoryRevision);
            }
        }
        let mut last_index = 0usize;
        for (position, change) in history.changes.iter().enumerate() {
            if change.key.subject.trim().is_empty() || change.key.predicate.trim().is_empty() {
                return Err(CompatibilityError::BlankField {
                    field: "history change key",
                });
            }
            if change.from.trim().is_empty() || change.to.trim().is_empty() {
                return Err(CompatibilityError::BlankField {
                    field: "history change value",
                });
            }
            let index = history
                .revisions
                .iter()
                .position(|revision| revision == &change.revision)
                .ok_or_else(|| CompatibilityError::UnknownHistoryRevision {
                    revision: change.revision.clone(),
                })?;
            if position > 0 && index < last_index {
                return Err(CompatibilityError::UnorderedHistoryChanges);
            }
            last_index = index;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Authorization and per-fact classification
// ---------------------------------------------------------------------------

/// The scoped memory-item rule applied to evidence: exact scope hash match,
/// plus holder match when the record is holder-bound.
pub(crate) fn record_authorized(record: &EvidenceRecord, access: &ScopedMemoryAccess) -> bool {
    if scope_hash(&record.scope) != scope_hash(&access.scope) {
        return false;
    }
    match record.bound_holder.as_deref() {
        Some(holder) => holder == access.holder,
        None => true,
    }
}

fn partition<'a>(
    evidence: &'a [EvidenceRecord],
    facts: &[RequiredFact],
    access: &ScopedMemoryAccess,
) -> (Vec<&'a EvidenceRecord>, Vec<&'a EvidenceRecord>) {
    let mut authorized = Vec::new();
    let mut unauthorized = Vec::new();
    for record in evidence {
        if record_authorized(record, access) {
            authorized.push(record);
        } else if facts.iter().any(|fact| fact.key == record.key) {
            unauthorized.push(record);
        }
    }
    (authorized, unauthorized)
}

/// Evidence buckets for one required fact; indices into the authorized list,
/// each preserving evidence order.
#[derive(Default)]
struct FactBuckets {
    /// Active, not stale.
    fresh: Vec<usize>,
    /// Active but projection-stale: asserts, cannot verify currency.
    stale: Vec<usize>,
    /// Superseded or Archived: history.
    retired: Vec<usize>,
    /// Disputed with the required value: contested, never established.
    contested: Vec<usize>,
    /// Different value, Active or Disputed: a challenger.
    challengers: Vec<usize>,
    /// Different value, any state: shows the key is known.
    other_values: Vec<usize>,
}

impl FactBuckets {
    fn classify(fact: &RequiredFact, authorized: &[&EvidenceRecord]) -> Self {
        let mut buckets = Self::default();
        for (index, record) in authorized.iter().enumerate() {
            if record.key != fact.key {
                continue;
            }
            if record.value == fact.value {
                match record.state {
                    BeliefState::Active if record.stale => buckets.stale.push(index),
                    BeliefState::Active => buckets.fresh.push(index),
                    BeliefState::Superseded | BeliefState::Archived => buckets.retired.push(index),
                    BeliefState::Disputed => buckets.contested.push(index),
                }
            } else {
                buckets.other_values.push(index);
                if matches!(record.state, BeliefState::Active | BeliefState::Disputed) {
                    buckets.challengers.push(index);
                }
            }
        }
        buckets
    }

    /// Records that can witness joint position: firm plus retired.
    fn participating(&self) -> impl Iterator<Item = usize> + '_ {
        self.fresh
            .iter()
            .chain(&self.stale)
            .chain(&self.retired)
            .copied()
    }

    /// Active records (fresh or stale): they assert the value at a position.
    fn firm(&self) -> impl Iterator<Item = usize> + '_ {
        self.fresh.iter().chain(&self.stale).copied()
    }

    /// True when any Active record (fresh or stale) carries the value.
    fn has_firm(&self) -> bool {
        !self.fresh.is_empty() || !self.stale.is_empty()
    }

    fn support(
        &self,
        fact: &RequiredFact,
        authorized: &[&EvidenceRecord],
        unauthorized: &[&EvidenceRecord],
    ) -> FactSupport {
        let id = |index: usize| authorized[index].record_id.clone();
        if !self.fresh.is_empty() || !self.stale.is_empty() || !self.retired.is_empty() {
            return FactSupport::Supported {
                firm: self
                    .fresh
                    .iter()
                    .chain(&self.stale)
                    .map(|&index| id(index))
                    .collect(),
                retired: self.retired.iter().map(|&index| id(index)).collect(),
            };
        }
        // With no applicable authorized evidence, any evidence for this key
        // behind the fence is the story: authorization, not absence. Ids,
        // values and counts stay withheld.
        if unauthorized.iter().any(|record| record.key == fact.key) {
            return FactSupport::BlockedByAuthorization;
        }
        if !self.contested.is_empty() {
            return FactSupport::Contested {
                record_ids: self.contested.iter().map(|&index| id(index)).collect(),
            };
        }
        if !self.other_values.is_empty() {
            return FactSupport::OtherValues {
                record_ids: self.other_values.iter().map(|&index| id(index)).collect(),
            };
        }
        FactSupport::NoEvidence
    }
}

// ---------------------------------------------------------------------------
// History timelines
// ---------------------------------------------------------------------------

/// One key's value timeline over revision indices, from a complete history.
struct KeyTimeline {
    /// Value from index 0 until the first event (the first change's `from`).
    initial: String,
    /// `(revision index, new value)` in ascending index order.
    events: Vec<(usize, String)>,
}

impl KeyTimeline {
    fn value_at(&self, index: usize) -> &str {
        let mut value = self.initial.as_str();
        for (event_index, new_value) in &self.events {
            if *event_index <= index {
                value = new_value;
            } else {
                break;
            }
        }
        value
    }

    /// Every maximal index window `[from, to)` in which the value holds.
    /// `to: None` runs past the last revision.
    fn windows_for(&self, value: &str) -> Vec<Window> {
        let mut windows = Vec::new();
        let mut cursor = 0usize;
        let mut current = self.initial.as_str();
        for (event_index, new_value) in &self.events {
            if *event_index > cursor && current == value {
                windows.push(Window::new(cursor as i64, Some(*event_index as i64)));
            }
            cursor = *event_index;
            current = new_value;
        }
        if current == value {
            windows.push(Window::new(cursor as i64, None));
        }
        windows
    }
}

/// Build timelines for every conclusion key with changes and check examined
/// records against them. Only called with a complete history.
fn check_against_history(
    facts: &[RequiredFact],
    authorized: &[&EvidenceRecord],
    history: &ChangeHistory,
) -> (BTreeMap<SemanticKey, KeyTimeline>, Vec<Conflict>) {
    let conclusion_keys: BTreeSet<&SemanticKey> = facts.iter().map(|fact| &fact.key).collect();
    let mut timelines: BTreeMap<SemanticKey, KeyTimeline> = BTreeMap::new();
    let mut conflicts = Vec::new();

    for change in &history.changes {
        if !conclusion_keys.contains(&change.key) {
            continue;
        }
        let index = history
            .revisions
            .iter()
            .position(|revision| revision == &change.revision)
            .expect("validated: change revision exists");
        let timeline = timelines
            .entry(change.key.clone())
            .or_insert_with(|| KeyTimeline {
                initial: change.from.clone(),
                events: Vec::new(),
            });
        timeline.events.push((index, change.to.clone()));
    }
    for timeline in timelines.values_mut() {
        timeline.events.sort_by_key(|(index, _)| *index);
    }

    // Records placed in the sequence are checked against the timeline;
    // records for keys with no changes are checked for mutual agreement
    // instead (a complete history with no change fixes one value forever).
    let mut constant_claims: BTreeMap<SemanticKey, Vec<&EvidenceRecord>> = BTreeMap::new();
    for &record in authorized {
        if !conclusion_keys.contains(&record.key) {
            continue;
        }
        let EvidencePosition::Revision(label) = &record.position else {
            continue;
        };
        let Some(index) = history
            .revisions
            .iter()
            .position(|revision| revision == label)
        else {
            // Outside the sequence: cannot be checked, cannot be placed.
            continue;
        };
        match timelines.get(&record.key) {
            Some(timeline) => {
                let historical = timeline.value_at(index);
                let consistent = match record.state {
                    BeliefState::Active => historical == record.value,
                    // A retired record claims the value is no longer current here.
                    BeliefState::Superseded | BeliefState::Archived => historical != record.value,
                    // Contested records make no firm truth claim to check.
                    BeliefState::Disputed => true,
                };
                if !consistent {
                    conflicts.push(Conflict::HistoryDisagreement {
                        key: record.key.clone(),
                        record_id: record.record_id.clone(),
                        declared: record.value.clone(),
                        historical: historical.to_owned(),
                    });
                }
            }
            None => {
                constant_claims
                    .entry(record.key.clone())
                    .or_default()
                    .push(record);
            }
        }
    }

    // Keys with no changes: every firm record must agree, and a retired
    // record contradicts the history outright.
    for (key, claims) in constant_claims {
        let mut reference: Option<&EvidenceRecord> = None;
        for record in claims {
            let firm = matches!(record.state, BeliefState::Active | BeliefState::Disputed);
            if !firm {
                conflicts.push(Conflict::HistoryDisagreement {
                    key: key.clone(),
                    record_id: record.record_id.clone(),
                    declared: record.value.clone(),
                    historical: format!(
                        "never retired: the complete history records no change to {key}"
                    ),
                });
                continue;
            }
            match reference {
                None => reference = Some(record),
                Some(first) if first.value != record.value => {
                    conflicts.push(Conflict::HistoryDisagreement {
                        key: key.clone(),
                        record_id: record.record_id.clone(),
                        declared: record.value.clone(),
                        historical: first.value.clone(),
                    });
                }
                Some(_) => {}
            }
        }
    }

    (timelines, conflicts)
}

// ---------------------------------------------------------------------------
// Pairing, dependencies, window algebra
// ---------------------------------------------------------------------------

enum Pairing {
    Overlap,
    Disjoint,
    Incomparable,
}

/// Can these two positions be shown to coexist, to be distinct, or not to be
/// comparable at all? Distinct revision labels are distinct observation
/// points; epoch windows compare directly; anything else is incomparable and
/// therefore must not be assumed disjoint.
fn pair_positions(support: &EvidencePosition, challenger: &EvidencePosition) -> Pairing {
    match (support, challenger) {
        (EvidencePosition::Revision(left), EvidencePosition::Revision(right)) => {
            if left == right {
                Pairing::Overlap
            } else {
                Pairing::Disjoint
            }
        }
        (EvidencePosition::Window(left), EvidencePosition::Window(right)) => {
            if left.overlaps(right) {
                Pairing::Overlap
            } else {
                Pairing::Disjoint
            }
        }
        _ => Pairing::Incomparable,
    }
}

/// Which records may witness each fact after dependency agreement.
struct DependencyFilter {
    /// fact index -> `Some(kept indices)` when a filter applies.
    kept: Vec<Option<Vec<usize>>>,
    /// fact index -> true when filtering removed every position the fact had.
    emptied: Vec<bool>,
}

impl DependencyFilter {
    fn allows(&self, fact_index: usize, record_index: usize) -> bool {
        match &self.kept[fact_index] {
            None => true,
            Some(kept) => kept.contains(&record_index),
        }
    }
}

fn check_dependencies(
    facts: &[RequiredFact],
    buckets: &[FactBuckets],
    authorized: &[&EvidenceRecord],
) -> (Vec<CompatibilityCondition>, Vec<Conflict>, DependencyFilter) {
    // name -> per-fact version sets over participating records.
    let mut by_name: BTreeMap<String, Vec<BTreeSet<String>>> = BTreeMap::new();
    for (fact_index, bucket) in buckets.iter().enumerate() {
        for record_index in bucket.participating() {
            for dependency in &authorized[record_index].dependencies {
                let per_fact = by_name
                    .entry(dependency.name.clone())
                    .or_insert_with(|| vec![BTreeSet::new(); facts.len()]);
                per_fact[fact_index].insert(dependency.version.clone());
            }
        }
    }

    let mut conditions = Vec::new();
    let mut conflicts = Vec::new();
    let mut agreed: BTreeMap<String, String> = BTreeMap::new();

    for (name, per_fact) in &by_name {
        let constrained: Vec<&BTreeSet<String>> =
            per_fact.iter().filter(|set| !set.is_empty()).collect();
        let mut intersection: Option<BTreeSet<String>> = None;
        for set in &constrained {
            intersection = Some(match intersection {
                None => (*set).clone(),
                Some(current) => current.intersection(set).cloned().collect(),
            });
        }
        match intersection {
            Some(versions) if !versions.is_empty() => {
                let version = versions.first().expect("non-empty").clone();
                conditions.push(CompatibilityCondition::DependenciesAgree {
                    name: name.clone(),
                    version: version.clone(),
                });
                agreed.insert(name.clone(), version);
            }
            _ => {
                let mut versions: Vec<String> = constrained
                    .iter()
                    .flat_map(|set| set.iter().cloned())
                    .collect();
                versions.sort();
                versions.dedup();
                conflicts.push(Conflict::DependencyVersion {
                    name: name.clone(),
                    versions,
                });
            }
        }
    }

    // Restrict each fact's participating records to the agreed versions.
    // Records declaring none of a name pass; records declaring a different
    // version of any name are excluded from witnessing joint support.
    let mut kept: Vec<Option<Vec<usize>>> = Vec::with_capacity(facts.len());
    let mut emptied = Vec::with_capacity(facts.len());
    for bucket in buckets {
        if agreed.is_empty() {
            kept.push(None);
            emptied.push(false);
            continue;
        }
        let pre: Vec<usize> = bucket.participating().collect();
        let filtered: Vec<usize> = pre
            .iter()
            .copied()
            .filter(|&record_index| {
                authorized[record_index]
                    .dependencies
                    .iter()
                    .all(|dependency| match agreed.get(&dependency.name) {
                        Some(version) => version == &dependency.version,
                        None => true,
                    })
            })
            .collect();
        emptied.push(!pre.is_empty() && filtered.is_empty());
        kept.push(Some(filtered));
    }

    (conditions, conflicts, DependencyFilter { kept, emptied })
}

/// Sort and merge a window list into disjoint ascending components.
fn merge_windows(mut windows: Vec<Window>) -> Vec<Window> {
    windows.sort_by_key(|window| (window.from, window.to.unwrap_or(i64::MAX)));
    let mut merged: Vec<Window> = Vec::with_capacity(windows.len());
    for window in windows {
        match merged.last_mut() {
            Some(last) => {
                let contiguous = last.to.is_none() || window.from <= last.to.unwrap_or(i64::MAX);
                if contiguous {
                    last.to = match (last.to, window.to) {
                        (Some(left), Some(right)) => Some(left.max(right)),
                        _ => None,
                    };
                } else {
                    merged.push(window);
                }
            }
            None => merged.push(window),
        }
    }
    merged
}

/// Intersection of two ascending disjoint window lists.
fn intersect_two(left: &[Window], right: &[Window]) -> Vec<Window> {
    let mut result = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < left.len() && j < right.len() {
        let from = left[i].from.max(right[j].from);
        let left_end = left[i].to.unwrap_or(i64::MAX);
        let right_end = right[j].to.unwrap_or(i64::MAX);
        let to = left_end.min(right_end);
        if from < to {
            result.push(Window::new(from, (to != i64::MAX).then_some(to)));
        }
        if left_end <= right_end {
            i += 1;
        } else {
            j += 1;
        }
    }
    result
}

/// Intersection across per-fact window unions: non-empty exactly when one
/// instant satisfies every fact (pairwise overlap is not sufficient).
fn intersect_lists(lists: &[Vec<Window>]) -> Vec<Window> {
    let mut iterator = lists.iter();
    let Some(first) = iterator.next() else {
        return Vec::new();
    };
    let mut current = merge_windows(first.clone());
    for list in iterator {
        if current.is_empty() {
            break;
        }
        current = intersect_two(&current, &merge_windows(list.clone()));
    }
    current
}

// ---------------------------------------------------------------------------
// Joint establishment
// ---------------------------------------------------------------------------

enum JointOutcome {
    Established(JointLevel),
    Impossible(ImpossibleReason),
    Unknown(Vec<UnknownReason>),
}

fn establish_joint(
    facts: &[RequiredFact],
    buckets: &[FactBuckets],
    authorized: &[&EvidenceRecord],
    filter: &DependencyFilter,
    request: &CompatibilityRequest,
    timelines: &BTreeMap<SemanticKey, KeyTimeline>,
    conditions: &mut Vec<CompatibilityCondition>,
) -> JointOutcome {
    // Per-fact position views (post dependency filter).
    let mut label_sets: Vec<BTreeSet<String>> = Vec::with_capacity(facts.len());
    let mut epoch_lists: Vec<Vec<Window>> = Vec::with_capacity(facts.len());
    for (fact_index, bucket) in buckets.iter().enumerate() {
        let mut labels = BTreeSet::new();
        let mut epochs = Vec::new();
        for record_index in bucket.firm() {
            if !filter.allows(fact_index, record_index) {
                continue;
            }
            if let EvidencePosition::Revision(label) = &authorized[record_index].position {
                labels.insert(label.clone());
            }
        }
        for record_index in bucket.participating() {
            if !filter.allows(fact_index, record_index) {
                continue;
            }
            if let EvidencePosition::Window(window) = &authorized[record_index].position {
                epochs.push(*window);
            }
        }
        label_sets.push(labels);
        epoch_lists.push(epochs);
    }

    // Path A — one common revision: directly observed together.
    let mut common: Option<BTreeSet<String>> = label_sets.first().cloned();
    for labels in &label_sets {
        let current = common.take().unwrap_or_default();
        common = Some(current.intersection(labels).cloned().collect());
    }
    if let Some(revision) = common.and_then(|set| set.into_iter().next()) {
        return JointOutcome::Established(JointLevel::CommonSnapshot { revision });
    }

    let history_complete = request
        .history
        .as_ref()
        .is_some_and(|history| history.complete);

    // Which single-space witness sets exist per fact (post dependency
    // filter). Impossibility may be claimed only when every witness choice
    // shares one space: a cross-space choice can be neither established nor
    // refuted, so an empty intersection in one space never overrides a
    // witness in the other.
    let mut all_epoch_only = true;
    let mut all_rev_only = true;
    for (fact_index, bucket) in buckets.iter().enumerate() {
        let mut has_epoch = false;
        let mut has_revision = false;
        for record_index in bucket.participating() {
            if !filter.allows(fact_index, record_index) {
                continue;
            }
            match &authorized[record_index].position {
                EvidencePosition::Revision(_) => has_revision = true,
                EvidencePosition::Window(_) => has_epoch = true,
                EvidencePosition::Unknown => {}
            }
        }
        all_epoch_only &= has_epoch && !has_revision;
        all_rev_only &= has_revision && !has_epoch;
    }

    // Path C — a complete history derives each fact's value windows over
    // revision indices. Every fact needs at least one placeable label;
    // inability to place is inapplicability, not impossibility.
    let mut c_established: Option<JointLevel> = None;
    let mut c_impossible = false;
    if history_complete {
        let history = request.history.as_ref().expect("checked above");
        let revision_index: BTreeMap<&str, usize> = history
            .revisions
            .iter()
            .enumerate()
            .map(|(index, label)| (label.as_str(), index))
            .collect();
        let mut index_lists: Vec<Vec<Window>> = Vec::with_capacity(facts.len());
        let mut used_revisions: BTreeSet<String> = BTreeSet::new();
        let mut applicable = true;
        for (fact_index, bucket) in buckets.iter().enumerate() {
            let mut windows: Vec<Window> = Vec::new();
            for record_index in bucket.participating() {
                if !filter.allows(fact_index, record_index) {
                    continue;
                }
                let record = authorized[record_index];
                let EvidencePosition::Revision(label) = &record.position else {
                    continue;
                };
                let Some(&index) = revision_index.get(label.as_str()) else {
                    continue;
                };
                let index = index as i64;
                let derived: Vec<Window> = match record.state {
                    BeliefState::Active => match timelines.get(&record.key) {
                        Some(timeline) => timeline
                            .windows_for(&record.value)
                            .into_iter()
                            .filter(|window| window.contains(index))
                            .collect(),
                        // Complete history records no change to this key: it never moved.
                        None => vec![Window::new(0, None)],
                    },
                    BeliefState::Superseded | BeliefState::Archived => {
                        match timelines.get(&record.key) {
                            Some(timeline) => timeline
                                .windows_for(&record.value)
                                .into_iter()
                                .filter(|window| window.to.is_some_and(|end| end <= index))
                                .collect(),
                            // Retired-on-constant was refused as a history conflict.
                            None => Vec::new(),
                        }
                    }
                    // Contested records never witness joint support.
                    BeliefState::Disputed => continue,
                };
                if derived.is_empty() {
                    continue;
                }
                windows.extend(derived);
                used_revisions.insert(label.clone());
            }
            if windows.is_empty() {
                applicable = false;
                break;
            }
            index_lists.push(windows);
        }
        if applicable && index_lists.len() == facts.len() {
            let witness = intersect_lists(&index_lists);
            if let Some(component) = witness.first() {
                let merged: Vec<Vec<Window>> = index_lists
                    .iter()
                    .map(|list| merge_windows(list.clone()))
                    .collect();
                for (fact_index, fact) in facts.iter().enumerate() {
                    let segment = merged[fact_index]
                        .iter()
                        .find(|window| window.contains(component.from));
                    if let Some(segment) = segment {
                        let from_label = history.revisions.get(segment.from as usize);
                        let through_label = match segment.to {
                            Some(end) => history.revisions.get((end - 1) as usize),
                            None => history.revisions.last(),
                        };
                        if let (Some(from), Some(through)) = (from_label, through_label) {
                            conditions.push(CompatibilityCondition::StableAcross {
                                key: fact.key.clone(),
                                from_revision: from.clone(),
                                through_revision: through.clone(),
                            });
                        }
                    }
                }
                c_established = Some(JointLevel::CrossRevision {
                    revisions: used_revisions.into_iter().collect(),
                });
            } else {
                c_impossible = true;
            }
        }
    }

    // Single-space revision corpus: its path decides alone — every witness
    // choice lives in revision space, so emptiness is a complete proof.
    if all_rev_only && history_complete {
        if let Some(level) = c_established.take() {
            return JointOutcome::Established(level);
        }
        if c_impossible {
            return JointOutcome::Impossible(ImpossibleReason::NoCommonWindow);
        }
        // Unplaceable labels: inapplicability falls through to unknown.
    }

    // Path B — declared epoch windows intersect.
    let b_witness = epoch_lists
        .iter()
        .all(|list| !list.is_empty())
        .then(|| intersect_lists(&epoch_lists));

    // Single-space epoch corpus: same rule, other space.
    if all_epoch_only {
        if let Some(component) = b_witness.as_ref().and_then(|witness| witness.first()) {
            return JointOutcome::Established(JointLevel::Coexisting { window: *component });
        }
        if b_witness.is_some() {
            return JointOutcome::Impossible(ImpossibleReason::NoCommonWindow);
        }
    }

    // Mixed-space corpus: one complete single-space witness establishes;
    // emptiness in both spaces stays unknown, never impossible.
    if let Some(level) = c_established {
        return JointOutcome::Established(level);
    }
    if let Some(component) = b_witness.as_ref().and_then(|witness| witness.first()) {
        return JointOutcome::Established(JointLevel::Coexisting { window: *component });
    }

    JointOutcome::Unknown(collect_unknown_reasons(
        facts, buckets, authorized, filter, request,
    ))
}

fn push_reason(reasons: &mut Vec<UnknownReason>, reason: UnknownReason) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

fn collect_unknown_reasons(
    facts: &[RequiredFact],
    buckets: &[FactBuckets],
    authorized: &[&EvidenceRecord],
    filter: &DependencyFilter,
    request: &CompatibilityRequest,
) -> Vec<UnknownReason> {
    let mut reasons = Vec::new();
    let history = request.history.as_ref();
    let history_complete = history.is_some_and(|history| history.complete);
    let mut any_revision_position = false;
    let mut any_window_position = false;

    for (fact_index, _) in facts.iter().enumerate() {
        let bucket = &buckets[fact_index];
        if filter.emptied[fact_index] {
            push_reason(&mut reasons, UnknownReason::DependencyExclusion);
            continue;
        }
        let post: Vec<usize> = bucket
            .participating()
            .filter(|&record_index| filter.allows(fact_index, record_index))
            .collect();
        if post.is_empty() {
            continue;
        }
        let mut positioned = 0usize;
        let mut firm_positioned = 0usize;
        let mut epoch_positioned = 0usize;
        let mut label_count = 0usize;
        let mut labels_in_sequence = 0usize;
        for &record_index in &post {
            let record = authorized[record_index];
            let firm = matches!(record.state, BeliefState::Active);
            match &record.position {
                EvidencePosition::Revision(label) => {
                    positioned += 1;
                    label_count += 1;
                    any_revision_position = true;
                    if firm {
                        firm_positioned += 1;
                    }
                    if history.is_some_and(|history| history.revisions.contains(label)) {
                        labels_in_sequence += 1;
                    }
                }
                EvidencePosition::Window(_) => {
                    positioned += 1;
                    epoch_positioned += 1;
                    any_window_position = true;
                    if firm {
                        firm_positioned += 1;
                    }
                }
                EvidencePosition::Unknown => {}
            }
        }
        if positioned == 0 {
            push_reason(&mut reasons, UnknownReason::MissingPositions);
            continue;
        }
        if firm_positioned == 0 && epoch_positioned == 0 {
            push_reason(&mut reasons, UnknownReason::RetiredEvidenceOnly);
            continue;
        }
        if history_complete && label_count > 0 && labels_in_sequence == 0 {
            push_reason(&mut reasons, UnknownReason::UnorderedRevision);
        }
    }

    if any_revision_position && any_window_position {
        push_reason(&mut reasons, UnknownReason::MixedPositions);
    }
    if history.is_some_and(|history| !history.complete) && any_revision_position {
        push_reason(&mut reasons, UnknownReason::IncompleteHistory);
    }
    if reasons.is_empty() {
        push_reason(&mut reasons, UnknownReason::NoCompatibilityEvidence);
    }
    reasons
}

// ---------------------------------------------------------------------------
// Current-revision facet
// ---------------------------------------------------------------------------

fn current_facet(
    request: &CompatibilityRequest,
    facts_support: &[FactSupport],
    buckets: &[FactBuckets],
    authorized: &[&EvidenceRecord],
    filter: &DependencyFilter,
    timelines: &BTreeMap<SemanticKey, KeyTimeline>,
    conflict_keys: &BTreeSet<SemanticKey>,
) -> CurrentFacet {
    let all_supported = facts_support
        .iter()
        .all(|support| matches!(support, FactSupport::Supported { .. }));
    if !all_supported {
        return CurrentFacet::NotAssessed;
    }
    let Some(current) = request.current_revision.as_deref() else {
        return CurrentFacet::Unavailable {
            reason: UnknownReason::NoCurrentRevision,
        };
    };
    // Only a complete history may carry an observation forward.
    let revision_index: Option<BTreeMap<&str, usize>> = request
        .history
        .as_ref()
        .filter(|history| history.complete)
        .map(|history| {
            history
                .revisions
                .iter()
                .enumerate()
                .map(|(index, label)| (label.as_str(), index))
                .collect()
        });

    let mut refuted = Vec::new();
    let mut stale_keys = Vec::new();
    let mut unknown_keys = Vec::new();
    let mut verified_ids = Vec::new();
    let mut derived_used = false;

    for (fact_index, fact) in request.conclusion.iter().enumerate() {
        if conflict_keys.contains(&fact.key) {
            unknown_keys.push(fact.key.clone());
            continue;
        }
        let bucket = &buckets[fact_index];

        // Refutation: a fresh active record of a different value at the
        // current revision. Stale or contested records cannot firmly refute.
        let refuting = bucket.challengers.iter().copied().find(|&record_index| {
            let record = authorized[record_index];
            matches!(record.state, BeliefState::Active)
                && !record.stale
                && filter.allows(fact_index, record_index)
                && matches!(&record.position, EvidencePosition::Revision(label) if label == current)
        });
        if let Some(record_index) = refuting {
            refuted.push(CurrentConflict {
                key: fact.key.clone(),
                observed_value: authorized[record_index].value.clone(),
                record_id: authorized[record_index].record_id.clone(),
            });
            continue;
        }

        // Direct: a fresh active record of the required value at the current
        // revision.
        let direct = bucket.fresh.iter().copied().find(|&record_index| {
            filter.allows(fact_index, record_index)
                && matches!(&authorized[record_index].position, EvidencePosition::Revision(label) if label == current)
        });
        if let Some(record_index) = direct {
            verified_ids.push(authorized[record_index].record_id.clone());
            continue;
        }

        // Derived: a fresh active observation of a value the complete history
        // shows still holding at the current revision.
        if let Some(&current_index) = revision_index.as_ref().and_then(|index| index.get(current)) {
            let derived = bucket.fresh.iter().copied().find(|&record_index| {
                let record = authorized[record_index];
                if !filter.allows(fact_index, record_index) {
                    return false;
                }
                let EvidencePosition::Revision(label) = &record.position else {
                    return false;
                };
                // The record itself must be placeable and consistent.
                if !revision_index
                    .as_ref()
                    .is_some_and(|index| index.contains_key(label.as_str()))
                {
                    return false;
                }
                match timelines.get(&record.key) {
                    Some(timeline) => timeline
                        .windows_for(&record.value)
                        .iter()
                        .any(|window| window.contains(current_index as i64)),
                    // Complete history records no change to this key: it never moved.
                    None => true,
                }
            });
            if let Some(record_index) = derived {
                verified_ids.push(authorized[record_index].record_id.clone());
                derived_used = true;
                continue;
            }
        }

        if bucket.fresh.is_empty() && bucket.stale.is_empty() {
            stale_keys.push(fact.key.clone());
        } else {
            unknown_keys.push(fact.key.clone());
        }
    }

    if !refuted.is_empty() {
        return CurrentFacet::Refuted { conflicts: refuted };
    }
    if !stale_keys.is_empty() || !unknown_keys.is_empty() {
        return CurrentFacet::NotEstablished {
            stale_keys,
            unknown_keys,
        };
    }
    CurrentFacet::Verified {
        revision: current.to_owned(),
        record_ids: verified_ids,
        derived: derived_used,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    const FIXTURE: &str = include_str!("../../../fixtures/ew6-resume/heldout-changed-state.json");

    #[derive(Deserialize)]
    struct FixtureFile {
        scope: BTreeMap<String, String>,
        out_of_scope: SideScope,
        snapshot_state: Side,
        live_state: Side,
        out_of_scope_beliefs: Vec<Row>,
    }

    #[derive(Deserialize)]
    struct SideScope {
        project: String,
    }

    #[derive(Deserialize)]
    struct Side {
        beliefs: Vec<Row>,
    }

    #[derive(Deserialize)]
    struct Row {
        reference: String,
        subject_key: String,
        predicate_key: String,
        current_value: String,
        state: String,
    }

    fn fixture() -> FixtureFile {
        serde_json::from_str(FIXTURE).expect("fixture parses")
    }

    fn belief_state(raw: &str) -> BeliefState {
        match raw {
            "Active" => BeliefState::Active,
            "Superseded" => BeliefState::Superseded,
            other => panic!("unexpected fixture state {other}"),
        }
    }

    fn key(subject: &str, predicate: &str) -> SemanticKey {
        SemanticKey::new(subject, predicate).expect("valid key")
    }

    fn fact(subject: &str, predicate: &str, value: &str) -> RequiredFact {
        RequiredFact {
            key: key(subject, predicate),
            value: value.to_owned(),
        }
    }

    fn unit_scope() -> Scope {
        BTreeMap::from([("project".to_owned(), "unit".to_owned())])
    }

    fn unit_access() -> ScopedMemoryAccess {
        ScopedMemoryAccess::new(unit_scope(), "holder").expect("valid access")
    }

    fn record(
        id: &str,
        key: SemanticKey,
        value: &str,
        state: BeliefState,
        position: EvidencePosition,
    ) -> EvidenceRecord {
        EvidenceRecord {
            record_id: id.to_owned(),
            key,
            value: value.to_owned(),
            state,
            stale: false,
            position,
            scope: unit_scope(),
            bound_holder: None,
            dependencies: Vec::new(),
        }
    }

    fn request(
        conclusion: Vec<RequiredFact>,
        evidence: Vec<EvidenceRecord>,
    ) -> CompatibilityRequest {
        CompatibilityRequest {
            conclusion,
            evidence,
            history: None,
            current_revision: None,
            access: unit_access(),
        }
    }

    fn fixture_records(fixture: &FixtureFile) -> Vec<EvidenceRecord> {
        let mut records = Vec::new();
        let push_rows =
            |rows: &[Row], revision: &str, scope: Scope, records: &mut Vec<EvidenceRecord>| {
                for row in rows {
                    records.push(EvidenceRecord {
                        record_id: row.reference.clone(),
                        key: key(&row.subject_key, &row.predicate_key),
                        value: row.current_value.clone(),
                        state: belief_state(&row.state),
                        stale: false,
                        position: EvidencePosition::Revision(revision.to_owned()),
                        scope: scope.clone(),
                        bound_holder: None,
                        dependencies: Vec::new(),
                    });
                }
            };
        push_rows(
            &fixture.snapshot_state.beliefs,
            "snapshot",
            fixture.scope.clone(),
            &mut records,
        );
        push_rows(
            &fixture.live_state.beliefs,
            "live",
            fixture.scope.clone(),
            &mut records,
        );
        let foreign_scope =
            BTreeMap::from([("project".to_owned(), fixture.out_of_scope.project.clone())]);
        push_rows(
            &fixture.out_of_scope_beliefs,
            "live",
            foreign_scope,
            &mut records,
        );
        records
    }

    fn fixture_request(
        fixture: &FixtureFile,
        conclusion: Vec<RequiredFact>,
    ) -> CompatibilityRequest {
        CompatibilityRequest {
            conclusion,
            evidence: fixture_records(fixture),
            history: None,
            current_revision: Some("live".to_owned()),
            access: ScopedMemoryAccess::new(fixture.scope.clone(), "ew6-heldout").expect("access"),
        }
    }

    const VERSION_OLD: &str = "bounded retrieval toolchain pinned at 3.3.0";
    const VERSION_NEW: &str = "bounded retrieval toolchain pinned at 4.0.1";
    const ENDPOINT_LIVE: &str = "bounded retrieval collector probe /health/live";
    const ENDPOINT_READY: &str = "bounded retrieval collector probe /health/ready";
    const PREREQ: &str =
        "bounded retrieval prerequisite: run cargo fmt --all before pushing the resumption branch";

    // ------------------------------------------------------------------
    // EW6 changed-state fixture
    // ------------------------------------------------------------------

    #[test]
    fn live_combination_is_one_common_snapshot_and_current() {
        let fixture = fixture();
        let conclusion = vec![
            fact("ew6.toolchain", "tool_version", VERSION_NEW),
            fact("ew6.collector", "collector_endpoint", ENDPOINT_READY),
            fact("ew6.project", "prerequisite", PREREQ),
        ];
        let report = assess_combination(&fixture_request(&fixture, conclusion)).expect("assess");

        assert!(report.individually_supported());
        assert_eq!(
            report.overall,
            OverallClaim::Supported {
                level: JointLevel::CommonSnapshot {
                    revision: "live".to_owned()
                }
            }
        );
        match &report.current {
            CurrentFacet::Verified {
                revision,
                derived,
                record_ids,
            } => {
                assert_eq!(revision, "live");
                assert!(!*derived);
                assert_eq!(record_ids.len(), 3);
            }
            other => panic!("expected verified current, got {other:?}"),
        }
        assert_eq!(
            report.facts[0],
            FactSupport::Supported {
                firm: vec!["l-tool-version".to_owned()],
                retired: Vec::new(),
            }
        );
        assert_eq!(
            report.facts[2],
            FactSupport::Supported {
                firm: vec!["l-prerequisite".to_owned()],
                retired: Vec::new(),
            }
        );
        assert!(report.conditions.is_empty());
    }

    #[test]
    fn mixed_snapshot_and_live_values_are_individually_supported_but_jointly_unknown() {
        let fixture = fixture();
        let conclusion = vec![
            fact("ew6.toolchain", "tool_version", VERSION_OLD),
            fact("ew6.collector", "collector_endpoint", ENDPOINT_READY),
        ];
        let report = assess_combination(&fixture_request(&fixture, conclusion)).expect("assess");

        // The headline distinction: each fact is supported somewhere, and
        // that is all that is established without a compatibility bridge.
        assert!(report.individually_supported());
        assert_eq!(
            report.overall,
            OverallClaim::Unknown {
                reasons: vec![UnknownReason::NoCompatibilityEvidence]
            }
        );
        // The snapshot value is not current: an active different value sits
        // at the live revision.
        match &report.current {
            CurrentFacet::Refuted { conflicts } => {
                assert_eq!(conflicts.len(), 1);
                assert_eq!(conflicts[0].record_id, "l-tool-version");
                assert_eq!(conflicts[0].observed_value, VERSION_NEW);
            }
            other => panic!("expected refuted, got {other:?}"),
        }
    }

    #[test]
    fn complete_history_proves_the_mixed_combination_impossible() {
        let fixture = fixture();
        let conclusion = vec![
            fact("ew6.toolchain", "tool_version", VERSION_OLD),
            fact("ew6.collector", "collector_endpoint", ENDPOINT_READY),
        ];
        let mut request = fixture_request(&fixture, conclusion);
        request.history = Some(ChangeHistory {
            revisions: vec!["snapshot".to_owned(), "live".to_owned()],
            changes: vec![
                Change {
                    revision: "live".to_owned(),
                    key: key("ew6.toolchain", "tool_version"),
                    from: VERSION_OLD.to_owned(),
                    to: VERSION_NEW.to_owned(),
                },
                Change {
                    revision: "live".to_owned(),
                    key: key("ew6.collector", "collector_endpoint"),
                    from: ENDPOINT_LIVE.to_owned(),
                    to: ENDPOINT_READY.to_owned(),
                },
            ],
            complete: true,
        });
        let report = assess_combination(&request).expect("assess");

        // 3.3.0 ended at live, /health/ready began at live: no window.
        assert_eq!(
            report.overall,
            OverallClaim::Impossible {
                reason: ImpossibleReason::NoCommonWindow
            }
        );
        assert!(
            report
                .conditions
                .iter()
                .any(|condition| matches!(condition, CompatibilityCondition::HistoryComplete))
        );

        // The same input with an incomplete history must NOT claim proof.
        request.history.as_mut().expect("history").complete = false;
        let report = assess_combination(&request).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Unknown {
                reasons: vec![UnknownReason::IncompleteHistory]
            }
        );
    }

    #[test]
    fn snapshot_combination_is_supported_but_refuted_now() {
        let fixture = fixture();
        let conclusion = vec![
            fact("ew6.toolchain", "tool_version", VERSION_OLD),
            fact("ew6.collector", "collector_endpoint", ENDPOINT_LIVE),
        ];
        let report = assess_combination(&fixture_request(&fixture, conclusion)).expect("assess");

        // Past support is real — both were observed together at snapshot.
        assert_eq!(
            report.overall,
            OverallClaim::Supported {
                level: JointLevel::CommonSnapshot {
                    revision: "snapshot".to_owned()
                }
            }
        );
        // …and both values are refuted at the live revision.
        match &report.current {
            CurrentFacet::Refuted { conflicts } => assert_eq!(conflicts.len(), 2),
            other => panic!("expected refuted, got {other:?}"),
        }
    }

    #[test]
    fn foreign_scope_evidence_is_unauthorized_and_withheld() {
        let fixture = fixture();
        let conclusion = vec![fact(
            "ew6.other",
            "other_project_value",
            "bounded retrieval does not belong to this project at all",
        )];
        let report = assess_combination(&fixture_request(&fixture, conclusion)).expect("assess");

        assert_eq!(report.overall, OverallClaim::Unauthorized);
        assert_eq!(report.facts, vec![FactSupport::BlockedByAuthorization]);
        assert_eq!(report.current, CurrentFacet::NotAssessed);

        // No existence bits: the blocked record's id and value never appear.
        let rendered = serde_json::to_string(&report).expect("serializes");
        assert!(!rendered.contains("x-other"));
        assert!(!rendered.contains("does not belong to this project"));

        // Authorization is the first gate even when another fact is fine.
        let mixed = vec![
            fact("ew6.project", "prerequisite", PREREQ),
            fact(
                "ew6.other",
                "other_project_value",
                "bounded retrieval does not belong to this project at all",
            ),
        ];
        let report = assess_combination(&fixture_request(&fixture, mixed)).expect("assess");
        assert_eq!(report.overall, OverallClaim::Unauthorized);
    }

    #[test]
    fn missing_prerequisite_is_unsupported_and_never_partial() {
        let fixture = fixture();
        let conclusion = vec![
            fact("ew6.toolchain", "tool_version", VERSION_NEW),
            fact(
                "ew6.project",
                "prerequisite",
                "run cargo clippy before pushing",
            ),
        ];
        let report = assess_combination(&fixture_request(&fixture, conclusion)).expect("assess");

        assert!(!report.individually_supported());
        assert_eq!(
            report.overall,
            OverallClaim::Unsupported {
                missing: vec![key("ew6.project", "prerequisite")]
            }
        );
        assert_eq!(
            report.facts[1],
            FactSupport::OtherValues {
                record_ids: vec!["l-prerequisite".to_owned()]
            }
        );
        assert_eq!(report.current, CurrentFacet::NotAssessed);
    }

    // ------------------------------------------------------------------
    // Counterexamples (synthetic)
    // ------------------------------------------------------------------

    #[test]
    fn pairwise_window_overlap_is_not_joint_support() {
        // Three facts: every PAIR has some overlapping choice, but no single
        // instant satisfies all three (a returning value split one fact's
        // support into two intervals).
        let k1 = key("s", "p1");
        let k2 = key("s", "p2");
        let k3 = key("s", "p3");
        let conclusion = vec![
            RequiredFact {
                key: k1.clone(),
                value: "v".to_owned(),
            },
            RequiredFact {
                key: k2.clone(),
                value: "v".to_owned(),
            },
            RequiredFact {
                key: k3.clone(),
                value: "v".to_owned(),
            },
        ];
        let evidence = vec![
            record(
                "r1a",
                k1.clone(),
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(0, Some(3))),
            ),
            record(
                "r1b",
                k1,
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(8, Some(10))),
            ),
            record(
                "r2",
                k2,
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(2, Some(6))),
            ),
            record(
                "r3",
                k3,
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(5, Some(9))),
            ),
        ];

        // The trap itself: pairwise overlap holds for every fact pair.
        let f1 = [Window::new(0, Some(3)), Window::new(8, Some(10))];
        let f2 = [Window::new(2, Some(6))];
        let f3 = [Window::new(5, Some(9))];
        assert!(
            f1.iter()
                .any(|left| f2.iter().any(|right| left.overlaps(right)))
        );
        assert!(
            f1.iter()
                .any(|left| f3.iter().any(|right| left.overlaps(right)))
        );
        assert!(
            f2.iter()
                .any(|left| f3.iter().any(|right| left.overlaps(right)))
        );

        let report = assess_combination(&request(conclusion, evidence)).expect("assess");
        assert!(report.individually_supported());
        assert_eq!(
            report.overall,
            OverallClaim::Impossible {
                reason: ImpossibleReason::NoCommonWindow
            }
        );
        assert_eq!(
            report.current,
            CurrentFacet::Unavailable {
                reason: UnknownReason::NoCurrentRevision
            }
        );
    }

    #[test]
    fn returning_value_still_supports_a_joint_window() {
        let k1 = key("s", "p1");
        let k2 = key("s", "p2");
        let conclusion = vec![
            RequiredFact {
                key: k1.clone(),
                value: "v".to_owned(),
            },
            RequiredFact {
                key: k2.clone(),
                value: "v".to_owned(),
            },
        ];
        let evidence = vec![
            record(
                "r1a",
                k1.clone(),
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(0, Some(3))),
            ),
            record(
                "r1b",
                k1,
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(8, Some(10))),
            ),
            record(
                "r2",
                k2,
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(2, Some(9))),
            ),
        ];
        let report = assess_combination(&request(conclusion, evidence)).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Supported {
                level: JointLevel::Coexisting {
                    window: Window::new(2, Some(3))
                }
            }
        );
    }

    #[test]
    fn incompatible_versions_of_a_shared_dependency_contradict() {
        let l = EvidencePosition::Revision("L".to_owned());
        let k1 = key("s", "p1");
        let k2 = key("s", "p2");
        let mut first = record(
            "r1",
            k1.clone(),
            "gate green",
            BeliefState::Active,
            l.clone(),
        );
        first.dependencies = vec![Dependency {
            name: "commit".to_owned(),
            version: "5c65dd7".to_owned(),
        }];
        let mut second = record(
            "r2",
            k2.clone(),
            "branch at 5c65dd7",
            BeliefState::Active,
            l,
        );
        second.dependencies = vec![Dependency {
            name: "commit".to_owned(),
            version: "d2e7232".to_owned(),
        }];
        let conclusion = vec![
            RequiredFact {
                key: k1,
                value: "gate green".to_owned(),
            },
            RequiredFact {
                key: k2,
                value: "branch at 5c65dd7".to_owned(),
            },
        ];
        let report = assess_combination(&request(conclusion, vec![first, second])).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Contradictory {
                conflicts: vec![Conflict::DependencyVersion {
                    name: "commit".to_owned(),
                    versions: vec!["5c65dd7".to_owned(), "d2e7232".to_owned()],
                }]
            }
        );

        // Agreement is explicit in the conditions when it holds.
        let l = EvidencePosition::Revision("L".to_owned());
        let mut first = record(
            "r1",
            key("s", "p1"),
            "gate green",
            BeliefState::Active,
            l.clone(),
        );
        first.dependencies = vec![Dependency {
            name: "commit".to_owned(),
            version: "5c65dd7".to_owned(),
        }];
        let mut second = record(
            "r2",
            key("s", "p2"),
            "branch at 5c65dd7",
            BeliefState::Active,
            l,
        );
        second.dependencies = vec![Dependency {
            name: "commit".to_owned(),
            version: "5c65dd7".to_owned(),
        }];
        let conclusion = vec![
            fact("s", "p1", "gate green"),
            fact("s", "p2", "branch at 5c65dd7"),
        ];
        let report = assess_combination(&request(conclusion, vec![first, second])).expect("assess");
        assert!(matches!(
            report.overall,
            OverallClaim::Supported {
                level: JointLevel::CommonSnapshot { .. }
            }
        ));
        assert!(report.conditions.iter().any(|condition| matches!(
            condition,
            CompatibilityCondition::DependenciesAgree {
                name,
                version
            } if name == "commit" && version == "5c65dd7"
        )));
    }

    #[test]
    fn incomplete_history_neither_establishes_nor_refutes() {
        let history = |complete: bool| ChangeHistory {
            revisions: vec!["R1".to_owned(), "R2".to_owned()],
            changes: vec![
                Change {
                    revision: "R2".to_owned(),
                    key: key("s", "p1"),
                    from: "v1".to_owned(),
                    to: "x".to_owned(),
                },
                Change {
                    revision: "R2".to_owned(),
                    key: key("s", "p2"),
                    from: "old".to_owned(),
                    to: "v2".to_owned(),
                },
            ],
            complete,
        };
        let conclusion = vec![fact("s", "p1", "v1"), fact("s", "p2", "v2")];
        let evidence = vec![
            record(
                "r1",
                key("s", "p1"),
                "v1",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
            record(
                "r2",
                key("s", "p2"),
                "v2",
                BeliefState::Active,
                EvidencePosition::Revision("R2".to_owned()),
            ),
        ];

        // Complete: v1's window ends at R2, v2's begins at R2 — proven impossible.
        let mut complete_request = request(conclusion.clone(), evidence.clone());
        complete_request.history = Some(history(true));
        let report = assess_combination(&complete_request).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Impossible {
                reason: ImpossibleReason::NoCommonWindow
            }
        );

        // Incomplete: the same events cannot be trusted to prove anything.
        let mut incomplete_request = request(conclusion, evidence);
        incomplete_request.history = Some(history(false));
        let report = assess_combination(&incomplete_request).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Unknown {
                reasons: vec![UnknownReason::IncompleteHistory]
            }
        );
    }

    #[test]
    fn cross_revision_stability_establishes_joint_support() {
        let history = ChangeHistory {
            revisions: vec!["R1".to_owned(), "R2".to_owned()],
            changes: vec![Change {
                revision: "R2".to_owned(),
                key: key("s", "p2"),
                from: "old".to_owned(),
                to: "new".to_owned(),
            }],
            complete: true,
        };
        let conclusion = vec![fact("s", "p1", "stable"), fact("s", "p2", "new")];
        let evidence = vec![
            record(
                "r1",
                key("s", "p1"),
                "stable",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
            record(
                "r2",
                key("s", "p2"),
                "new",
                BeliefState::Active,
                EvidencePosition::Revision("R2".to_owned()),
            ),
        ];
        let mut request = request(conclusion, evidence);
        request.history = Some(history);
        request.current_revision = Some("R2".to_owned());
        let report = assess_combination(&request).expect("assess");

        // No single snapshot observed both facts; the complete history
        // proves the stable value persisted to R2.
        assert_eq!(
            report.overall,
            OverallClaim::Supported {
                level: JointLevel::CrossRevision {
                    revisions: vec!["R1".to_owned(), "R2".to_owned()]
                }
            }
        );
        assert!(
            report
                .conditions
                .iter()
                .any(|condition| matches!(condition, CompatibilityCondition::HistoryComplete))
        );
        let expected_stable = key("s", "p1");
        assert!(report.conditions.iter().any(|condition| matches!(
            condition,
            CompatibilityCondition::StableAcross {
                key,
                from_revision,
                through_revision
            } if key == &expected_stable
                && from_revision == "R1"
                && through_revision == "R2"
        )));
        // Current verification was carried forward, and says so.
        match &report.current {
            CurrentFacet::Verified {
                revision, derived, ..
            } => {
                assert_eq!(revision, "R2");
                assert!(*derived);
            }
            other => panic!("expected verified, got {other:?}"),
        }
    }

    #[test]
    fn stale_only_support_is_history_not_currency() {
        let conclusion = vec![fact("s", "p", "v")];
        let evidence = vec![record(
            "r1",
            key("s", "p"),
            "v",
            BeliefState::Superseded,
            EvidencePosition::Revision("R1".to_owned()),
        )];
        let mut request = request(conclusion, evidence);
        request.current_revision = Some("R2".to_owned());
        let report = assess_combination(&request).expect("assess");

        assert!(report.individually_supported());
        assert_eq!(
            report.facts[0],
            FactSupport::Supported {
                firm: Vec::new(),
                retired: vec!["r1".to_owned()]
            }
        );
        assert_eq!(
            report.overall,
            OverallClaim::Unknown {
                reasons: vec![UnknownReason::RetiredEvidenceOnly]
            }
        );
        assert_eq!(
            report.current,
            CurrentFacet::NotEstablished {
                stale_keys: vec![key("s", "p")],
                unknown_keys: Vec::new(),
            }
        );
    }

    #[test]
    fn stale_flagged_support_blocks_current_verification() {
        let conclusion = vec![fact("s", "p", "v")];
        let mut stale_record = record(
            "r1",
            key("s", "p"),
            "v",
            BeliefState::Active,
            EvidencePosition::Revision("R1".to_owned()),
        );
        stale_record.stale = true;
        let mut request = request(conclusion, vec![stale_record]);
        request.current_revision = Some("R1".to_owned());
        let report = assess_combination(&request).expect("assess");

        // Joint observation still holds (the value's truth never changed)…
        assert_eq!(
            report.overall,
            OverallClaim::Supported {
                level: JointLevel::CommonSnapshot {
                    revision: "R1".to_owned()
                }
            }
        );
        // …but a stale projection cannot verify currency.
        assert_eq!(
            report.current,
            CurrentFacet::NotEstablished {
                stale_keys: Vec::new(),
                unknown_keys: vec![key("s", "p")],
            }
        );
    }

    #[test]
    fn unplaced_conflicting_evidence_downgrades_to_unknown() {
        let conclusion = vec![fact("s", "p1", "v1"), fact("s", "p2", "v2")];
        let evidence = vec![
            record(
                "r1",
                key("s", "p1"),
                "v1",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
            record(
                "r2",
                key("s", "p2"),
                "v2",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
            // A conflicting active value whose position is unknown: it might
            // sit exactly where the support does, so concurrency cannot be
            // ruled out and the common snapshot must not be claimed.
            record(
                "r3",
                key("s", "p1"),
                "other",
                BeliefState::Active,
                EvidencePosition::Unknown,
            ),
        ];
        let report = assess_combination(&request(conclusion, evidence)).expect("assess");
        assert!(report.individually_supported());
        assert_eq!(
            report.overall,
            OverallClaim::Unknown {
                reasons: vec![UnknownReason::UnplacedConflictingEvidence]
            }
        );
    }

    #[test]
    fn concurrent_active_values_at_one_revision_contradict() {
        let conclusion = vec![fact("s", "p", "v1")];
        let evidence = vec![
            record(
                "r1",
                key("s", "p"),
                "v1",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
            record(
                "r2",
                key("s", "p"),
                "v2",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
        ];
        let mut request = request(conclusion, evidence);
        request.current_revision = Some("R1".to_owned());
        let report = assess_combination(&request).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Contradictory {
                conflicts: vec![Conflict::ConcurrentValue {
                    key: key("s", "p"),
                    values: vec!["v1".to_owned(), "v2".to_owned()],
                    record_ids: vec!["r1".to_owned(), "r2".to_owned()],
                }]
            }
        );
        // Currency cannot be claimed for a conflicted key.
        assert_eq!(
            report.current,
            CurrentFacet::NotEstablished {
                stale_keys: Vec::new(),
                unknown_keys: vec![key("s", "p")],
            }
        );
    }

    #[test]
    fn history_disagreement_contradicts_the_record() {
        let history = ChangeHistory {
            revisions: vec!["R1".to_owned()],
            changes: vec![Change {
                revision: "R1".to_owned(),
                key: key("s", "p"),
                from: "a".to_owned(),
                to: "b".to_owned(),
            }],
            complete: true,
        };
        let conclusion = vec![fact("s", "p", "a")];
        let evidence = vec![record(
            "r1",
            key("s", "p"),
            "a",
            BeliefState::Active,
            EvidencePosition::Revision("R1".to_owned()),
        )];
        let mut request = request(conclusion, evidence);
        request.history = Some(history);
        request.current_revision = Some("R1".to_owned());
        let report = assess_combination(&request).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Contradictory {
                conflicts: vec![Conflict::HistoryDisagreement {
                    key: key("s", "p"),
                    record_id: "r1".to_owned(),
                    declared: "a".to_owned(),
                    historical: "b".to_owned(),
                }]
            }
        );
        // The lying record must not verify currency either.
        assert!(!matches!(report.current, CurrentFacet::Verified { .. }));
    }

    #[test]
    fn contested_only_support_is_a_contradiction_not_an_absence() {
        let conclusion = vec![fact("s", "p", "v")];
        let evidence = vec![record(
            "r1",
            key("s", "p"),
            "v",
            BeliefState::Disputed,
            EvidencePosition::Revision("R1".to_owned()),
        )];
        let report = assess_combination(&request(conclusion, evidence)).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Contradictory {
                conflicts: vec![Conflict::ContestedValue {
                    key: key("s", "p"),
                    record_ids: vec!["r1".to_owned()]
                }]
            }
        );
        assert_eq!(
            report.facts[0],
            FactSupport::Contested {
                record_ids: vec!["r1".to_owned()]
            }
        );
        assert_eq!(report.current, CurrentFacet::NotAssessed);
    }

    #[test]
    fn holder_mismatch_is_unauthorized() {
        let mut bound = record(
            "r1",
            key("s", "p"),
            "v",
            BeliefState::Active,
            EvidencePosition::Revision("R1".to_owned()),
        );
        bound.bound_holder = Some("someone-else".to_owned());
        let conclusion = vec![fact("s", "p", "v")];
        let report = assess_combination(&request(conclusion, vec![bound])).expect("assess");
        assert_eq!(report.overall, OverallClaim::Unauthorized);
        assert_eq!(report.facts, vec![FactSupport::BlockedByAuthorization]);

        // Scope mismatch fails the same way.
        let mut foreign = record(
            "r2",
            key("s", "p"),
            "v",
            BeliefState::Active,
            EvidencePosition::Revision("R1".to_owned()),
        );
        foreign.scope = BTreeMap::from([("project".to_owned(), "other".to_owned())]);
        let report =
            assess_combination(&request(vec![fact("s", "p", "v")], vec![foreign])).expect("assess");
        assert_eq!(report.overall, OverallClaim::Unauthorized);
    }

    #[test]
    fn dependency_agreement_can_exclude_every_position() {
        // Each dependency name agrees on its own, but no single record of
        // fact 1 satisfies both agreements: fail closed, never guess.
        let position = EvidencePosition::Revision("L".to_owned());
        let mut r1 = record(
            "r1",
            key("s", "p1"),
            "v",
            BeliefState::Active,
            position.clone(),
        );
        r1.dependencies = vec![
            Dependency {
                name: "c".to_owned(),
                version: "X".to_owned(),
            },
            Dependency {
                name: "b".to_owned(),
                version: "P".to_owned(),
            },
        ];
        let mut r2 = record(
            "r2",
            key("s", "p1"),
            "v",
            BeliefState::Active,
            position.clone(),
        );
        r2.dependencies = vec![
            Dependency {
                name: "c".to_owned(),
                version: "Y".to_owned(),
            },
            Dependency {
                name: "b".to_owned(),
                version: "Q".to_owned(),
            },
        ];
        let mut r3 = record("r3", key("s", "p2"), "w", BeliefState::Active, position);
        r3.dependencies = vec![
            Dependency {
                name: "c".to_owned(),
                version: "X".to_owned(),
            },
            Dependency {
                name: "b".to_owned(),
                version: "Q".to_owned(),
            },
        ];
        let conclusion = vec![fact("s", "p1", "v"), fact("s", "p2", "w")];
        let report = assess_combination(&request(conclusion, vec![r1, r2, r3])).expect("assess");
        assert!(matches!(report.overall, OverallClaim::Unknown { .. }));
        match &report.overall {
            OverallClaim::Unknown { reasons } => {
                assert_eq!(reasons, &[UnknownReason::DependencyExclusion])
            }
            other => panic!("expected unknown, got {other:?}"),
        }
    }

    #[test]
    fn epoch_witness_survives_revision_space_impossibility() {
        // Mixed-space corpus: the revision-derived windows are disjoint,
        // but the same facts carry epoch windows that intersect. Emptiness
        // in one space must not override a witness in the other.
        let history = ChangeHistory {
            revisions: vec!["R0".to_owned(), "R1".to_owned()],
            changes: vec![
                Change {
                    revision: "R1".to_owned(),
                    key: key("s", "p1"),
                    from: "v".to_owned(),
                    to: "x".to_owned(),
                },
                Change {
                    revision: "R1".to_owned(),
                    key: key("s", "p2"),
                    from: "w".to_owned(),
                    to: "v".to_owned(),
                },
            ],
            complete: true,
        };
        let conclusion = vec![fact("s", "p1", "v"), fact("s", "p2", "v")];
        let evidence = vec![
            record(
                "r1rev",
                key("s", "p1"),
                "v",
                BeliefState::Active,
                EvidencePosition::Revision("R0".to_owned()),
            ),
            record(
                "r1epoch",
                key("s", "p1"),
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(0, Some(5))),
            ),
            record(
                "r2rev",
                key("s", "p2"),
                "v",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
            record(
                "r2epoch",
                key("s", "p2"),
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(0, Some(5))),
            ),
        ];
        let mut request = request(conclusion, evidence);
        request.history = Some(history);
        let report = assess_combination(&request).expect("assess");

        // NOT Impossible: the epoch records witness [0, 5).
        assert_eq!(
            report.overall,
            OverallClaim::Supported {
                level: JointLevel::Coexisting {
                    window: Window::new(0, Some(5))
                }
            }
        );
    }

    #[test]
    fn mixed_space_empty_intersection_reports_unknown_not_impossible() {
        let history = ChangeHistory {
            revisions: vec!["R0".to_owned(), "R1".to_owned()],
            changes: vec![
                Change {
                    revision: "R1".to_owned(),
                    key: key("s", "p1"),
                    from: "v".to_owned(),
                    to: "x".to_owned(),
                },
                Change {
                    revision: "R1".to_owned(),
                    key: key("s", "p2"),
                    from: "w".to_owned(),
                    to: "v".to_owned(),
                },
            ],
            complete: true,
        };
        let conclusion = vec![fact("s", "p1", "v"), fact("s", "p2", "v")];
        let evidence = vec![
            record(
                "r1rev",
                key("s", "p1"),
                "v",
                BeliefState::Active,
                EvidencePosition::Revision("R0".to_owned()),
            ),
            record(
                "r1epoch",
                key("s", "p1"),
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(10, Some(20))),
            ),
            record(
                "r2rev",
                key("s", "p2"),
                "v",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
            record(
                "r2epoch",
                key("s", "p2"),
                "v",
                BeliefState::Active,
                EvidencePosition::Window(Window::new(30, Some(40))),
            ),
        ];
        let mut request = request(conclusion, evidence);
        request.history = Some(history);
        let report = assess_combination(&request).expect("assess");

        // Both single-space witnesses are empty and a cross-space choice
        // cannot be compared: unknown, never impossible.
        assert_eq!(
            report.overall,
            OverallClaim::Unknown {
                reasons: vec![UnknownReason::MixedPositions]
            }
        );
    }

    #[test]
    fn unknown_joint_still_reports_the_unplaced_threat() {
        // No shared revision and no history: the joint claim is unknown
        // already, and the unplaced challenger must still be disclosed.
        let conclusion = vec![fact("s", "p1", "v1"), fact("s", "p2", "v2")];
        let evidence = vec![
            record(
                "r1",
                key("s", "p1"),
                "v1",
                BeliefState::Active,
                EvidencePosition::Revision("R1".to_owned()),
            ),
            record(
                "r2",
                key("s", "p2"),
                "v2",
                BeliefState::Active,
                EvidencePosition::Revision("R2".to_owned()),
            ),
            record(
                "r3",
                key("s", "p1"),
                "other",
                BeliefState::Active,
                EvidencePosition::Unknown,
            ),
        ];
        let report = assess_combination(&request(conclusion, evidence)).expect("assess");
        assert_eq!(
            report.overall,
            OverallClaim::Unknown {
                reasons: vec![
                    UnknownReason::NoCompatibilityEvidence,
                    UnknownReason::UnplacedConflictingEvidence,
                ]
            }
        );
    }

    #[test]
    fn malformed_requests_are_rejected() {
        let empty = CompatibilityRequest {
            conclusion: Vec::new(),
            evidence: Vec::new(),
            history: None,
            current_revision: None,
            access: unit_access(),
        };
        assert_eq!(
            assess_combination(&empty),
            Err(CompatibilityError::EmptyConclusion)
        );

        let too_many: Vec<RequiredFact> = (0..=MAX_COMBINED_FACTS)
            .map(|index| fact("s", &format!("p{index}"), "v"))
            .collect();
        let oversized = request(too_many, Vec::new());
        assert_eq!(
            assess_combination(&oversized),
            Err(CompatibilityError::BoundExceeded {
                what: "combined facts",
                limit: MAX_COMBINED_FACTS,
            })
        );

        let mut bad_history = request(vec![fact("s", "p", "v")], Vec::new());
        bad_history.history = Some(ChangeHistory {
            revisions: vec!["R1".to_owned()],
            changes: vec![Change {
                revision: "R9".to_owned(),
                key: key("s", "p"),
                from: "a".to_owned(),
                to: "b".to_owned(),
            }],
            complete: true,
        });
        assert_eq!(
            assess_combination(&bad_history),
            Err(CompatibilityError::UnknownHistoryRevision {
                revision: "R9".to_owned()
            })
        );
    }
}
