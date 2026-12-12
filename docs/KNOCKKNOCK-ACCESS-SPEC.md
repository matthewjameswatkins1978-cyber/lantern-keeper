# Project Knockknock
## Lantern Keeper access and pairing specification
**Contract:** KNOCKKNOCK-001 · **Version:** 1.0.0-draft.1 · **Date:** 2026-12-12  
**Owner:** Matthew · **Design/acceptance:** Lucy · **Status:** implementation contract, not deployed  
**Parent:** LK-HOME-001 (#56), LK connection contract (#55), release qualification (#45).

### 1. Definition of done
One agent, one stable identity; one approval, working access. A trusted agent knocks; Lucy sees verified identity and requested scope, says yes once; the agent connects and proves its access. Known agents' grants change without reconnecting. Matthew never copies passwords, keys, digests, URLs or configuration for routine onboarding. Genuine first host consent may be necessary; use supported consent, never bypass it. Local pre-authorised machines may enrol new ordinary agents automatically within their fixed authority. No new service or broad authentication redesign.

Knockknock is the LK implementation slice of **Latchkey / ACCESS-001**, not a competing identity system. Normative parent: [ACCESS-001 implementation at 90f33b0](https://github.com/matthewjameswatkins1978-cyber/secret-hatch/blob/90f33b0b89d7070745b46dee31ea99120ac4a88a/docs/ACCESS-001-IMPLEMENTATION.md). Reconcile differences explicitly.

### 2. Existing foundations (source checked)
Master 9ec43a07dcb1ed82e2a10d0c1a741360990d5259; fetch accepted integration base before coding.
- crates/lantern-mcp-core/src/lib.rs: Scope, AccessSetArgs, CredentialBindArgs, AccessGetArgs, AccessListArgs and managed authorization.
- apps/lighting-worker/src/lib.rs: managed digest lookup before legacy registries, current grants, access_set/bind handlers, CAS and idempotent receipts.
- crates/lantern-mcp-core/src/pairing.rs: earlier fenced secret registry transforms; migration aid, not future runtime authority.
- docs/mcp.md: native AuthorityGrant, hosted scope permissions and transport distinctions; reconcile older secret-registry documentation with current managed code.
- Secret Hatch is the local credential custodian. Hosted clients use their actual vault/OAuth mechanisms, not a Windows vault relay. Locate exact deployed hosted gateway source; historical gateway 82937b8 used a shared upstream credential, not proof of distinct Dot identity.
- Production ordinary memory tools are accessible; Lucy's actual conversational steward tool is not yet demonstrated here. Owner delegation in text is not provider authorization.

Use one LK-owned access domain with current managed storage and native SurrealDB adapter; reuse existing authorization, scope normalization, receipts and vaults. No duplicate ledger, universal gateway, new daemon or custom OAuth. Preserve public MCP contract and existing connections through database migration.

### 3. Identity and authority
| Role | Authority |
|---|---|
| Owner | designate/revoke steward, exceptional recovery, provider bootstrap |
| Lucy, authenticated steward | approve/invite ordinary trusted identities, grant/change/revoke/recover in owner-authorised scopes |
| Ordinary agent | explicit project read/write only |
| Pre-authorised machine enroller | create NEW ordinary identities within fixed approved scopes; never modify existing identities or roles |
| Credential broker | bind credentials to approved identity; no independent grant authority |

One-time supported owner bootstrap for steward, durable until explicit revocation. Server derives actor/role from authenticated transport; never from caller-supplied name or delegated_by. Known trusted workshop agents default RW within approved project scope, external access explicit. No self-elevation, steward creation, last-owner removal, or out-of-ceiling grant via ordinary tools. Consent ceiling intersects current grants.

Stable principal independent of model, thread, PID or display label. Verify issuer/subject, client/resource and principal mapping; a shared account is not distinct Dot identity. One active ordinary bearer binding per principal as target; preserve existing working exceptions until reconciled. Rotation is explicit; old compromised digest permanently retired. Grant does not expire arbitrarily; host session tokens may refresh automatically.

Native vault generates high-entropy bearer (>=32 random bytes), persists it before binding and computes SHA-256. Broker passes digest via trusted binding interface; raw bearer only in TLS Authorization to intended service, never model arguments, chat, Git, logs, receipts or memory. Hosted OAuth uses supported secure exchange/storage. No agent receives database credentials.

### 4. Pairing and state
1. Agent discovers configured service and negotiates protocol, authenticates through verified enrollment channel or existing OAuth. Reserve identity collision-safely. Unverified display name is never enough.
2. Agent/broker submits join request bound to verified subject, principal, requested exact grants and prepared credential reference. Lucy sees nonsecret identity, host, scope and request.
3. Lucy approves once, or denies/narrows. Invitation of already verified identity with exact grants counts as approval. Unknown identity must be verified first. Pre-authorised machine onboarding uses existing delegation.
4. Provider records approval and applies binding/grants. Reuse existing handlers; use transaction if available. If multiple operations, stage with zero effective grants and do not enable until matching credential is bound and approval still valid. Retry same intent safely. No arbitrary conversational digest binding.
5. Client independently authenticates, checks identity and performs synthetic permitted operation. Read: exact source retrieval. RW: write unique canary, repeat idempotency key, exact readback. Only then report CONNECTED. A grant receipt alone is not connection proof.
6. Later grants change under same identity and binding without pairing, deployment or manual token handling.

Join states: PENDING_IDENTITY, PENDING_APPROVAL, APPROVED_PENDING_BINDING, ACTIVE_UNVERIFIED, CONNECTED; terminal DENIED/CANCELLED/EXPIRED; RECOVERY_REQUIRED for lost/mismatched binding. Identity, credential, grants and join are separate state. CONNECTED is observed evidence, not perpetual presence. Pending join defaults to 15-minute expiry (configurable); durable grants do not expire. No continuous polling; explicit resume or bounded retry (max 5) and existing notifications where available; Switchboard delivery is optional, not an authorization dependency.

Minimal records (reuse existing equivalents): principal(id, label, verified issuer/subject, role, state, revision); grant(principal, canonical project scope, read/write); credential(binding id/digest or verified OAuth subject binding, principal, state); join(request id, verified subject, principal, requested grants, binding ref, state, expires_at, revision, approved_by/time); receipt(actor, kind, idempotency key, canonical intent hash, revision, result). Unique credential digest and verified subject/resource binding, exact project scope, role protection. Atomic state/revision/receipt; persist revocation tombstones.

### 5. Wire/tool contract
Retain existing LK wire shapes, not an invented parallel API. Existing:
- lantern_access_get {principal}; lantern_access_list {limit?} bounded authoritative readback.
- lantern_access_set {principal,state?,grants:[{scope:{"project":"lantern"},can_read:true,can_write:true}],revision,idempotency_key}. Revision 0 for new; state active/revoked; exact desired grants; no role mutation. Existing default missing grants is empty: facade MUST provide complete desired grants, preserve unrelated scopes on edits, reject duplicates/unknown scope. No silent widening.
- lantern_access_bind_credential {principal,bind_digests?,revoke_digests?,revision,idempotency_key}; read-only inspection variant inspect_digests. Dedicated authenticated broker/steward path, not model-visible secret handling. Validate response revision and exactly one inspection result per requested digest; missing result is UNKNOWN, not unbound. Use new revision after prior mutation.

Proposed thin join facade ONLY if no existing equivalent; map to current handlers:
- lantern_join_request {request_id,label,requested_grants} from verified enrollment channel. Binding data derived from trusted transport/broker, not arbitrary model text.
- lantern_join_list {limit?}; lantern_join_decide {request_id,decision:"approve"|"deny",grants?,expected_revision,idempotency_key}; lantern_join_status {request_id} requester/steward only. Invitation uses same flow initiated by steward.
- Resolve natural names uniquely; ambiguous names return candidates, no mutation. Ordinary change/revoke compiles to existing access_set plus real readback in one user-facing action. Removing grant is not credential retirement, and neither deletes memory. Regrant same valid binding unless explicitly retired.
- Doctor uses existing status, identity and scope checks; returns reachable, authenticated identity, effective grants, version, binding status, typed failure class and one next action.

Receipt: request_id, principal, actor (from auth), before/after grants, revision, outcome (APPLIED/UNCHANGED/PENDING/DENIED/CONFLICT/UNAVAILABLE), effective_verified, binding_status, next_action. No raw credential/digest in ordinary responses. Same actor/kind/key + same normalized intent replays original receipt; different intent conflict. Historical receipt not present truth: read current provider state. Stale CAS reread/reconcile, bounded retry. No success on transport/DB failure; no partial result called connected. Typed auth/permission/transport errors preserve existing provider contract; invalid auth HTTP 401, authenticated MCP operation failures typed. Unknown fields rejected in new facade.

### 6. Runtime and migration
Authenticate, resolve current binding/principal, deny revoked/inactive, check exact scope/op and consent ceiling, execute. Read authoritative current state, no stale auth cache, fail closed on unavailable DB. Revocation denies calls beginning after acknowledged commit; document in-flight behavior. Never revive retired digest or revoked principal via legacy registry.

Native SurrealDB migration must preserve IDs, effective grants, credential digests/bindings, role, revisions, receipts, revocation tombstones and existing owner recovery. Reuse converter and native adapter; compare all legacy/managed effective permissions, managed state wins, stop on unresolved mismatch. No raw secret export. Stable endpoint/resource and existing client refresh proof. Preserve isolated deployment proof credential. Rehearse synthetic first; final delta/write freeze, one active authority, cutover and tested rollback including post-cutover grant mutations. Never restore stale permission snapshot that resurrects revoked access. No routine direct DB edits or provider redeployment.

### 7. Small Plan B (recovery, not another architecture)
- Valid known binding: run doctor/readback and retry only transient errors. Do not rotate or reconnect blindly.
- Lost/compromised binding: verify identity using existing trusted channel; steward/owner approves recovery; vault generates replacement, same principal/grants, broker retires old digest and binds new. Compromise revokes first; prove fresh client and old denial. No duplicate identity, no resurrected digest.
- Steward interface unavailable: owner-controlled existing provider CLI/admin recovery using separate securely held narrow recovery credential; same access handler and ledger, auditable. If host requires consent, one supported consent. No SQL injection, shared master password or new always-running service.
- DB unavailable: fail closed. Restore verified backup or approved previous deployment only with reconciled latest grants/revocations; otherwise remain unavailable. No automatic fallback to stale D1 or secret registry. Demonstrate Plan B in isolated staging.

### 8. Incident register (Lantern Keeper project lantern, exact source reads 12 Dec)
| Historical observation and source ID | Regression required |
|---|---|
| Muse Cloudflare 1010 browser_signature_banned fixed by descriptive User-Agent (5da3a3d966101133946c8bdfbcf61b00). | Actual Linux/Python and installed clients; descriptive User-Agent, distinguish edge errors from auth; never rotate for 1010. |
| Whole Worker secret replacement needed unavailable complete manifest (bab506ea74e8b970fbd21a238d1a57ed). | Grant one agent without secret redeploy or changing second agent. |
| Flat permissions spanned every scope, attempted separate Muse writer (95c4c5725526dc01799e05a146dee498); later writer 401 not proof of missing permission (b29d7a84b55e42a6eabb09ff6a39b8a6). | Same stable identity/binding shared R and personal RW, no new bearer for grant change; distinguish 401/auth from scope denial; inspect exact endpoint, vault reference and serving version redacted before any rotation. |
| Original Muse write/readback not independently proven at later check (88afc3618d2cce74555d664e33d8135e). | Actual Muse own original client and authorized write/readback; no Lucy proxy accepted as Muse proof. |
| Fenced registry and Secret Hatch fixture not live enforcement (82f425ec3e990a708af213f23218426a). | Real provider commit/readback + independent allow/deny. |
| Adapter ignored revision and omitted digest rows; gateway shared upstream identity; old fallback still active at historical check (75a2303bcaec767507e238d15c89ce74). | Exact response completeness; distinct client identity verified end-to-end; tombstones never bypassed by fallback; inspect current deployment before asserting state. |
| Pi inherited wrong identity; native client identity fence accepted at source (87627b76f919285407bc5787b77685d2). | Two clean clients, wrong bearer fails before write; verify on startup, config change, resume; no global fallback token. |
| Bluetooth-easy and no user configuration (0ad591160176b0b6acf5e1822a7ac613; 62a7b01678abfecadea00f689c57b100). | Count actual operator steps: one Lucy approval, zero Matthew steps except genuinely required first consent. |
| Owner secret entry must allow visible review once (06e4209c9b6ee6ca914fc7d127503f81). | If unavoidable bootstrap, existing owner-only editable Secret Hatch dialog once, no silent trim, automatic resume; never chat. |

### 9. Implementation order
A: inventory exact accepted baseline and deployed gateway, existing binding/role and provider-specific host capabilities (metadata only). Reuse current Latchkey owners; no competing auth work. Map remaining gaps to handlers. B: smallest full synthetic join/read/write/revoke on current managed backend and real Lucy stewardship; no new host spend. C: native SurrealDB adapter parity and migration rehearsal with current grant/receipt invariants; reuse same conformance tests. D: actual hosted Lucy, one Pi, independent Muse or equivalent genuine external vault client, then Pip only if distinct supported host identity proven. Keep working clients intact. E: independent acceptance, migration/rollback rehearsal and cutover decision under #56/#45. No production deployment, live credential mutation or paid provisioning from this spec alone.

### 10. Acceptance matrix (required on final SHA)
K01 fresh verified agent asks, Lucy approves exactly once, real client connects RW; zero Matthew password/config steps.
K02 known agent R -> RW -> R -> no grants -> regrant under same valid binding; next-call allowed/denied proof; other scopes/agents unchanged.
K03 separate identities, wrong bearer, unverified name, unauthorized issuer/subject, wrong project, ordinary role escalation, owner/steward modification all denied without mutation.
K04 duplicate request, replay after lost response, conflicting intent, concurrent change/revoke, stale revision, interrupted approval/binding restart; no duplicate credential/principal or pre-approval effective access.
K05 lost credential and compromised credential Plan B; old permanently denied, same principal restored; owner recovery available if Lucy interface unavailable.
K06 DB outage, gateway refresh/consent, 1010 edge rejection, invalid bearer and permission denial diagnosed distinctly; no infinite retry/credential churn.
K07 native migration parity including revocations/receipts and rollback after post-cutover access changes; real client's existing connection and stable identity preserved.
K08 actual ChatGPT Lucy steward tools, ordinary client tool visibility and authorization, two distinct identities; independent Muse original vault/connection proof or explicit remaining blocker. Never pretend host metadata identifies a Dot.
K09 no credentials/digests in conversational output/logs; real provider enforcement, no fixture-only success. Measure actual action count and p50/p95 on 10 preview grant/revoke cycles; no new idle poll infrastructure.
K10 one-command isolated deployment, restore and doctor; exact SHA, test receipts, known limitations and minimal next action. All mandatory cases verified before release. Failures tied to incident IDs; no acceptance based on source tests alone.

Completion: one short implementation receipt with revision, evidence per K01–K10, actual supported host limitations, costs, Plan B drill, and remaining decisions. Lucy retains acceptance; Matthew retains owner authority and spend decision. No waking parked workers; start after current integration acceptance.
