-- Synthetic D1 export for LK-DEEPSEEK-003 mission 1.
-- Hand-written, no production data, no credentials. Mimics `wrangler d1 export`
-- shape: a pragma, a couple of DDL statements the reader must skip, then INSERTs.
-- Timestamps deliberately use SQLite's space-separated form to prove normalisation.
PRAGMA defer_foreign_keys=TRUE;
CREATE TABLE IF NOT EXISTS source (id TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT NOT NULL, content TEXT NOT NULL, fingerprint TEXT NOT NULL, created_at TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS source_created ON source (created_at);

INSERT INTO "source" ("id","kind","title","content","fingerprint","created_at") VALUES
 ('src_alpha','note','Alpha note','First synthetic source body.','fp-alpha-1','2026-12-10 09:00:00'),
 ('src_beta','note','Beta note','Second synthetic source body.','fp-beta-1','2026-12-10 09:05:00');

INSERT INTO "episode" ("id","project_id","title","source_id","start_byte","end_byte","created_at") VALUES
 ('epi_alpha_1','proj_lantern','Alpha line one','src_alpha',0,20,'2026-12-10 09:00:01'),
 ('epi_orphan_1',NULL,'Orphan episode','src_missing',0,10,'2026-12-10 09:06:00');

INSERT INTO "epistemic_claim" ("id","scope_hash","subject_key","predicate_key","predicate_candidate","predicate_status","value","polarity","speaker_actor_id","holder_actor_id","dedupe_key","episode_id","source_id","payload","known_at","created_at") VALUES
 ('claim_1','sh_alpha','unit-a','status','status','accepted','green','asserted','agent:tester','agent:tester','dedupe-claim-1','epi_alpha_1','src_alpha','{"subject":"unit-a","predicate":"status","value":"green","scope":{"workshop":"lantern"},"holder":{"agent":"tester"}}','2026-12-10 09:00:02','2026-12-10 09:00:02'),
 ('claim_2','sh_alpha','unit-b','status',NULL,'proposed','amber','asserted','agent:tester','agent:tester','dedupe-claim-2','epi_alpha_1','src_alpha','{"subject":"unit-b","predicate":"status","value":"amber","scope":{"workshop":"lantern"},"holder":{"agent":"tester"}}','2026-12-10 09:02:00','2026-12-10 09:02:00');

INSERT INTO "belief" ("id","scope_hash","scope","holder_key","subject_key","predicate_key","current_value","state","stale","stale_since","stale_reason","dependency_generation","updated_at","payload") VALUES
 ('belief_1','sh_alpha','{"workshop":"lantern"}','holder-a','unit-a','status','green','sound',0,NULL,NULL,1,'2026-12-10 09:00:03','{"subject":"unit-a","predicate":"status","value":"green","state":"sound","scope":{"workshop":"lantern"},"holder":{"agent":"tester"}}'),
 ('belief_2','sh_alpha','{"workshop":"lantern"}','holder-b','unit-b','status','amber','stale',1,'2026-12-10 09:07:00','source corrected',2,'2026-12-10 09:07:00','{"subject":"unit-b","predicate":"status","value":"amber","state":"stale","scope":{"workshop":"lantern"},"holder":{"agent":"tester"}}');

INSERT INTO "belief_revision" ("id","belief_id","from_updated_at","payload","created_at") VALUES
 ('brev_1','belief_1','2026-12-10 09:00:03','{"subject":"unit-a","predicate":"status","value":"green","state":"sound"}','2026-12-10 09:00:03'),
 ('brev_orphan','belief_missing','2026-12-10 09:00:03','{"subject":"unit-c","predicate":"status","value":"red","state":"sound"}','2026-12-10 09:01:00');

INSERT INTO "trace" ("id","payload","created_at") VALUES
 ('trace_1','{"step":"reconcile","outcome":"accepted"}','2026-12-10 09:00:04');

INSERT INTO "memory_item" ("id","scope_hash","content","kind","salience","archived","payload","created_at") VALUES
 ('mi_1','sh_alpha','Lesson: verify restore, not backup','lesson',0.7,0,'{"content":"Lesson: verify restore, not backup","kind":"lesson","scope":{"workshop":"lantern"}}','2026-12-10 09:03:00'),
 ('mi_2','sh_alpha','Rejected: second database','rejected_path',0.4,0,'{"content":"Rejected: second database","kind":"rejected_path","scope":{"workshop":"lantern"}}','2026-12-10 09:04:00');

INSERT INTO "correction_idempotency" ("key","principal","scope_hash","idempotency_key","payload_hash","result_json","created_at") VALUES
 ('matthew|sh_alpha|call-1','matthew','sh_alpha','call-1','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','{"accepted":true}','2026-12-10 09:08:00'),
 ('matthew|sh_alpha|call-2','matthew','sh_alpha','call-2','bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb','{"accepted":false}','2026-12-10 09:09:00');

INSERT INTO "remember_idempotency" ("key","principal","scope_hash","idempotency_key","payload_hash","result_json","created_at") VALUES
 ('matthew|sh_alpha|remember-1','matthew','sh_alpha','remember-1','cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc','{"accepted":true}','2026-12-10 09:10:00');

INSERT INTO "mutation_receipt" ("receipt_id","envelope_version","principal","scope_hash","payload_hash","staged","accepted_at") VALUES
 ('receipt_1','lantern-keeper-write-envelope-v1','matthew','sh_alpha','dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd',3,'2026-12-10 09:11:00');

INSERT INTO "access_principal" ("principal","workshop_steward","state","revision","updated_at","cas_nonce") VALUES
 ('matthew',1,'active',4,'2026-12-10 09:12:00','nonce-1');

INSERT INTO "access_credential" ("token_sha256","principal","state","created_at","revoked_at") VALUES
 ('eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee','matthew','active','2026-12-10 09:12:00',NULL);

INSERT INTO "access_grant" ("principal","scope_json","can_read","can_write") VALUES
 ('matthew','{"workshop":"lantern"}',1,1);

INSERT INTO "access_idempotency" ("key","principal","request_kind","payload_hash","result_json","created_at") VALUES
 ('matthew|grant|1','matthew','grant','ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff','{"ok":true}','2026-12-10 09:13:00');

INSERT INTO "source_alias" ("scope_hash","alias_norm","source_id","created_at") VALUES
 ('sh_alpha','alpha-note','src_alpha','2026-12-10 09:14:00');

INSERT INTO "schema_meta" ("key","value") VALUES
 ('schema_version','5');
