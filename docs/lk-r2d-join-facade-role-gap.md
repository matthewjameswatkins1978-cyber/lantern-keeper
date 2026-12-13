# LK-R2-D — the join facade cannot enforce its own contract yet

**Status:** decision needed before the facade slice is written. Nothing here is a defect in
shipped code; it is a gap between what draft.2 requires and what the native identity model can
express.

## What the contract requires

KNOCKKNOCK-001 draft.2 §3 defines authority by **role**:

| Role | Authority |
|---|---|
| Owner | designate/revoke steward, exceptional recovery, provider bootstrap |
| Steward | approve/invite ordinary identities, grant/change/revoke/recover within owner-authorised scopes |
| Ordinary agent | explicit project read/write only |
| Pre-authorised machine enroller | create NEW ordinary identities within fixed approved scopes; never modify existing identities or roles |
| Credential broker | bind credentials to an approved identity; no independent grant authority |

And §5 makes two operations role-gated rather than scope-gated: `lantern_access_bind_credential`
is a "dedicated, authenticated, **steward-only** credential binding surface", and the proposed
`join_decide` is a steward decision.

## What the native model can express

`lighting_core::identity::AccessPrincipal` is:

```rust
pub struct AccessPrincipal {
    pub id: PrincipalId,
    pub state: PrincipalState,   // active | suspended | revoked
    pub revision: u64,
    pub updated_at: DateTime<Utc>,
}
```

There is **no role**. `ScopeGrant` is `(scope, can_read, can_write)`. So the native lane can say
"this principal may read project lantern" and nothing about *what kind of principal it is*.

The hosted lane can: `crates/lighting-store-d1/migrations/0004_access_grants.sql` carries
`workshop_steward INTEGER NOT NULL DEFAULT 0`, and `lantern-mcp-core` refuses steward credentials
with flat permissions (`"workshop steward credentials use flat permissions only"`).

## Why this blocks the facade rather than merely annoying it

A facade that maps `join_decide` onto `access_set` has to answer "may this caller decide?". With
no role, the only available answers are:

1. **Scope-based:** anyone holding a write grant for the requested scope may decide. This is
   wrong in the way that matters: an ordinary agent with RW on `project:lantern` could then
   approve *another* agent's access to `project:lantern`. Self-service escalation by proxy.
2. **Credential-class-based:** reuse the hosted `workshop_steward` flag on the credential. It
   works, but it puts role authority in the credential rather than the principal, so rotating a
   steward's credential silently changes their role, and two credentials for one principal could
   disagree.
3. **Designated-scope convention:** a magic scope such as `{kind:"steward"}`. Cheapest, and the
   worst: authority becomes a string a caller might be granted by accident, and the spec
   explicitly forbids deriving role from caller-supplied identity.

## Recommendation

Add an explicit role to the principal, not to the credential and not to a scope:

```rust
pub enum PrincipalRole { Owner, Steward, Ordinary, Enroller, Broker }
```

consequences, stated honestly:

- **Schema:** native identity tables gain `role`; `NATIVE_SCHEMA_VERSION` advances, and the
  restore path refuses an older export by name rather than silently defaulting a role. Defaulting
  a missing role to `Ordinary` would be a quiet demotion; defaulting to `Steward` would be a
  privilege grant. Refusing is the only honest option, and it is the behaviour already
  established for schema drift.
- **Migration:** the converter must map hosted `workshop_steward` → `Steward` and everything else
  → `Ordinary`, and refuse a row it cannot classify rather than guessing.
- **Blast radius:** small in code, large in meaning — it is the first native statement of *who is
  allowed to administer*, and it should be made deliberately rather than as a side effect of
  building a facade.

## What I will not do

I will not build the facade with a scope-based steward check and label it "steward-only". That
would pass a route test and be wrong in production, which is exactly the defect class this round
has produced four times: a check that succeeds while proving nothing.

## Interim position

Domain and store slices are complete and independently verified (Ember's K pins at `be71a07`,
S1/S2 store probes, `knockknock_store` 10/10 at `e293a2de`). The join plane is **not** reachable
from any wire surface, and that is deliberate until the role question is answered: an unreachable
facade is a smaller problem than a reachable one with the wrong authority rule.
