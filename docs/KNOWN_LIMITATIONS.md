# Known Limitations (LK-HOME-001 Release Candidate)

## 1. Context rendering omits active beliefs with arbitrary `holder_key` values

- **Location:** `crates/lighting-service/src/epistemic_ops.rs` (lines 2555–2620)
- **Observed behaviour:** During context compilation, active beliefs whose `holder_key` is outside the four explicit partition filters (`"matthew"`, `"lucy"`, `"shared:*"`, and `"legacy:*"`) can be selected into `selected_beliefs` (and counted toward item/token budgets and provenance references), yet are omitted from the rendered text produced by `render_context(...)`.
- **Supported holder partitions in this release candidate:**
  - `matthew`
  - `lucy`
  - `shared:*`
  - `legacy:*`
- **Disposition:** Documented and isolated for LK-HOME-001. Do not claim arbitrary-holder context rendering is supported until a dedicated follow-up extends `render_context(...)` with an explicit partition or fallback section for additional holder keys.
