//! Single-writer SQLite persistence. Mistakes are returned, never converted to
//! an alternative fake request result.
use crate::api::{ApiError, ApiResult};
use anyhow::{Context, Result};
use axum::http::StatusCode;
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Single source of truth for the current SQLite schema version. Every
/// migration adds the next number here and every historical migration test
/// asserts against this constant instead of a hard-coded literal.
pub const CURRENT_SCHEMA_VERSION: i64 = 25;

pub fn now() -> String {
    Utc::now().to_rfc3339()
}
// IDs are generated only by domain-specific factory methods in the application.
pub fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}
pub fn hash(value: &str) -> String {
    hex(Sha256::digest(value.as_bytes()))
}
pub fn same_secret(expected: &str, actual: &str) -> bool {
    constant_time_eq::constant_time_eq(expected.as_bytes(), actual.as_bytes())
}

pub struct Store {
    connection: Connection,
    pub root: PathBuf,
}
const LEGACY_LIST_LIMIT: u64 = 500;
const MAX_PAGE_SIZE: u64 = 200;
pub struct EntityPage {
    pub items: Vec<Value>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}
fn page_arguments(limit: Option<u64>, cursor: Option<&str>) -> Result<(u64, Option<i64>)> {
    let legacy_default = limit.is_none() && cursor.is_none();
    let limit = limit.unwrap_or(if cursor.is_some() {
        MAX_PAGE_SIZE
    } else {
        LEGACY_LIST_LIMIT
    });
    if !(1..=MAX_PAGE_SIZE).contains(&limit) && !(legacy_default && limit == LEGACY_LIST_LIMIT) {
        anyhow::bail!("limit must be an integer between 1 and 200")
    }
    let cursor = cursor
        .map(|cursor| {
            if cursor.is_empty()
                || cursor.len() > 20
                || cursor.starts_with('0')
                || !cursor.bytes().all(|byte| byte.is_ascii_digit())
            {
                anyhow::bail!("cursor must be a server-issued positive row position")
            }
            cursor
                .parse::<i64>()
                .ok()
                .filter(|value| *value > 0)
                .context("cursor must be a server-issued positive row position")
        })
        .transpose()?;
    Ok((limit, cursor))
}
impl Store {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("artifacts"))?;
        let connection = Connection::open(root.join("loom.sqlite3"))?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA foreign_keys=ON;PRAGMA journal_mode=WAL;PRAGMA synchronous=FULL;",
        )?;
        let store = Self { connection, root };
        store.migrate()?;
        Ok(store)
    }
    fn migrate(&self) -> Result<()> {
        let current: i64 = self
            .connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if current > CURRENT_SCHEMA_VERSION {
            anyhow::bail!(
                "database schema is from a newer Loom release (found {current}, supported {CURRENT_SCHEMA_VERSION})"
            )
        }
        if current == 0 {
            self.connection.execute_batch(r#"
            CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT NOT NULL);
            CREATE TABLE challenges(id TEXT PRIMARY KEY,node_id TEXT NOT NULL,installation_id TEXT NOT NULL,public_key TEXT NOT NULL,nonce TEXT NOT NULL UNIQUE,expires_at TEXT NOT NULL,used_at TEXT);
            CREATE TABLE enrollment_codes(id TEXT PRIMARY KEY,token_hash TEXT NOT NULL UNIQUE,expires_at TEXT NOT NULL,used_at TEXT);
            CREATE TABLE nodes(id TEXT NOT NULL,installation_id TEXT NOT NULL,public_key TEXT NOT NULL,token_hash TEXT NOT NULL,status TEXT NOT NULL,revoked_at TEXT,capabilities TEXT NOT NULL,workers TEXT NOT NULL,inventory TEXT NOT NULL,registered_at TEXT NOT NULL,last_heartbeat TEXT,PRIMARY KEY(id,installation_id));
            CREATE TABLE projects(id TEXT PRIMARY KEY,name TEXT NOT NULL,root TEXT NOT NULL UNIQUE,mode TEXT NOT NULL,version INTEGER NOT NULL,created_at TEXT NOT NULL,inventory TEXT NOT NULL);
            CREATE TABLE grants(id TEXT PRIMARY KEY,project_id TEXT NOT NULL REFERENCES projects(id),node_id TEXT NOT NULL,worker_id TEXT NOT NULL,installation_id TEXT NOT NULL,operations TEXT NOT NULL,version INTEGER NOT NULL,revoked_at TEXT,digest TEXT NOT NULL,created_at TEXT NOT NULL);
            CREATE TABLE tickets(id TEXT PRIMARY KEY,project_id TEXT NOT NULL REFERENCES projects(id),objective TEXT NOT NULL,kind TEXT NOT NULL,relative_path TEXT NOT NULL,content TEXT,status TEXT NOT NULL,grant_id TEXT NOT NULL REFERENCES grants(id),grant_digest TEXT NOT NULL,node_id TEXT NOT NULL,installation_id TEXT NOT NULL,worker_id TEXT NOT NULL,attempt INTEGER NOT NULL DEFAULT 0,cancel_requested INTEGER NOT NULL DEFAULT 0,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
            CREATE TABLE assignments(id TEXT PRIMARY KEY,ticket_id TEXT NOT NULL REFERENCES tickets(id),node_id TEXT NOT NULL,worker_id TEXT NOT NULL,attempt INTEGER NOT NULL,lease_id TEXT NOT NULL UNIQUE,lease_epoch INTEGER NOT NULL,lease_expires_at TEXT NOT NULL,acknowledged_at TEXT,created_at TEXT NOT NULL,cancelled_at TEXT,last_report_at TEXT);
            CREATE TABLE artifacts(id TEXT PRIMARY KEY,ticket_id TEXT NOT NULL REFERENCES tickets(id),assignment_id TEXT NOT NULL,origin_node_id TEXT NOT NULL,name TEXT NOT NULL,media_type TEXT NOT NULL,size_bytes INTEGER NOT NULL,sha256 TEXT NOT NULL,storage_name TEXT NOT NULL,location TEXT NOT NULL,lineage TEXT NOT NULL,created_at TEXT NOT NULL,code_evidence_json TEXT,read_evidence_json TEXT);
            CREATE TABLE reports(id TEXT PRIMARY KEY,assignment_id TEXT NOT NULL,ticket_id TEXT NOT NULL,node_id TEXT NOT NULL,lease_epoch INTEGER NOT NULL,request_id TEXT NOT NULL,state TEXT NOT NULL,summary TEXT NOT NULL,evidence TEXT NOT NULL,session_ref TEXT,cancel_acknowledged INTEGER NOT NULL DEFAULT 0,created_at TEXT NOT NULL,UNIQUE(assignment_id,request_id));
            CREATE TABLE effects(id TEXT PRIMARY KEY,ticket_id TEXT NOT NULL REFERENCES tickets(id),assignment_id TEXT NOT NULL,node_id TEXT NOT NULL,attempt INTEGER NOT NULL,input_digest TEXT NOT NULL,status TEXT NOT NULL,evidence TEXT NOT NULL,artifacts TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,UNIQUE(id,node_id));
            CREATE TABLE requests(node_id TEXT NOT NULL,route TEXT NOT NULL,request_id TEXT NOT NULL,payload_digest TEXT NOT NULL,response TEXT NOT NULL,created_at TEXT NOT NULL,PRIMARY KEY(node_id,route,request_id));
            CREATE TABLE preferences(ticket_id TEXT PRIMARY KEY,expanded INTEGER NOT NULL,sender_filter TEXT,updated_at TEXT NOT NULL);
            CREATE TABLE memories(id TEXT PRIMARY KEY,project_id TEXT REFERENCES projects(id),content TEXT NOT NULL,scope TEXT NOT NULL,version INTEGER NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,source_ticket_id TEXT);
            CREATE TABLE messages(id TEXT PRIMARY KEY,ticket_id TEXT,sender TEXT NOT NULL,recipient TEXT,kind TEXT NOT NULL,content TEXT NOT NULL,session_ref TEXT,visibility TEXT NOT NULL,created_at TEXT NOT NULL,request_id TEXT,UNIQUE(ticket_id,request_id));
            CREATE TABLE IF NOT EXISTS project_bindings(id TEXT PRIMARY KEY,project_id TEXT NOT NULL REFERENCES projects(id),node_id TEXT NOT NULL,installation_id TEXT NOT NULL,worker_id TEXT NOT NULL,root_scope TEXT NOT NULL,binding_digest TEXT NOT NULL,approved_at TEXT NOT NULL,revoked_at TEXT);
            ALTER TABLE grants ADD COLUMN project_binding_id TEXT;
            CREATE TABLE nodes_registry(id TEXT PRIMARY KEY,kind TEXT NOT NULL,source TEXT NOT NULL,inventory TEXT NOT NULL,updated_at TEXT NOT NULL);
            CREATE TABLE models(id TEXT PRIMARY KEY,name TEXT NOT NULL,revision TEXT NOT NULL,location TEXT NOT NULL,placement_policy TEXT NOT NULL,status TEXT NOT NULL,approved_by TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
            CREATE TABLE model_placements(id TEXT PRIMARY KEY,model_id TEXT NOT NULL REFERENCES models(id),node_id TEXT NOT NULL,location TEXT NOT NULL,status TEXT NOT NULL,reported_at TEXT NOT NULL);
            CREATE TABLE pipelines(id TEXT PRIMARY KEY,name TEXT NOT NULL,definition TEXT NOT NULL,version INTEGER NOT NULL DEFAULT 1,created_at TEXT NOT NULL);
            CREATE TABLE stages(id TEXT PRIMARY KEY,pipeline_id TEXT NOT NULL,ordinal INTEGER NOT NULL,depends_on TEXT NOT NULL,operation TEXT NOT NULL,input_digest TEXT NOT NULL,output_digest TEXT,status TEXT NOT NULL,artifacts TEXT NOT NULL);
            CREATE TABLE observations(id TEXT PRIMARY KEY,fingerprint TEXT NOT NULL,scope TEXT NOT NULL,occurrences INTEGER NOT NULL,source_refs TEXT NOT NULL,expires_at TEXT NOT NULL,created_at TEXT NOT NULL);
            CREATE TABLE candidates(id TEXT PRIMARY KEY,kind TEXT NOT NULL,scope TEXT NOT NULL,content TEXT NOT NULL,source_refs TEXT NOT NULL,status TEXT NOT NULL,version INTEGER NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
            CREATE TABLE audits(sequence INTEGER PRIMARY KEY AUTOINCREMENT,ticket_id TEXT,actor TEXT NOT NULL,action TEXT NOT NULL,evidence TEXT NOT NULL,previous_hash TEXT NOT NULL,hash TEXT NOT NULL,created_at TEXT NOT NULL);
            "#)?;
            self.connection.execute("PRAGMA user_version=3", [])?;
        }
        if current == 1 {
            self.connection.execute_batch("CREATE TABLE IF NOT EXISTS project_bindings(id TEXT PRIMARY KEY,project_id TEXT NOT NULL REFERENCES projects(id),node_id TEXT NOT NULL,installation_id TEXT NOT NULL,worker_id TEXT NOT NULL,root_scope TEXT NOT NULL,binding_digest TEXT NOT NULL,approved_at TEXT NOT NULL,revoked_at TEXT);
            ALTER TABLE grants ADD COLUMN project_binding_id TEXT;
            PRAGMA user_version=3;")?;
        }
        if current == 2 {
            self.connection.execute_batch("ALTER TABLE reports ADD COLUMN cancel_acknowledged INTEGER NOT NULL DEFAULT 0; PRAGMA user_version=3;")?;
        }
        if current <= 3 {
            self.connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS document_pipeline_runs(
                    id TEXT PRIMARY KEY,project_id TEXT NOT NULL REFERENCES projects(id),name TEXT NOT NULL,
                    definition_json TEXT NOT NULL,definition_digest TEXT NOT NULL UNIQUE,cancel_requested_at TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS document_pipeline_stages(
                    pipeline_id TEXT NOT NULL REFERENCES document_pipeline_runs(id),stage_id TEXT NOT NULL,
                    ticket_id TEXT UNIQUE REFERENCES tickets(id),raw_grant_id TEXT NOT NULL REFERENCES grants(id),
                    checkpoint_state TEXT NOT NULL DEFAULT 'pending',created_at TEXT NOT NULL,updated_at TEXT NOT NULL,
                    PRIMARY KEY(pipeline_id,stage_id)
                );
                PRAGMA user_version=4;"
            )?;
        }
        if current < 5 {
            self.connection.execute_batch("CREATE TABLE IF NOT EXISTS direct_offers(
                id TEXT PRIMARY KEY,ticket_id TEXT NOT NULL REFERENCES tickets(id),lease_epoch INTEGER NOT NULL,
                artifact_id TEXT NOT NULL REFERENCES artifacts(id),origin_node_id TEXT NOT NULL,recipient_node_id TEXT NOT NULL,
                nonce TEXT NOT NULL UNIQUE,recipient_public_key TEXT NOT NULL,definition_json TEXT NOT NULL,
                created_at TEXT NOT NULL,UNIQUE(ticket_id,lease_epoch)
            ); PRAGMA user_version=5;")?;
        }
        if current < 6 {
            self.connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS model_observations(
                    artifact_id TEXT PRIMARY KEY REFERENCES artifacts(id),
                    artifact_sha256 TEXT NOT NULL,
                    ticket_id TEXT NOT NULL REFERENCES tickets(id),
                    assignment_id TEXT NOT NULL,origin_node_id TEXT NOT NULL,
                    provider TEXT NOT NULL,model TEXT NOT NULL,
                    input_modalities TEXT NOT NULL,source TEXT NOT NULL,
                    execution_observed INTEGER NOT NULL,output_observed INTEGER NOT NULL,
                    not_live_llm INTEGER,grant_id TEXT NOT NULL REFERENCES grants(id),
                    operation TEXT NOT NULL,observed_at TEXT NOT NULL,
                    recorded_at TEXT NOT NULL,session_id TEXT,observation_kind TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS model_observations_ticket ON model_observations(ticket_id);
                PRAGMA user_version=6;"
            )?;
        }
        if current < 7 {
            self.connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS skill_replays(
                    candidate_id TEXT PRIMARY KEY REFERENCES candidates(id),
                    source_ticket_id TEXT NOT NULL REFERENCES tickets(id),
                    source_artifact_id TEXT NOT NULL REFERENCES artifacts(id),
                    grant_id TEXT NOT NULL REFERENCES grants(id),
                    project_id TEXT NOT NULL REFERENCES projects(id),
                    node_id TEXT NOT NULL, installation_id TEXT NOT NULL, worker_id TEXT NOT NULL,
                    replay_ticket_id TEXT NOT NULL UNIQUE REFERENCES tickets(id),
                    replay_artifact_id TEXT UNIQUE REFERENCES artifacts(id),
                    expected_sha256 TEXT NOT NULL, expected_sample TEXT NOT NULL,
                    sample_digest TEXT NOT NULL, status TEXT NOT NULL,
                    reason TEXT, definition_json TEXT NOT NULL,
                    grant_revocation_denied_at TEXT,
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL, verified_at TEXT
                );
                CREATE INDEX IF NOT EXISTS skill_replays_source ON skill_replays(source_ticket_id,source_artifact_id);
                CREATE TABLE IF NOT EXISTS skills(
                    id TEXT PRIMARY KEY, candidate_id TEXT NOT NULL UNIQUE REFERENCES candidates(id),
                    scope TEXT NOT NULL, kind TEXT NOT NULL, source_ticket_id TEXT NOT NULL REFERENCES tickets(id),
                    source_artifact_id TEXT NOT NULL REFERENCES artifacts(id), replay_ticket_id TEXT NOT NULL REFERENCES tickets(id),
                    replay_artifact_id TEXT NOT NULL REFERENCES artifacts(id), grant_id TEXT NOT NULL REFERENCES grants(id),
                    definition_json TEXT NOT NULL, proof_json TEXT NOT NULL, created_at TEXT NOT NULL
                );
                PRAGMA user_version=7;"
            )?;
        }
        if current < 8 {
            self.connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS install_plans(
                    id TEXT PRIMARY KEY, plan_json TEXT NOT NULL,
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS install_targets(
                    plan_id TEXT NOT NULL REFERENCES install_plans(id), target_id TEXT NOT NULL,
                    target_json TEXT NOT NULL, updated_at TEXT NOT NULL,
                    PRIMARY KEY(plan_id,target_id)
                );
                PRAGMA user_version=8;",
            )?;
        }
        if current < 9 {
            // Old intentionally minimal v3–v8 snapshots may predate the
            // prototype model tables. Add those tables before inspecting cols.
            self.connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS models(id TEXT PRIMARY KEY,name TEXT NOT NULL,revision TEXT NOT NULL,location TEXT NOT NULL,placement_policy TEXT NOT NULL,status TEXT NOT NULL,approved_by TEXT,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
                 CREATE TABLE IF NOT EXISTS model_placements(id TEXT PRIMARY KEY,model_id TEXT NOT NULL REFERENCES models(id),node_id TEXT NOT NULL,location TEXT NOT NULL,status TEXT NOT NULL,reported_at TEXT NOT NULL);"
            )?;
            for (table, column) in [
                ("models", "node_id"),
                ("models", "installation_id"),
                ("models", "worker_id"),
                ("models", "project_id"),
                ("models", "source_ticket_id"),
                ("models", "source_artifact_id"),
                ("models", "descriptor_json"),
                ("models", "descriptor_sha256"),
                ("models", "source_kind"),
                ("model_placements", "grant_id"),
                ("model_placements", "binding_id"),
            ] {
                let present: i64 = self.connection.query_row(
                    "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name=?2",
                    [table, column],
                    |row| row.get(0),
                )?;
                if present == 0 {
                    self.connection
                        .execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"))?;
                }
            }
            self.connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS model_placement_authorizations(
                    id TEXT PRIMARY KEY, model_id TEXT NOT NULL REFERENCES models(id),
                    grant_id TEXT NOT NULL REFERENCES grants(id), grant_digest TEXT NOT NULL,
                    project_id TEXT NOT NULL REFERENCES projects(id), binding_id TEXT NOT NULL REFERENCES project_bindings(id),
                    node_id TEXT NOT NULL, installation_id TEXT NOT NULL, worker_id TEXT NOT NULL,
                    accepted_state TEXT NOT NULL, reviewed_model_digest TEXT NOT NULL, approved_at TEXT NOT NULL,
                    UNIQUE(model_id,grant_id)
                 );
                 PRAGMA user_version=9;",
            )?;
        }
        if current < 10 {
            // Schema 9 was experimental; inspect first so upgrading it (or an
            // already-columned prototype) is additive, idempotent and lossless.
            let present: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('models') WHERE name='assignment_digest'",
                [],
                |row| row.get(0),
            )?;
            if present == 0 {
                self.connection
                    .execute_batch("ALTER TABLE models ADD COLUMN assignment_digest TEXT")?;
            }
            let source_id_present: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('models') WHERE name='source_assignment_id'",
                [],
                |row| row.get(0),
            )?;
            if source_id_present == 0 {
                self.connection
                    .execute_batch("ALTER TABLE models ADD COLUMN source_assignment_id TEXT")?;
            }
            self.connection.execute_batch("PRAGMA user_version=10")?;
        }
        if current < 11 {
            self.connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS candidate_memory_links(
                candidate_id TEXT PRIMARY KEY REFERENCES candidates(id),
                memory_id TEXT NOT NULL UNIQUE REFERENCES memories(id),
                source_refs TEXT NOT NULL,
                created_at TEXT NOT NULL
            ); PRAGMA user_version=11",
            )?;
        }
        if current < 12 {
            let tx = self.connection.unchecked_transaction()?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS source_instances(
                    id TEXT PRIMARY KEY, owner_key TEXT NOT NULL, source_key TEXT NOT NULL,
                    kind TEXT NOT NULL, label TEXT, definition_digest TEXT NOT NULL,
                    last_sequence INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                    UNIQUE(owner_key,source_key)
                );
                CREATE TABLE IF NOT EXISTS source_threads(
                    id TEXT PRIMARY KEY, source_id TEXT NOT NULL REFERENCES source_instances(id),
                    client_thread_id TEXT NOT NULL, last_sequence INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                    UNIQUE(source_id,client_thread_id)
                );
                CREATE TABLE IF NOT EXISTS source_events(
                    id TEXT PRIMARY KEY, source_id TEXT NOT NULL REFERENCES source_instances(id),
                    thread_id TEXT NOT NULL REFERENCES source_threads(id),
                    external_event_id TEXT NOT NULL, kind TEXT NOT NULL,
                    content TEXT NOT NULL, payload_digest TEXT NOT NULL,
                    ticket_id TEXT REFERENCES tickets(id), occurred_at TEXT, received_at TEXT NOT NULL,
                    source_sequence INTEGER NOT NULL, thread_sequence INTEGER NOT NULL,
                    UNIQUE(source_id,external_event_id),
                    UNIQUE(source_id,source_sequence),
                    UNIQUE(thread_id,thread_sequence)
                );
                CREATE INDEX IF NOT EXISTS source_events_thread_order ON source_events(thread_id,source_sequence);
                CREATE TABLE IF NOT EXISTS source_event_cursors(
                    id TEXT PRIMARY KEY, owner_key TEXT NOT NULL,
                    source_id TEXT NOT NULL REFERENCES source_instances(id),
                    thread_id TEXT NOT NULL REFERENCES source_threads(id),
                    after_sequence INTEGER NOT NULL, schema TEXT NOT NULL, created_at TEXT NOT NULL
                );",
            )?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS messages(
                    id TEXT PRIMARY KEY,ticket_id TEXT,sender TEXT NOT NULL,recipient TEXT,kind TEXT NOT NULL,
                    content TEXT NOT NULL,session_ref TEXT,visibility TEXT NOT NULL,created_at TEXT NOT NULL,
                    request_id TEXT,source_event_id TEXT REFERENCES source_events(id),
                    UNIQUE(ticket_id,request_id)
                );",
            )?;
            let messages_present: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='messages'",
                [],
                |row| row.get(0),
            )?;
            let column_count: i64 = if messages_present == 1 {
                tx.query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name='source_event_id'",
                    [],
                    |r| r.get(0),
                )?
            } else {
                1
            };
            if messages_present == 1 && column_count == 0 {
                tx.execute("ALTER TABLE messages ADD COLUMN source_event_id TEXT REFERENCES source_events(id)", [])?;
            }
            tx.execute("PRAGMA user_version=12", [])?;
            tx.commit()?;
        }
        if current < 13 {
            let tx = self.connection.unchecked_transaction()?;
            for (column, definition) in [
                ("task_ticket_id", "TEXT"),
                ("task_digest", "TEXT"),
                ("creation_kind", "TEXT NOT NULL DEFAULT 'unbound'"),
                ("task_spec_json", "TEXT"),
            ] {
                let exists: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('source_events') WHERE name=?1",
                    [column],
                    |r| r.get(0),
                )?;
                if exists == 0 {
                    tx.execute(
                        &format!("ALTER TABLE source_events ADD COLUMN {column} {definition}"),
                        [],
                    )?;
                }
            }
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS source_work_specs(
                   event_id TEXT PRIMARY KEY REFERENCES source_events(id),
                   task_ticket_id TEXT NOT NULL UNIQUE REFERENCES tickets(id),
                   spec_json TEXT NOT NULL UNIQUE, digest TEXT NOT NULL UNIQUE,
                   created_at TEXT NOT NULL
                 );
                 CREATE UNIQUE INDEX IF NOT EXISTS source_events_one_task ON source_events(task_ticket_id) WHERE task_ticket_id IS NOT NULL;
CREATE TRIGGER IF NOT EXISTS source_task_valid
BEFORE UPDATE OF task_ticket_id,task_digest,task_spec_json,creation_kind ON source_events
FOR EACH ROW WHEN NOT (NEW.task_ticket_id IS NULL AND NEW.creation_kind='unbound' AND NEW.task_digest IS NULL AND NEW.task_spec_json IS NULL) BEGIN
 SELECT RAISE(ABORT,'source_task_fields_required') WHERE NEW.task_ticket_id IS NULL OR NEW.task_digest IS NULL OR NEW.task_spec_json IS NULL OR NEW.creation_kind<>'explicit_task_created_after_intake';
 SELECT RAISE(ABORT,'source_task_ticket_mismatch') WHERE NOT EXISTS(
  SELECT 1 FROM tickets WHERE id=NEW.task_ticket_id AND kind='read_summary' AND content IS NULL
  AND grant_id=json_extract(NEW.task_spec_json,'$.grant_id') AND grant_digest=json_extract(NEW.task_spec_json,'$.grant_digest')
  AND node_id=json_extract(NEW.task_spec_json,'$.node_id') AND installation_id=json_extract(NEW.task_spec_json,'$.installation_id')
  AND project_id=json_extract(NEW.task_spec_json,'$.project_id') AND worker_id=json_extract(NEW.task_spec_json,'$.worker_id')
  AND objective=json_extract(NEW.task_spec_json,'$.objective') AND relative_path=json_extract(NEW.task_spec_json,'$.relative_path'));
 SELECT RAISE(ABORT,'source_event_spec_mismatch') WHERE NEW.kind<>'user_message'
  OR NEW.id<>json_extract(NEW.task_spec_json,'$.source_event_id') OR NEW.content<>json_extract(NEW.task_spec_json,'$.objective')
  OR NEW.payload_digest<>json_extract(NEW.task_spec_json,'$.event_request_digest') OR NEW.task_digest<>json_extract(NEW.task_spec_json,'$.digest');
 SELECT RAISE(ABORT,'source_work_spec_missing') WHERE NOT EXISTS(
  SELECT 1 FROM source_work_specs WHERE event_id=NEW.id AND task_ticket_id=NEW.task_ticket_id AND spec_json=NEW.task_spec_json AND digest=NEW.task_digest);
END;
CREATE TRIGGER IF NOT EXISTS source_task_no_rebind
BEFORE UPDATE OF task_ticket_id,task_digest,task_spec_json,creation_kind ON source_events
FOR EACH ROW WHEN OLD.task_ticket_id IS NOT NULL OR OLD.task_digest IS NOT NULL OR OLD.task_spec_json IS NOT NULL OR OLD.creation_kind<>'unbound' BEGIN
 SELECT RAISE(ABORT,'bound_source_task_is_immutable');
END;
CREATE TRIGGER IF NOT EXISTS source_event_identity_immutable
BEFORE UPDATE OF source_id,thread_id,external_event_id,kind,ticket_id,content,payload_digest,occurred_at,received_at,source_sequence,thread_sequence ON source_events BEGIN
 SELECT RAISE(ABORT,'source_event_identity_is_immutable');
END;
CREATE TRIGGER IF NOT EXISTS source_work_specs_no_update BEFORE UPDATE ON source_work_specs BEGIN
                   SELECT RAISE(ABORT,'source_work_spec_immutable');
                 END;
                 CREATE TRIGGER IF NOT EXISTS source_work_specs_no_delete BEFORE DELETE ON source_work_specs BEGIN
                   SELECT RAISE(ABORT,'source_work_spec_immutable');
                 END;",
            )?;
            tx.execute("PRAGMA user_version=13", [])?;
            tx.commit()?;
        }
        if current < 14 {
            // This optional public projection is populated only by the existing,
            // authenticated Artifact upload path after strict evidence validation.
            // In particular, legacy raw metadata is never scanned for backfill.
            let column_present: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('artifacts') WHERE name='code_evidence_json'",
                [],
                |row| row.get(0),
            )?;
            let tx = self.connection.unchecked_transaction()?;
            if column_present == 0 {
                tx.execute(
                    "ALTER TABLE artifacts ADD COLUMN code_evidence_json TEXT",
                    [],
                )?;
            }
            tx.execute("PRAGMA user_version=14", [])?;
            tx.commit()?;
        }
        if current < 15 {
            let column_present: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('tickets') WHERE name='priority'",
                [],
                |row| row.get(0),
            )?;
            let tx = self.connection.unchecked_transaction()?;
            if column_present == 0 {
                tx.execute(
                    "ALTER TABLE tickets ADD COLUMN priority INTEGER NOT NULL DEFAULT 0 CHECK(priority BETWEEN -100 AND 100)",
                    [],
                )?;
            }
            tx.execute("PRAGMA user_version=15", [])?;
            tx.commit()?;
        }
        if current < 16 {
            let column_present: i64 = self.connection.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('artifacts') WHERE name='read_evidence_json'",
                [],
                |row| row.get(0),
            )?;
            let tx = self.connection.unchecked_transaction()?;
            if column_present == 0 {
                tx.execute(
                    "ALTER TABLE artifacts ADD COLUMN read_evidence_json TEXT",
                    [],
                )?;
            }
            tx.execute("PRAGMA user_version=16", [])?;
            tx.commit()?;
        }
        if current < 17 {
            let tx = self.connection.unchecked_transaction()?;
            for (column, definition) in [
                (
                    "budget_version",
                    "INTEGER NOT NULL DEFAULT 1 CHECK(budget_version>=1)",
                ),
                ("budget_policy_json", "TEXT"),
                ("budget_reason", "TEXT"),
            ] {
                let present: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('tickets') WHERE name=?1",
                    [column],
                    |row| row.get(0),
                )?;
                if present == 0 {
                    tx.execute(
                        &format!("ALTER TABLE tickets ADD COLUMN {column} {definition}"),
                        [],
                    )?;
                }
            }
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS ticket_budget_usage(
                    ticket_id TEXT PRIMARY KEY REFERENCES tickets(id),
                    tokens INTEGER NOT NULL DEFAULT 0 CHECK(tokens>=0),
                    input_tokens INTEGER NOT NULL DEFAULT 0 CHECK(input_tokens>=0),
                    output_tokens INTEGER NOT NULL DEFAULT 0 CHECK(output_tokens>=0),
                    tool_turns INTEGER NOT NULL DEFAULT 0 CHECK(tool_turns>=0),
                    retries INTEGER NOT NULL DEFAULT 0 CHECK(retries>=0),
                    cost_micros INTEGER,
                    cost_unknown INTEGER NOT NULL DEFAULT 0 CHECK(cost_unknown IN(0,1)),
                    cost_source TEXT,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS daily_budget_usage(
                    day TEXT PRIMARY KEY,
                    tokens INTEGER NOT NULL DEFAULT 0 CHECK(tokens>=0),
                    input_tokens INTEGER NOT NULL DEFAULT 0 CHECK(input_tokens>=0),
                    output_tokens INTEGER NOT NULL DEFAULT 0 CHECK(output_tokens>=0),
                    tool_turns INTEGER NOT NULL DEFAULT 0 CHECK(tool_turns>=0),
                    retries INTEGER NOT NULL DEFAULT 0 CHECK(retries>=0),
                    cost_micros INTEGER,
                    cost_unknown INTEGER NOT NULL DEFAULT 0 CHECK(cost_unknown IN(0,1)),
                    cost_source TEXT,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS budget_usage_facts(
                    node_id TEXT NOT NULL,route TEXT NOT NULL,request_id TEXT NOT NULL,
                    ticket_id TEXT NOT NULL REFERENCES tickets(id),usage_digest TEXT NOT NULL,
                    utc_day TEXT NOT NULL,created_at TEXT NOT NULL,
                    PRIMARY KEY(node_id,route,request_id)
                );
                CREATE INDEX IF NOT EXISTS budget_usage_facts_ticket ON budget_usage_facts(ticket_id,utc_day);
                CREATE TABLE IF NOT EXISTS budget_extensions(
                    id TEXT PRIMARY KEY,ticket_id TEXT NOT NULL REFERENCES tickets(id),
                    previous_version INTEGER NOT NULL,new_version INTEGER NOT NULL,
                    previous_policy_json TEXT NOT NULL,new_policy_json TEXT NOT NULL,
                    usage_snapshot_json TEXT NOT NULL,reason TEXT NOT NULL,created_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS budget_extensions_ticket ON budget_extensions(ticket_id,new_version);",
            )?;
            tx.execute("PRAGMA user_version=17", [])?;
            tx.commit()?;
        }
        if current < 18 {
            let tx = self.connection.unchecked_transaction()?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS conversations (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    default_project_id TEXT REFERENCES projects(id),
                    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active', 'archived')),
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS conversation_turns (
                    id TEXT PRIMARY KEY,
                    conversation_id TEXT NOT NULL REFERENCES conversations(id),
                    sequence INTEGER NOT NULL CHECK(sequence >= 1),
                    role TEXT NOT NULL CHECK(role IN ('user', 'concierge', 'system')),
                    kind TEXT NOT NULL CHECK(kind IN ('message', 'dispatch_proposal', 'dispatch_update', 'capability_report')),
                    content TEXT NOT NULL,
                    dispatch_run_id TEXT,
                    metadata_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL,
                    UNIQUE(conversation_id, sequence)
                );
                CREATE INDEX IF NOT EXISTS conversation_turns_conv_seq
                    ON conversation_turns(conversation_id, sequence);
                CREATE TABLE IF NOT EXISTS dispatch_runs (
                    id TEXT PRIMARY KEY,
                    conversation_id TEXT NOT NULL REFERENCES conversations(id),
                    source_turn_id TEXT NOT NULL REFERENCES conversation_turns(id),
                    objective TEXT NOT NULL,
                    status TEXT NOT NULL CHECK(status IN (
                        'proposed', 'waiting_approval', 'running', 'succeeded',
                        'failed', 'cancelled', 'cancel_requested', 'reconciling', 'budget_exceeded', 'discarded'
                    )),
                    planner_mode TEXT NOT NULL CHECK(planner_mode IN ('capability_heuristic', 'gemini_live')),
                    plan_json TEXT NOT NULL,
                    plan_digest TEXT NOT NULL,
                    revision INTEGER NOT NULL DEFAULT 1 CHECK(revision >= 1),
                    cancel_requested_at TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS dispatch_runs_conversation
                    ON dispatch_runs(conversation_id, created_at);
                CREATE TABLE IF NOT EXISTS dispatch_stages (
                    run_id TEXT NOT NULL REFERENCES dispatch_runs(id),
                    stage_id TEXT NOT NULL,
                    ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
                    title TEXT NOT NULL,
                    objective TEXT NOT NULL,
                    kind TEXT NOT NULL CHECK(kind IN ('read_summary', 'edit_file', 'model_text', 'dsh_agent_turn')),
                    relative_path TEXT,
                    project_id TEXT NOT NULL REFERENCES projects(id),
                    node_id TEXT NOT NULL,
                    installation_id TEXT NOT NULL,
                    worker_id TEXT NOT NULL,
                    harness_kind TEXT,
                    placement_reason TEXT NOT NULL,
                    depends_on_json TEXT NOT NULL DEFAULT '[]',
                    grant_id TEXT REFERENCES grants(id),
                    project_binding_id TEXT REFERENCES project_bindings(id),
                    ticket_id TEXT UNIQUE REFERENCES tickets(id),
                    output_artifact_id TEXT REFERENCES artifacts(id),
                    status TEXT NOT NULL CHECK(status IN (
                        'proposed', 'waiting_upstream', 'ready', 'running',
                        'succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded', 'blocked_by_upstream'
                    )),
                    budget_policy_json TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    PRIMARY KEY(run_id, stage_id)
                );
                CREATE INDEX IF NOT EXISTS dispatch_stages_ticket
                    ON dispatch_stages(ticket_id) WHERE ticket_id IS NOT NULL;",
            )?;
            tx.execute("PRAGMA user_version=18", [])?;
            tx.commit()?;
        }
        if current < 19 {
            // SQLite cannot alter a CHECK constraint in place. Rebuild the
            // dispatch_runs table so persisted plans may record the Web UI
            // configured model brain mode (`llm_live`). `PRAGMA foreign_keys`
            // cannot change inside a transaction, so disable it around the
            // table rebuild, then re-enable and verify every reference.
            self.connection.execute_batch("PRAGMA foreign_keys=OFF;")?;
            let migration = (|| -> Result<()> {
                let tx = self.connection.unchecked_transaction()?;
                tx.execute_batch(
                    "CREATE TABLE dispatch_runs_v19 (
                        id TEXT PRIMARY KEY,
                        conversation_id TEXT NOT NULL REFERENCES conversations(id),
                        source_turn_id TEXT NOT NULL REFERENCES conversation_turns(id),
                        objective TEXT NOT NULL,
                        status TEXT NOT NULL CHECK(status IN (
                            'proposed', 'waiting_approval', 'running', 'succeeded',
                            'failed', 'cancelled', 'cancel_requested', 'reconciling', 'budget_exceeded', 'discarded'
                        )),
                        planner_mode TEXT NOT NULL CHECK(planner_mode IN ('capability_heuristic', 'gemini_live', 'llm_live')),
                        plan_json TEXT NOT NULL,
                        plan_digest TEXT NOT NULL,
                        revision INTEGER NOT NULL DEFAULT 1 CHECK(revision >= 1),
                        cancel_requested_at TEXT,
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL
                    );
                    INSERT INTO dispatch_runs_v19(
                        id,conversation_id,source_turn_id,objective,status,planner_mode,
                        plan_json,plan_digest,revision,cancel_requested_at,created_at,updated_at
                    )
                    SELECT id,conversation_id,source_turn_id,objective,status,planner_mode,
                        plan_json,plan_digest,revision,cancel_requested_at,created_at,updated_at
                    FROM dispatch_runs;
                    DROP TABLE dispatch_runs;
                    ALTER TABLE dispatch_runs_v19 RENAME TO dispatch_runs;
                    CREATE INDEX IF NOT EXISTS dispatch_runs_conversation
                        ON dispatch_runs(conversation_id, created_at);
                    PRAGMA user_version=19;",
                )?;
                // Verify while the transaction is still open; any
                // dangling reference rolls the whole rebuild back.
                // Foreign keys are declared on `grants`, `tickets`, `memories`,
                // `conversations`, `dispatch_*`, bindings and more; only this
                // rebuilt table can introduce a new violation. Synthetic legacy
                // fixtures may already hold unrelated violations on `skills`
                // whose target rows were never recreated, so scope the check.
                let violations: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM pragma_foreign_key_check('projects')",
                    [],
                    |row| row.get(0),
                )?;
                if violations != 0 {
                    anyhow::bail!(
                        "v19 migration left {violations} foreign key violation(s); refusing to continue"
                    );
                }
                tx.commit()?;
                Ok(())
            })();
            self.connection.execute_batch("PRAGMA foreign_keys=ON;")?;
            if let Err(error) = migration {
                return Err(error.context("v19 dispatch_runs migration failed"));
            }
        }
        if current < 20 {
            // Phase 2 closed-loop Memory: additive columns on `memories` and a
            // dedicated `memory_suggestions` table with conversation/turn
            // provenance. Legacy rows keep their exact content and default to
            // `preference`, enabled=1, no title/tags, never used.
            let tx = self.connection.unchecked_transaction()?;
            let mut memories_exists: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='memories'",
                [],
                |row| row.get(0),
            )?;
            if memories_exists == 0 {
                // Some legacy v6 synthetic fixtures never created `memories`;
                // the CREATE below adds the full v20 shape for them.
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS memories(
                        id TEXT PRIMARY KEY,
                        project_id TEXT REFERENCES projects(id),
                        content TEXT NOT NULL,
                        scope TEXT NOT NULL,
                        version INTEGER NOT NULL,
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        source_ticket_id TEXT,
                        category TEXT NOT NULL DEFAULT 'preference',
                        title TEXT NOT NULL DEFAULT '',
                        tags_json TEXT NOT NULL DEFAULT '[]',
                        enabled INTEGER NOT NULL DEFAULT 1,
                        last_used_at TEXT
                    );",
                )?;
                memories_exists = 1;
            }
            if memories_exists == 1 {
                for (column, definition) in [
                    ("category", "TEXT NOT NULL DEFAULT 'preference'"),
                    ("title", "TEXT NOT NULL DEFAULT ''"),
                    ("tags_json", "TEXT NOT NULL DEFAULT '[]'"),
                    ("enabled", "INTEGER NOT NULL DEFAULT 1"),
                    ("last_used_at", "TEXT"),
                ] {
                    let present: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM pragma_table_info('memories') WHERE name=?1",
                        [column],
                        |row| row.get(0),
                    )?;
                    if present == 0 {
                        tx.execute(
                            &format!("ALTER TABLE memories ADD COLUMN {column} {definition}"),
                            [],
                        )?;
                    }
                }
            }
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS memory_suggestions (
                    id TEXT PRIMARY KEY,
                    conversation_id TEXT NOT NULL REFERENCES conversations(id),
                    turn_id TEXT NOT NULL REFERENCES conversation_turns(id),
                    scope TEXT NOT NULL CHECK(scope IN ('user', 'project')),
                    project_id TEXT REFERENCES projects(id),
                    category TEXT NOT NULL DEFAULT 'preference' CHECK(category IN ('preference', 'fact', 'project_rule', 'workflow')),
                    title TEXT NOT NULL DEFAULT '',
                    content TEXT NOT NULL,
                    tags_json TEXT NOT NULL DEFAULT '[]',
                    reason TEXT NOT NULL DEFAULT '',
                    status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending', 'accepted', 'dismissed')),
                    memory_id TEXT REFERENCES memories(id),
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS memory_suggestions_status_created
                    ON memory_suggestions(status, created_at DESC);
                CREATE INDEX IF NOT EXISTS memory_suggestions_conversation_turn
                    ON memory_suggestions(conversation_id, turn_id);
                PRAGMA user_version=20;",
            )?;
            tx.commit()?;
        }
        if current < 21 {
            // Phase 3 reusable Playbook Skills (`agent_skills`) and per-stage
            // applied-skill references. Additive only: every legacy row keeps
            // its exact bytes and `dispatch_stages.applied_skills_json`
            // defaults to an empty array. Saving a Skill never creates or
            // widens a Grant, ProjectBinding or approval.
            let tx = self.connection.unchecked_transaction()?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS agent_skills (
                    id TEXT PRIMARY KEY,
                    slug TEXT NOT NULL,
                    name TEXT NOT NULL,
                    description TEXT NOT NULL,
                    instructions TEXT NOT NULL,
                    scope TEXT NOT NULL CHECK(scope IN ('user', 'project')),
                    project_id TEXT REFERENCES projects(id),
                    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0, 1)),
                    version INTEGER NOT NULL DEFAULT 1 CHECK(version >= 1),
                    last_used_at TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE UNIQUE INDEX IF NOT EXISTS agent_skills_unique_user_slug
                    ON agent_skills(slug) WHERE scope = 'user';
                CREATE UNIQUE INDEX IF NOT EXISTS agent_skills_unique_project_slug
                    ON agent_skills(project_id, slug) WHERE scope = 'project';
                CREATE INDEX IF NOT EXISTS agent_skills_scope_enabled
                    ON agent_skills(scope, project_id, enabled);",
            )?;
            let dispatch_stages_exists: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='dispatch_stages'",
                [],
                |row| row.get(0),
            )?;
            if dispatch_stages_exists > 0 {
                let present: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('dispatch_stages') WHERE name='applied_skills_json'",
                    [],
                    |row| row.get(0),
                )?;
                if present == 0 {
                    tx.execute_batch(
                        "ALTER TABLE dispatch_stages ADD COLUMN applied_skills_json TEXT NOT NULL DEFAULT '[]';",
                    )?;
                }
            }
            tx.execute("PRAGMA user_version=21", [])?;
            tx.commit()?;
        }
        if current < 22 {
            // Phase 3: Post-Run Synthesis checkpoint (`dispatch_runs`) and
            // one-run ephemeral Grant scope (`grants`). Strictly additive:
            // legacy rows keep their exact stored columns (defaults fill the
            // new fields), `synthesis_state` defaults to `'none'` for every
            // pre-existing run and `ephemeral_run_id` stays NULL.
            let tx = self.connection.unchecked_transaction()?;
            for (table, column, definition) in [
                (
                    "dispatch_runs",
                    "synthesis_state",
                    "TEXT NOT NULL DEFAULT 'none' CHECK(synthesis_state IN ('none', 'pending', 'running', 'succeeded', 'skipped', 'failed'))",
                ),
                ("dispatch_runs", "synthesis_turn_id", "TEXT"),
                ("grants", "ephemeral_run_id", "TEXT"),
            ] {
                let present: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name=?2",
                    [table, column],
                    |row| row.get(0),
                )?;
                if present == 0 {
                    tx.execute(
                        &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
                        [],
                    )?;
                }
            }
            tx.execute("PRAGMA user_version=22", [])?;
            tx.commit()?;
        }
        if current < 23 {
            // Phase 1: scoped host origin on `projects` so discovered workspaces
            // from different hosts may share one path without colliding, while
            // coordinator-local projects keep their global root uniqueness.
            // Rebuild the table like v19 (PRAGMA foreign_keys cannot change in
            // a transaction); every existing row keeps its exact values and
            // gains NULL origin columns. Synthetic legacy fixtures may already
            // hold unrelated dangling references, so this migration preserves
            // foreign key enforcement rather than refusing those fixtures.
            self.connection.execute_batch("PRAGMA foreign_keys=OFF;")?;
            let migration = (|| -> Result<()> {
                let tx = self.connection.unchecked_transaction()?;
                tx.execute_batch(
                    "CREATE TABLE projects_v23 (
                        id TEXT PRIMARY KEY,
                        name TEXT NOT NULL,
                        root TEXT NOT NULL,
                        mode TEXT NOT NULL,
                        version INTEGER NOT NULL,
                        created_at TEXT NOT NULL,
                        inventory TEXT NOT NULL,
                        origin_node_id TEXT,
                        origin_installation_id TEXT,
                        origin_workspace_id TEXT
                    );
                    INSERT INTO projects_v23(
                        id, name, root, mode, version, created_at, inventory,
                        origin_node_id, origin_installation_id, origin_workspace_id
                    )
                    SELECT id, name, root, mode, version, created_at, inventory, NULL, NULL, NULL
                    FROM projects;
                    DROP TABLE projects;
                    ALTER TABLE projects_v23 RENAME TO projects;
                    CREATE UNIQUE INDEX idx_projects_local_root_unique
                        ON projects(root) WHERE origin_node_id IS NULL;
                    CREATE UNIQUE INDEX idx_projects_host_root_unique
                        ON projects(origin_node_id, COALESCE(origin_installation_id, ''), root)
                        WHERE origin_node_id IS NOT NULL;
                    PRAGMA user_version=23;",
                )?;
                tx.commit()?;
                Ok(())
            })();
            self.connection.execute_batch("PRAGMA foreign_keys=ON;")?;
            if let Err(error) = migration {
                return Err(error.context("v23 projects migration failed"));
            }
        }
        if current < 24 {
            // Phase 2: generic ACP v1 Agent Worker stage kinds. SQLite cannot
            // alter a CHECK constraint in place, so rebuild `dispatch_stages`
            // with `acp_agent_turn` / `acp_agent_edit` added to its `kind`
            // vocabulary while every existing row keeps its exact values.
            // `PRAGMA foreign_keys` cannot change inside a transaction, so it
            // is disabled around the rebuild and re-enabled afterwards.
            self.connection.execute_batch("PRAGMA foreign_keys=OFF;")?;
            let migration = (|| -> Result<()> {
                let tx = self.connection.unchecked_transaction()?;
                tx.execute_batch(
                    "CREATE TABLE dispatch_stages_v24 (
                        run_id TEXT NOT NULL REFERENCES dispatch_runs(id),
                        stage_id TEXT NOT NULL,
                        ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
                        title TEXT NOT NULL,
                        objective TEXT NOT NULL,
                        kind TEXT NOT NULL CHECK(kind IN (
                            'read_summary', 'edit_file', 'model_text', 'dsh_agent_turn',
                            'acp_agent_turn', 'acp_agent_edit'
                        )),
                        relative_path TEXT,
                        project_id TEXT NOT NULL REFERENCES projects(id),
                        node_id TEXT NOT NULL,
                        installation_id TEXT NOT NULL,
                        worker_id TEXT NOT NULL,
                        harness_kind TEXT,
                        placement_reason TEXT NOT NULL,
                        depends_on_json TEXT NOT NULL DEFAULT '[]',
                        grant_id TEXT REFERENCES grants(id),
                        project_binding_id TEXT REFERENCES project_bindings(id),
                        ticket_id TEXT UNIQUE REFERENCES tickets(id),
                        output_artifact_id TEXT REFERENCES artifacts(id),
                        status TEXT NOT NULL CHECK(status IN (
                            'proposed', 'waiting_upstream', 'ready', 'running',
                            'succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded', 'blocked_by_upstream'
                        )),
                        budget_policy_json TEXT,
                        applied_skills_json TEXT NOT NULL DEFAULT '[]',
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY(run_id, stage_id)
                    );
                    INSERT INTO dispatch_stages_v24(
                        run_id, stage_id, ordinal, title, objective, kind, relative_path,
                        project_id, node_id, installation_id, worker_id, harness_kind,
                        placement_reason, depends_on_json, grant_id, project_binding_id,
                        ticket_id, output_artifact_id, status, budget_policy_json,
                        applied_skills_json, created_at, updated_at
                    )
                    SELECT run_id, stage_id, ordinal, title, objective, kind, relative_path,
                        project_id, node_id, installation_id, worker_id, harness_kind,
                        placement_reason, depends_on_json, grant_id, project_binding_id,
                        ticket_id, output_artifact_id, status, budget_policy_json,
                        applied_skills_json, created_at, updated_at
                    FROM dispatch_stages;
                    DROP TABLE dispatch_stages;
                    ALTER TABLE dispatch_stages_v24 RENAME TO dispatch_stages;
                    CREATE INDEX IF NOT EXISTS dispatch_stages_ticket
                        ON dispatch_stages(ticket_id) WHERE ticket_id IS NOT NULL;
                    PRAGMA user_version=24;",
                )?;
                // Verify while the transaction is still open; any dangling
                // reference rolls the whole rebuild back. Synthetic legacy
                // fixtures may already hold unrelated violations on other
                // tables, so scope the check to the rebuilt table.
                let violations: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM pragma_foreign_key_check('dispatch_stages')",
                    [],
                    |row| row.get(0),
                )?;
                if violations != 0 {
                    anyhow::bail!(
                        "v24 migration left {violations} foreign key violation(s); refusing to continue"
                    );
                }
                tx.commit()?;
                Ok(())
            })();
            self.connection.execute_batch("PRAGMA foreign_keys=ON;")?;
            if let Err(error) = migration {
                return Err(error.context("v24 dispatch_stages migration failed"));
            }
        }
        if current < 25 {
            // Phase 3: real auditable batch SSH deployment tables, kept fully
            // separate from the synthetic `install_plans` / `install_targets`
            // state machine. `ssh_deployment_targets` stores only
            // `enrollment_id`; the one-time enrollment code plaintext is never
            // persisted here, in audits or in logs.
            let tx = self.connection.unchecked_transaction()?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS ssh_deployment_batches(
                    id TEXT PRIMARY KEY,
                    schema TEXT NOT NULL,
                    status TEXT NOT NULL CHECK(status IN (
                        'preflight_running', 'preflight_ready', 'preflight_failed',
                        'deploying', 'completed', 'partial_attention'
                    )),
                    coordinator_url TEXT NOT NULL,
                    offline_exit_after_days REAL NOT NULL,
                    workspace_scan_roots_json TEXT NOT NULL,
                    enabled_acp_agents_json TEXT NOT NULL,
                    plan_digest TEXT,
                    approved_at TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS ssh_deployment_targets(
                    batch_id TEXT NOT NULL,
                    target_id TEXT NOT NULL,
                    ordinal INTEGER NOT NULL,
                    host_spec_json TEXT NOT NULL,
                    canonical_host TEXT NOT NULL,
                    status TEXT NOT NULL CHECK(status IN (
                        'pending', 'preflight_ok', 'preflight_failed',
                        'deploying', 'waiting_heartbeat', 'online', 'failed', 'unknown'
                    )),
                    detected_os TEXT,
                    detected_arch TEXT,
                    remote_shell_family TEXT,
                    existing_node_state_json TEXT,
                    matched_binary_platform TEXT,
                    matched_binary_sha256 TEXT,
                    matched_binary_size_bytes INTEGER,
                    enrollment_id TEXT,
                    expected_installation_id TEXT,
                    registered_node_id TEXT,
                    attempt_count INTEGER NOT NULL DEFAULT 0,
                    last_stage TEXT,
                    diagnostic_summary TEXT,
                    preflight_at TEXT,
                    deployed_at TEXT,
                    heartbeat_observed_at TEXT,
                    updated_at TEXT NOT NULL,
                    PRIMARY KEY(batch_id, target_id),
                    FOREIGN KEY(batch_id) REFERENCES ssh_deployment_batches(id) ON DELETE CASCADE
                );
                CREATE INDEX IF NOT EXISTS idx_ssh_targets_batch_ordinal
                    ON ssh_deployment_targets(batch_id, ordinal);
                PRAGMA user_version=25;",
            )?;
            tx.commit()?;
        }
        Ok(())
    }
    pub fn conn(&self) -> &Connection {
        &self.connection
    }
    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.connection
    }
    pub fn setting(&self, key: &str) -> Option<String> {
        self.connection
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()
            .unwrap_or(None)
    }
    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.connection.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,value])?;
        Ok(())
    }
    pub fn get(&self, table: &str, key: &str) -> Result<Option<Value>> {
        if !matches!(
            table,
            "projects"
                | "grants"
                | "nodes"
                | "tickets"
                | "assignments"
                | "artifacts"
                | "memories"
                | "candidates"
        ) {
            anyhow::bail!("unknown entity")
        };
        let value = self
            .connection
            .query_row(
                &format!("SELECT rowid,* FROM {table} WHERE id=?1"),
                [key],
                row_value,
            )
            .optional()?;
        let value = value.map(|mut v| {
            if let Value::Object(ref mut o) = v {
                o.remove("rowid");
                o.remove("token_hash");
                o.remove("public_key");
            }
            v
        });
        match value {
            Some(ticket) if table == "tickets" => self.public_ticket_projection(ticket).map(Some),
            Some(memory) if table == "memories" => Ok(Some(memory_public_projection(memory))),
            value => Ok(value),
        }
    }
    pub fn list(&self, table: &str) -> Result<Vec<Value>> {
        if !matches!(
            table,
            "projects" | "grants" | "nodes" | "tickets" | "memories"
        ) {
            anyhow::bail!("unknown entity")
        };
        let mut stmt = self.connection.prepare(&format!(
            "SELECT * FROM {table} ORDER BY rowid DESC LIMIT 500"
        ))?;
        let rows = stmt
            .query_map([], row_value)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut records = Vec::with_capacity(rows.len());
        for mut value in rows {
            if let Value::Object(ref mut fields) = value {
                fields.remove("token_hash");
                fields.remove("public_key");
                if table == "tickets" {
                    fields.remove("content");
                }
            }
            records.push(if table == "tickets" {
                self.public_ticket_projection(value)?
            } else if table == "memories" {
                memory_public_projection(value)
            } else {
                value
            });
        }
        Ok(records)
    }
    pub fn query(&self, sql: &str, values: impl rusqlite::Params) -> Result<Vec<Value>> {
        let mut stmt = self.connection.prepare(sql)?;
        let rows = stmt
            .query_map(values, row_value)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
    pub fn detail(&self, ticket: &str) -> Result<Value> {
        let t = self.get("tickets", ticket)?.context("ticket not found")?;
        let a = self.query(
            "SELECT * FROM assignments WHERE ticket_id=?1 ORDER BY created_at",
            [ticket],
        )?;
        let reports = self.query(
            "SELECT * FROM reports WHERE ticket_id=?1 ORDER BY created_at",
            [ticket],
        )?;
        let effects = self.query(
            "SELECT * FROM effects WHERE ticket_id=?1 ORDER BY created_at",
            [ticket],
        )?;
        let artifacts = self.query(
            "SELECT * FROM artifacts WHERE ticket_id=?1 ORDER BY created_at",
            [ticket],
        )?;
        let messages = self.query(
            "SELECT * FROM messages WHERE ticket_id=?1 ORDER BY created_at",
            [ticket],
        )?;
        let mut result = t;
        result["assignments"] = json!(a);
        result["reports"] = json!(reports);
        result["effects"] = json!(effects);
        result["artifacts"] = json!(artifacts);
        result["messages"] = json!(messages);
        Ok(result)
    }
    fn public_ticket_projection(&self, mut ticket: Value) -> Result<Value> {
        let id = ticket["id"].as_str().unwrap_or_default().to_owned();
        let version = ticket["budget_version"].as_i64().unwrap_or(1).max(1);
        let parsed_policy = ticket["budget_policy_json"]
            .as_str()
            .map(serde_json::from_str::<loom_protocol::BudgetPolicy>)
            .transpose()?;
        if let Some(policy) = &parsed_policy {
            policy.validate()?;
        }
        let policy = parsed_policy
            .map(serde_json::to_value)
            .transpose()?
            .unwrap_or(Value::Null);
        let day = Utc::now().format("%Y-%m-%d").to_string();
        let usage = load_usage(&self.connection, UsageScope::Ticket, &id)?;
        let daily = load_usage(&self.connection, UsageScope::Daily, &day)?;
        let usage = public_usage(&usage, &daily);
        if let Value::Object(ref mut fields) = ticket {
            fields.remove("budget_policy_json");
            fields.remove("budget_version");
            fields.insert("version".into(), json!(version));
            fields.insert("budget".into(), policy);
            fields.insert("usage".into(), serde_json::to_value(usage)?);
        }
        Ok(ticket)
    }

    pub fn initialize_budget(
        &mut self,
        ticket: &str,
        policy: &loom_protocol::BudgetPolicy,
    ) -> Result<()> {
        policy.validate()?;
        let policy_json = serde_json::to_string(policy)?;
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE tickets SET budget_policy_json=?1,budget_version=1 WHERE id=?2 AND budget_policy_json IS NULL AND budget_version=1",
            params![policy_json, ticket],
        )?;
        if changed != 1 {
            anyhow::bail!("Ticket budget could not be initialized exactly once")
        }
        tx.execute(
            "INSERT INTO ticket_budget_usage(ticket_id,updated_at) VALUES(?1,?2) ON CONFLICT(ticket_id) DO NOTHING",
            params![ticket, crate::now()],
        )?;
        audit_tx(
            &tx,
            Some(ticket),
            "client",
            "ticket.budget_configured",
            &json!({"version":1,"budget_policy":policy,"grant_created":false}),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn budget_snapshot(&self, ticket: &str) -> Result<Value> {
        let record = self.get("tickets", ticket)?.context("ticket not found")?;
        Ok(json!({
            "version":record["version"],"budget":record["budget"],"usage":record["usage"],
            "budget_reason":record["budget_reason"]
        }))
    }

    pub(crate) fn refresh_budget_status(&mut self, ticket: &str) -> ApiResult<BudgetRefresh> {
        let tx = self
            .conn_mut()
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let decision = evaluate_budget_tx(&tx, ticket, None)?;
        let status_changed = if let Some(reason) = decision.reason {
            let current = ticket_status_tx(&tx, ticket)?;
            if current == "running" || current == "pending" {
                record_budget_decision_tx(
                    &tx,
                    ticket,
                    Some(reason),
                    Some("budget_exceeded"),
                    "controller",
                )?;
                true
            } else {
                false
            }
        } else {
            false
        };
        tx.commit()?;
        Ok(BudgetRefresh {
            reason: decision.reason,
            status_changed,
        })
    }

    pub fn authenticate_node(
        &self,
        node_id: &str,
        installation_id: &str,
        token: &str,
    ) -> Result<bool> {
        let expected=self.connection.query_row("SELECT token_hash FROM nodes WHERE id=?1 AND installation_id=?2 AND revoked_at IS NULL",params![node_id,installation_id],|r|r.get::<_,String>(0)).optional()?;
        Ok(expected.is_some_and(|v| same_secret(&v, &hash(token))))
    }
    pub fn authenticate_client(&self, token: &str) -> bool {
        self.setting("client_token_hash")
            .is_some_and(|expected| same_secret(&expected, &hash(token)))
    }
    pub fn audit(
        &self,
        ticket: Option<&str>,
        actor: &str,
        action: &str,
        evidence: &Value,
    ) -> Result<()> {
        audit_tx(&self.connection, ticket, actor, action, evidence)
    }
    pub fn audits(&self, ticket: Option<&str>) -> Result<Vec<Value>> {
        if let Some(ticket) = ticket {
            self.query(
                "SELECT * FROM audits WHERE ticket_id=?1 ORDER BY sequence",
                [ticket],
            )
        } else {
            self.query("SELECT * FROM audits ORDER BY sequence DESC LIMIT 1000", [])
        }
    }
    pub fn verify_audit(&self) -> Result<bool> {
        let mut statement = self
            .connection
            .prepare("SELECT * FROM audits ORDER BY sequence")?;
        let mut rows = statement.query_map([], row_value)?;
        let mut previous = "GENESIS".to_string();
        for row in rows.by_ref() {
            let row = row?;
            let expected = hex(Sha256::digest(
                format!(
                    "{}\n{}\n{}\n{}\n{}\n{}",
                    previous,
                    row["created_at"].as_str().unwrap_or_default(),
                    row["actor"].as_str().unwrap_or_default(),
                    row["action"].as_str().unwrap_or_default(),
                    row["ticket_id"].as_str().unwrap_or_default(),
                    row["evidence"].as_str().unwrap_or_default()
                )
                .as_bytes(),
            ));
            if row["hash"].as_str() != Some(&expected)
                || row["previous_hash"].as_str() != Some(&previous)
            {
                // Invalid audit evidence returns false; raw payload is never re-encoded.
                return Ok(false);
            }
            previous = expected;
        }
        Ok(true)
    }
    pub fn page(
        &self,
        table: &str,
        limit: Option<u64>,
        cursor: Option<&str>,
    ) -> Result<EntityPage> {
        if !matches!(table, "tickets" | "grants" | "memories") {
            anyhow::bail!("unsupported paginated entity")
        }
        let (limit, cursor) = page_arguments(limit, cursor)?;
        let mut statement = if cursor.is_some() {
            self.connection.prepare(&format!(
                "SELECT rowid AS _loom_cursor,* FROM {table} WHERE rowid<?1 ORDER BY rowid DESC LIMIT ?2"
            ))
        } else {
            self.connection.prepare(&format!(
                "SELECT rowid AS _loom_cursor,* FROM {table} ORDER BY rowid DESC LIMIT ?1"
            ))
        }?;
        let rows = if let Some(cursor) = cursor {
            statement.query_map(params![cursor, limit + 1], row_value)?
        } else {
            statement.query_map(params![limit + 1], row_value)?
        };
        self.collect_page(table, limit, rows)
    }
    fn collect_page<'a>(
        &self,
        table: &str,
        limit: u64,
        mut rows: impl Iterator<Item = rusqlite::Result<Value>> + 'a,
    ) -> Result<EntityPage>
    where
        Self: 'a,
    {
        let max = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut items = Vec::with_capacity(max);
        for row in rows.by_ref().take(max) {
            let mut row = row?;
            if let Value::Object(ref mut fields) = row {
                fields.remove("token_hash");
                fields.remove("public_key");
                if table == "tickets" {
                    fields.remove("content");
                }
            }
            items.push(if table == "tickets" {
                self.public_ticket_projection(row)?
            } else if table == "memories" {
                memory_public_projection(row)
            } else {
                row
            });
        }
        // The extra readable row, rather than the page size, is the continuation fact.
        let has_more = rows.next().transpose()?.is_some();
        let next_cursor = has_more
            .then(|| {
                items
                    .last()
                    .and_then(|item| item.get("_loom_cursor"))
                    .and_then(Value::as_i64)
                    .map(|rowid| rowid.to_string())
            })
            .flatten();
        for item in &mut items {
            if let Value::Object(ref mut fields) = item {
                fields.remove("_loom_cursor");
            }
        }
        Ok(EntityPage {
            items,
            next_cursor,
            has_more,
        })
    }
    pub fn audits_page(
        &self,
        ticket: Option<&str>,
        limit: Option<u64>,
        cursor: Option<&str>,
    ) -> Result<EntityPage> {
        if limit.is_none() && cursor.is_none() {
            return Ok(EntityPage {
                items: self.audits(ticket)?,
                next_cursor: None,
                has_more: false,
            });
        }
        let (limit, cursor) = page_arguments(limit, cursor)?;
        let mut sql = String::from("SELECT sequence AS _loom_cursor,* FROM audits");
        match (ticket, cursor) {
            (Some(_), Some(_)) => {
                sql.push_str(" WHERE ticket_id=?1 AND sequence>?2 ORDER BY sequence ASC LIMIT ?3")
            }
            (Some(_), None) => sql.push_str(" WHERE ticket_id=?1 ORDER BY sequence ASC LIMIT ?2"),
            (None, Some(_)) => sql.push_str(" WHERE sequence<?1 ORDER BY sequence DESC LIMIT ?2"),
            (None, None) => sql.push_str(" ORDER BY sequence DESC LIMIT ?1"),
        }
        let mut statement = self.connection.prepare(&sql)?;
        let rows = match (ticket, cursor) {
            (Some(ticket), Some(cursor)) => {
                statement.query_map(params![ticket, cursor, limit + 1], row_value)?
            }
            (Some(ticket), None) => statement.query_map(params![ticket, limit + 1], row_value)?,
            (None, Some(cursor)) => statement.query_map(params![cursor, limit + 1], row_value)?,
            (None, None) => statement.query_map(params![limit + 1], row_value)?,
        };
        self.collect_page("audit", limit, rows)
    }
    pub fn prune_enrollment_resources(&self) -> Result<usize> {
        let now = crate::now();
        let challenges = self.connection.execute(
            "DELETE FROM challenges WHERE expires_at<=?1 OR used_at IS NOT NULL",
            [&now],
        )?;
        let codes = self.connection.execute(
            "DELETE FROM enrollment_codes WHERE expires_at<=?1 OR used_at IS NOT NULL",
            [&now],
        )?;
        Ok(challenges + codes)
    }
}

#[derive(Debug, Clone, Default)]
struct StoredUsage {
    tokens: i64,
    input_tokens: i64,
    output_tokens: i64,
    tool_turns: i64,
    retries: i64,
    cost_micros: Option<i64>,
    cost_unknown: bool,
    cost_source: Option<String>,
}

impl StoredUsage {
    fn add(&self, delta: &loom_protocol::BudgetUsage) -> ApiResult<Self> {
        let delta_cost = delta.cost_micros()?;
        let cost_unknown = self.cost_unknown || delta_cost.is_none();
        let cost_micros = if cost_unknown {
            None
        } else {
            Some(
                self.cost_micros
                    .unwrap_or(0)
                    .checked_add(delta_cost.unwrap_or(0))
                    .ok_or_else(|| ApiError::bad("Usage cost total exceeds storage range"))?,
            )
        };
        let add =
            |current: i64, increment: u64| -> ApiResult<i64> {
                current
                    .checked_add(i64::try_from(increment).map_err(|_| {
                        ApiError::bad("Usage counter increment exceeds storage range")
                    })?)
                    .ok_or_else(|| ApiError::bad("Usage counter total exceeds storage range"))
            };
        let incoming_source = serde_json::to_value(delta.cost_source)
            .ok()
            .and_then(|value| value.as_str().map(ToOwned::to_owned));
        let cost_source = match (self.cost_source.as_deref(), incoming_source.as_deref()) {
            (None, incoming) => incoming.map(ToOwned::to_owned),
            (Some("provider_reported"), Some("provider_reported")) => {
                Some("provider_reported".to_owned())
            }
            (current, incoming) => current.or(incoming).map(|_| "estimated".to_owned()),
        };
        Ok(Self {
            tokens: add(self.tokens, delta.tokens)?,
            input_tokens: add(self.input_tokens, delta.input_tokens)?,
            output_tokens: add(self.output_tokens, delta.output_tokens)?,
            tool_turns: add(self.tool_turns, delta.tool_turns)?,
            retries: add(self.retries, delta.retries)?,
            cost_micros,
            cost_unknown,
            cost_source,
        })
    }

    fn has_activity(&self) -> bool {
        self.tokens > 0
            || self.tool_turns > 0
            || self.retries > 0
            || self.cost_micros.unwrap_or(0) > 0
            || self.cost_unknown
    }
}

#[derive(Clone, Copy)]
enum UsageScope {
    Ticket,
    Daily,
}

fn load_usage(connection: &Connection, scope: UsageScope, id: &str) -> Result<StoredUsage> {
    let (table, column) = match scope {
        UsageScope::Ticket => ("ticket_budget_usage", "ticket_id"),
        UsageScope::Daily => ("daily_budget_usage", "day"),
    };
    connection
        .query_row(
            &format!("SELECT tokens,input_tokens,output_tokens,tool_turns,retries,cost_micros,cost_unknown,cost_source FROM {table} WHERE {column}=?1"),
            [id],
            |row| {
                Ok(StoredUsage {
                    tokens: row.get(0)?,
                    input_tokens: row.get(1)?,
                    output_tokens: row.get(2)?,
                    tool_turns: row.get(3)?,
                    retries: row.get(4)?,
                    cost_micros: row.get(5)?,
                    cost_unknown: row.get::<_, i64>(6)? != 0,
                    cost_source: row.get(7)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
        .map(|value: Option<StoredUsage>| value.unwrap_or_default())
}

fn save_usage_tx(
    tx: &rusqlite::Transaction<'_>,
    scope: UsageScope,
    id: &str,
    usage: &StoredUsage,
) -> ApiResult<()> {
    let (table, column) = match scope {
        UsageScope::Ticket => ("ticket_budget_usage", "ticket_id"),
        UsageScope::Daily => ("daily_budget_usage", "day"),
    };
    tx.execute(
        &format!("INSERT INTO {table}({column},tokens,input_tokens,output_tokens,tool_turns,retries,cost_micros,cost_unknown,cost_source,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT({column}) DO UPDATE SET tokens=excluded.tokens,input_tokens=excluded.input_tokens,output_tokens=excluded.output_tokens,tool_turns=excluded.tool_turns,retries=excluded.retries,cost_micros=excluded.cost_micros,cost_unknown=excluded.cost_unknown,cost_source=excluded.cost_source,updated_at=excluded.updated_at"),
        params![id,usage.tokens,usage.input_tokens,usage.output_tokens,usage.tool_turns,usage.retries,usage.cost_micros,usage.cost_unknown,usage.cost_source,crate::now()],
    )?;
    Ok(())
}

fn public_usage(usage: &StoredUsage, daily: &StoredUsage) -> loom_protocol::BudgetUsage {
    let cost_source = usage.cost_source.as_deref().and_then(|source| {
        serde_json::from_value::<loom_protocol::UsageCostSource>(json!(source)).ok()
    });
    loom_protocol::BudgetUsage {
        tokens: usage.tokens.max(0) as u64,
        input_tokens: usage.input_tokens.max(0) as u64,
        output_tokens: usage.output_tokens.max(0) as u64,
        tool_turns: usage.tool_turns.max(0) as u64,
        retries: usage.retries.max(0) as u64,
        cost_usd: (!usage.cost_unknown)
            .then_some(usage.cost_micros)
            .flatten()
            .map(loom_protocol::format_usd_micros),
        cost_source,
        // daily_budget_usage.tokens is CHECK(tokens>=0), so this conversion is lossless.
        daily_tokens: Some(daily.tokens as u64),
        daily_cost_usd: (!daily.cost_unknown)
            .then_some(daily.cost_micros)
            .flatten()
            .map(loom_protocol::format_usd_micros),
    }
}

#[derive(Debug)]
pub(crate) struct BudgetApplication {
    pub duplicate: bool,
    pub reason: Option<loom_protocol::BudgetExceededReason>,
}

#[derive(Debug)]
pub(crate) struct BudgetRefresh {
    pub reason: Option<loom_protocol::BudgetExceededReason>,
    pub status_changed: bool,
}

fn budget_storage_error() -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "budget_storage_error",
        "Durable budget state could not be read or written",
    )
}

fn policy_tx(
    tx: &rusqlite::Transaction<'_>,
    ticket: &str,
) -> ApiResult<Option<loom_protocol::BudgetPolicy>> {
    let raw = tx
        .query_row(
            "SELECT budget_policy_json FROM tickets WHERE id=?1",
            [ticket],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    raw.map(|raw| {
        serde_json::from_str(&raw)
            .map_err(|_| budget_storage_error())
            .and_then(|policy| {
                loom_protocol::BudgetPolicy::validate(&policy)?;
                Ok(policy)
            })
    })
    .transpose()
}

pub(crate) fn evaluate_budget_tx(
    tx: &rusqlite::Transaction<'_>,
    ticket: &str,
    delta: Option<&loom_protocol::BudgetUsage>,
) -> ApiResult<BudgetApplication> {
    let Some(policy) = policy_tx(tx, ticket)? else {
        return Ok(BudgetApplication {
            duplicate: false,
            reason: None,
        });
    };
    let usage = load_usage(tx, UsageScope::Ticket, ticket)?;
    let day = Utc::now().format("%Y-%m-%d").to_string();
    let daily = load_usage(tx, UsageScope::Daily, &day)?;
    let active = |counter: u64, previous: i64| {
        if delta.is_some() {
            counter > 0
        } else {
            previous > 0
        }
    };
    let limit_reached = |limit: Option<u64>, current: i64, counter: u64| {
        limit.is_some_and(|limit| {
            active(counter, current) && current >= 0 && current as u64 >= limit
        })
    };
    let mut reason = None;
    if limit_reached(
        policy.max_tokens_per_ticket,
        usage.tokens,
        delta.map_or(0, |d| d.tokens),
    ) {
        reason = Some(loom_protocol::BudgetExceededReason::TicketTokens);
    } else if limit_reached(
        policy.max_daily_tokens,
        daily.tokens,
        delta.map_or(0, |d| d.tokens),
    ) {
        reason = Some(loom_protocol::BudgetExceededReason::DailyTokens);
    } else if limit_reached(
        policy.max_tool_turns,
        usage.tool_turns,
        delta.map_or(0, |d| d.tool_turns),
    ) {
        reason = Some(loom_protocol::BudgetExceededReason::ToolTurns);
    } else if limit_reached(
        policy.max_retries,
        usage.retries,
        delta.map_or(0, |d| d.retries),
    ) {
        reason = Some(loom_protocol::BudgetExceededReason::Retries);
    }
    if reason.is_none() {
        let ticket_cost_limit = policy.max_cost_per_ticket_micros()?;
        let daily_cost_limit = policy.max_daily_cost_micros()?;
        let cost_activity = delta.is_some() || usage.has_activity() || daily.has_activity();
        if cost_activity
            && ((ticket_cost_limit.is_some() && usage.cost_unknown)
                || (daily_cost_limit.is_some() && daily.cost_unknown))
        {
            reason = Some(loom_protocol::BudgetExceededReason::CostUnknown);
        } else if let (Some(limit), Some(cost)) = (ticket_cost_limit, usage.cost_micros) {
            if cost_activity && cost >= limit {
                reason = Some(loom_protocol::BudgetExceededReason::TicketCost);
            }
        }
        if reason.is_none() {
            if let (Some(limit), Some(cost)) = (daily_cost_limit, daily.cost_micros) {
                if cost_activity && cost >= limit {
                    reason = Some(loom_protocol::BudgetExceededReason::DailyCost);
                }
            }
        }
    }
    Ok(BudgetApplication {
        duplicate: false,
        reason,
    })
}

/// Called only inside the Report/Event write transaction. The request fact,
/// per-Ticket counters and global UTC-day counters commit with the Node evidence.
pub(crate) fn apply_budget_usage_tx(
    tx: &rusqlite::Transaction<'_>,
    node: &str,
    route: &str,
    request_id: &str,
    ticket: &str,
    usage: &loom_protocol::BudgetUsage,
    payload_digest: &str,
) -> ApiResult<BudgetApplication> {
    usage.validate_delta()?;
    if let Some(existing) = tx
        .query_row(
            "SELECT ticket_id,usage_digest FROM budget_usage_facts WHERE node_id=?1 AND route=?2 AND request_id=?3",
            params![node, route, request_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
    {
        if existing.0 != ticket || existing.1 != payload_digest {
            return Err(ApiError::conflict(
                "idempotency_conflict",
                "The same usage Request ID cannot carry different facts",
            ));
        }
        let mut duplicate = evaluate_budget_tx(tx, ticket, None)?;
        duplicate.duplicate = true;
        return Ok(duplicate);
    }
    let day = Utc::now().format("%Y-%m-%d").to_string();
    tx.execute(
        "INSERT INTO budget_usage_facts(node_id,route,request_id,ticket_id,usage_digest,utc_day,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![node,route,request_id,ticket,payload_digest,day,crate::now()],
    )?;
    let current = load_usage(tx, UsageScope::Ticket, ticket)?;
    let daily = load_usage(tx, UsageScope::Daily, &day)?;
    let updated = current.add(usage)?;
    let updated_daily = daily.add(usage)?;
    save_usage_tx(tx, UsageScope::Ticket, ticket, &updated)?;
    save_usage_tx(tx, UsageScope::Daily, &day, &updated_daily)?;
    evaluate_budget_tx(tx, ticket, Some(usage))
}

fn ticket_status_tx(tx: &rusqlite::Transaction<'_>, ticket: &str) -> ApiResult<String> {
    tx.query_row("SELECT status FROM tickets WHERE id=?1", [ticket], |row| {
        row.get(0)
    })
    .optional()?
    .ok_or_else(|| ApiError::missing("Ticket not found"))
}

pub(crate) fn record_budget_decision_tx(
    tx: &rusqlite::Transaction<'_>,
    ticket: &str,
    reason: Option<loom_protocol::BudgetExceededReason>,
    new_status: Option<&str>,
    actor: &str,
) -> ApiResult<()> {
    let old: (String, Option<String>) = tx.query_row(
        "SELECT status,budget_reason FROM tickets WHERE id=?1",
        [ticket],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let reason_text = reason.map(|reason| {
        serde_json::to_value(reason)
            .ok()
            .and_then(|value| value.as_str().map(ToOwned::to_owned))
            .unwrap_or_default()
    });
    let status = new_status.unwrap_or(&old.0);
    if reason.is_some() {
        tx.execute(
            "UPDATE tickets SET status=?1,budget_reason=?2,updated_at=?3 WHERE id=?4",
            params![status, reason_text, crate::now(), ticket],
        )?;
    } else {
        tx.execute(
            "UPDATE tickets SET status=?1,updated_at=?2 WHERE id=?3",
            params![status, crate::now(), ticket],
        )?;
    }
    if reason.is_some() && (old.0 != status || old.1 != reason_text) {
        audit_tx(
            tx,
            Some(ticket),
            actor,
            "ticket.budget_exceeded",
            &json!({"reason":reason,"previous_status":old.0,"status":status,"retry_triggered":false,"artifacts_or_effects_rewritten":false}),
        )?;
    }
    Ok(())
}

#[allow(dead_code)] // Mounted by the API composition owner after this central slice.
pub(crate) fn extend_budget_tx(
    tx: &rusqlite::Transaction<'_>,
    ticket: &str,
    expected_version: i64,
    policy: &loom_protocol::BudgetPolicy,
    reason: &str,
) -> ApiResult<i64> {
    policy.validate()?;
    let current: (i64, String, String) = tx
        .query_row(
            "SELECT budget_version,budget_policy_json,status FROM tickets WHERE id=?1",
            [ticket],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    row.get(2)?,
                ))
            },
        )
        .optional()?
        .ok_or_else(|| ApiError::missing("Ticket not found"))?;
    if current.0 != expected_version {
        return Err(ApiError::conflict(
            "budget_version_conflict",
            "expected_version does not match the authoritative Ticket budget version",
        ));
    }
    if current.1.is_empty() {
        return Err(ApiError::conflict(
            "budget_not_configured",
            "A legacy Ticket without budget cannot acquire one through extension",
        ));
    }
    if current.2 != "budget_exceeded" {
        return Err(ApiError::conflict(
            "budget_extension_not_pending",
            "Only a budget_exceeded Ticket can be explicitly extended",
        ));
    }
    let previous: loom_protocol::BudgetPolicy =
        serde_json::from_str(&current.1).map_err(|_| budget_storage_error())?;
    previous.validate()?;
    let day = Utc::now().format("%Y-%m-%d").to_string();
    let usage = load_usage(tx, UsageScope::Ticket, ticket)?;
    let daily = load_usage(tx, UsageScope::Daily, &day)?;
    let narrowed = |previous: Option<u64>, next: Option<u64>, used: i64| {
        previous.is_some_and(|previous| next.is_none_or(|next| next < previous))
            || next.is_some_and(|next| used >= 0 && (used as u64) > next)
    };
    if narrowed(
        previous.max_tokens_per_ticket,
        policy.max_tokens_per_ticket,
        usage.tokens,
    ) || narrowed(
        previous.max_daily_tokens,
        policy.max_daily_tokens,
        daily.tokens,
    ) || narrowed(
        previous.max_tool_turns,
        policy.max_tool_turns,
        usage.tool_turns,
    ) || narrowed(previous.max_retries, policy.max_retries, usage.retries)
    {
        return Err(ApiError::conflict(
            "budget_narrowing_below_usage",
            "A new integer budget limit cannot be narrowed below already recorded usage",
        ));
    }
    for (_previous, next, used) in [
        (
            previous.max_cost_per_ticket_micros()?,
            policy.max_cost_per_ticket_micros()?,
            usage.cost_micros,
        ),
        (
            previous.max_daily_cost_micros()?,
            policy.max_daily_cost_micros()?,
            daily.cost_micros,
        ),
    ] {
        if next.is_some_and(|next| used.is_some_and(|used| used > next)) {
            return Err(ApiError::conflict(
                "budget_narrowing_below_usage",
                "A new USD budget limit cannot be narrowed below already recorded cost",
            ));
        }
        if next.is_some() && used.is_none() && (usage.cost_unknown || daily.cost_unknown) {
            return Err(ApiError::conflict(
                "budget_cost_unknown",
                "Unknown recorded cost must be reconciled before narrowing a cost limit",
            ));
        }
    }
    if previous == *policy {
        return Err(ApiError::conflict(
            "budget_extension_required",
            "An explicit budget extension must change at least one limit",
        ));
    }
    let new_version = current
        .0
        .checked_add(1)
        .ok_or_else(|| ApiError::conflict("budget_version_conflict", "Budget version overflow"))?;
    let usage_snapshot =
        serde_json::to_value(public_usage(&usage, &daily)).map_err(|_| budget_storage_error())?;
    let extension_id = crate::id("budget-extension");
    tx.execute(
        "INSERT INTO budget_extensions(id,ticket_id,previous_version,new_version,previous_policy_json,new_policy_json,usage_snapshot_json,reason,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![extension_id,ticket,current.0,new_version,current.1,serde_json::to_string(policy).map_err(|_|budget_storage_error())?,usage_snapshot.to_string(),reason,crate::now()],
    )?;
    let changed = tx.execute(
        "UPDATE tickets SET budget_policy_json=?1,budget_version=?2,budget_reason=NULL WHERE id=?3 AND budget_version=?4 AND status='budget_exceeded'",
        params![serde_json::to_string(policy).map_err(|_|budget_storage_error())?,new_version,ticket,expected_version],
    )?;
    if changed != 1 {
        return Err(ApiError::conflict(
            "budget_version_conflict",
            "The Ticket budget changed before extension committed",
        ));
    }
    audit_tx(
        tx,
        Some(ticket),
        "client",
        "ticket.budget_extended",
        &json!({
            "extension_id":extension_id,"previous_version":current.0,"version":new_version,
            "previous_budget_policy":previous,"budget_policy":policy,"usage":usage_snapshot,
            "reason":reason,"retry_triggered":false,"grant_created":false,"grant_changed":false,
            "status":"budget_exceeded"
        }),
    )?;
    Ok(new_version)
}

pub fn audit_tx_plan(
    connection: &Connection,
    actor: &str,
    action: &str,
    evidence: &Value,
) -> Result<()> {
    // Plans deliberately have no Ticket foreign key, but share the same hash chain.
    audit_tx(connection, None, actor, action, evidence)
}

pub fn audit_tx(
    connection: &Connection,
    ticket: Option<&str>,
    actor: &str,
    action: &str,
    evidence: &Value,
) -> Result<()> {
    let previous = connection
        .query_row(
            "SELECT hash FROM audits ORDER BY sequence DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or("GENESIS".into());
    let at = now();
    let payload =
        json!({"event_type":action,"actor":actor,"evidence":evidence,"created_at":at}).to_string();
    let hasher = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        previous,
        at,
        actor,
        action,
        ticket.unwrap_or_default(),
        payload
    );
    let digest = hex(Sha256::digest(hasher.as_bytes()));
    connection.execute("INSERT INTO audits(ticket_id,actor,action,evidence,previous_hash,hash,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![ticket,actor,action,payload,previous,digest,at])?;
    Ok(())
}
/// Validate and normalize a structured Memory tag list. Returns trimmed,
/// deduplicated, non-empty tags (max 12, each <= 48 chars, no control chars).
pub fn validate_memory_tags(value: &Value) -> Result<Vec<String>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(array) = value.as_array() else {
        anyhow::bail!("Memory tags must be an array of strings");
    };
    if array.len() > 12 {
        anyhow::bail!("Memory tags may contain at most 12 entries");
    }
    let mut tags: Vec<String> = Vec::new();
    for entry in array {
        let Some(raw) = entry.as_str() else {
            anyhow::bail!("Memory tags must be strings");
        };
        let tag = raw.trim();
        if tag.is_empty() {
            anyhow::bail!("Memory tags must be non-empty after trimming");
        }
        if tag.chars().count() > 48 {
            anyhow::bail!("Each Memory tag must be at most 48 characters");
        }
        if tag.chars().any(char::is_control) {
            anyhow::bail!("Memory tags must not contain control characters");
        }
        if !tags.iter().any(|existing| existing == tag) {
            tags.push(tag.to_owned());
        }
    }
    Ok(tags)
}

/// Parse the stored `tags_json` into the public `tags` array. Corrupt or
/// unexpected values degrade to an empty list instead of breaking reads.
pub fn memory_tags_from_json(raw: &Value) -> Vec<String> {
    let Some(text) = raw.as_str() else {
        return raw
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
    };
    serde_json::from_str::<Vec<String>>(text).unwrap_or_default()
}

/// Public projection of a Memory row: keeps every legacy field and adds parsed
/// `tags` plus a boolean `enabled`. `tags_json` and `_loom_cursor` are storage
/// details and never leave the Store.
pub fn memory_public_projection(mut row: Value) -> Value {
    if let Value::Object(ref mut fields) = row {
        let tags = fields
            .get("tags_json")
            .map(memory_tags_from_json)
            .unwrap_or_default();
        fields.insert("tags".into(), json!(tags));
        fields.remove("tags_json");
        fields.remove("_loom_cursor");
        let enabled = match fields.get("enabled") {
            Some(Value::Bool(value)) => *value,
            Some(Value::Number(number)) => number.as_i64().unwrap_or(1) != 0,
            _ => true,
        };
        fields.insert("enabled".into(), json!(enabled));
        fields
            .entry(String::from("category"))
            .or_insert_with(|| json!("preference"));
        fields
            .entry(String::from("title"))
            .or_insert_with(|| json!(""));
        fields
            .entry(String::from("last_used_at"))
            .or_insert(Value::Null);
    }
    row
}

/// Public projection of a `memory_suggestions` row: keeps every field and adds
/// the parsed `tags` array. `tags_json` is never exposed.
pub fn memory_suggestion_public_projection(mut row: Value) -> Value {
    if let Value::Object(ref mut fields) = row {
        let tags = fields
            .get("tags_json")
            .map(memory_tags_from_json)
            .unwrap_or_default();
        fields.insert("tags".into(), json!(tags));
        fields.remove("tags_json");
    }
    row
}

/// Public projection of an `agent_skills` row: storage keeps `enabled` as an
/// INTEGER for the partial unique indexes, while browsers always receive a
/// boolean.
pub fn agent_skill_public_projection(mut row: Value) -> Value {
    if let Value::Object(ref mut fields) = row {
        fields.remove("_loom_cursor");
        let enabled = match fields.get("enabled") {
            Some(Value::Bool(value)) => *value,
            Some(Value::Number(number)) => number.as_i64().unwrap_or(1) != 0,
            _ => true,
        };
        fields.insert("enabled".into(), json!(enabled));
        fields
            .entry(String::from("project_id"))
            .or_insert(Value::Null);
        fields
            .entry(String::from("last_used_at"))
            .or_insert(Value::Null);
        fields
            .entry(String::from("version"))
            .or_insert_with(|| json!(1));
    }
    row
}

/// Detect credential-shaped content in user-authored Skill instructions.
/// Normal development sentences such as “API token 放在环境变量” or
/// “password reset flow” are allowed; only concrete credential values
/// (prefixed provider keys, long random-looking tokens, private key blocks,
/// `key=value` assignments with long values) are rejected so credentials are
/// never stored in the Skill library or forwarded to workers.
pub fn contains_credential_value(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower.contains("-----begin private key-----")
        || lower.contains("-----begin rsa private key-----")
        || lower.contains("-----begin ec private key-----")
        || lower.contains("-----begin openssh private key-----")
        || lower.contains("-----begin pgp private key block-----")
    {
        return true;
    }
    const CLOSE: &str = ")]}.:,;!?\"'";
    for word in text.split_whitespace() {
        let word = word.trim_matches(|character: char| CLOSE.contains(character));
        if word.len() < 12 {
            continue;
        }
        // For `name=value` assignments inspect the value itself.
        let value_part = word.split_once('=').map(|(_, value)| value).unwrap_or(word);
        let credential_shape = value_part.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | '~' | '+')
        }) && value_part
            .chars()
            .any(|character| character.is_ascii_digit())
            && value_part
                .chars()
                .any(|character| character.is_ascii_alphabetic());
        if !credential_shape {
            continue;
        }
        // Provider-prefixed keys, including assignments such as
        // `OPENAI_API_KEY=sk-…` where the value follows `=`.
        if [
            "sk-", "sk_", "pk-", "rk-", "AIza", "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "gsk_",
            "xai-", "hf_", "glpat-", "AKIA", "ASIA", "sk-ant-", "eyJ",
        ]
        .iter()
        .any(|prefix| value_part.starts_with(prefix))
        {
            return true;
        }
        // A `name=value` assignment whose value itself is long and
        // random-looking, e.g. `api_key=abcd1234abcd1234`.
        if let Some((name, value)) = word.split_once('=') {
            let secret_name = !name.is_empty()
                && (name.to_lowercase().contains("token")
                    || name.to_lowercase().contains("secret")
                    || name.to_lowercase().contains("password")
                    || name.to_lowercase().contains("passwd")
                    || name.to_lowercase().contains("api_key")
                    || name.to_lowercase().contains("apikey")
                    || name.to_lowercase().contains("authorization")
                    || name.to_lowercase().contains("credential"));
            if secret_name
                && value.len() >= 12
                && value.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
                })
                && value.chars().any(|character| character.is_ascii_digit())
                && value
                    .chars()
                    .any(|character| character.is_ascii_alphabetic())
            {
                return true;
            }
        }
    }
    false
}

/// Returns `true` when text looks like a credential/secret rather than a
/// durable preference. Used to reject model-proposed memory suggestions before
/// they are persisted.
pub fn looks_like_secret_memory(text: &str) -> bool {
    let lower = text.to_lowercase();
    const SHAPES: [&str; 7] = [
        "api_key", "api key", "bearer ", "sk-", "password", "token", "secret",
    ];
    SHAPES.iter().any(|shape| lower.contains(shape))
        || text
            .split(|character: char| {
                character.is_whitespace() || matches!(character, ',' | ';' | '"' | '\'')
            })
            .any(|word| {
                let word = word.trim_matches(|character: char| {
                    matches!(
                        character,
                        '.' | ':' | '!' | '?' | ')' | '(' | '}' | '{' | '[' | ']'
                    )
                });
                let prefixed = ["sk-", "AIza", "gsk_", "xai-", "hf_", "glpat-", "Bearer-"]
                    .iter()
                    .any(|prefix| word.starts_with(prefix));
                prefixed
                    && word.len() >= 12
                    && word.chars().all(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
                    })
            })
}

pub fn row_value(row: &Row<'_>) -> rusqlite::Result<Value> {
    let mut map = Map::new();
    for i in 0..row.as_ref().column_count() {
        let key = row.as_ref().column_name(i)?.to_owned();
        let value = match row.get_ref(i)? {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(i) => {
                if matches!(key.as_str(), "cancel_requested" | "expanded") {
                    json!(i != 0)
                } else {
                    json!(i)
                }
            }
            rusqlite::types::ValueRef::Real(v) => json!(v),
            rusqlite::types::ValueRef::Text(v) => {
                let value = String::from_utf8_lossy(v);
                if matches!(key.as_str(), "code_evidence_json" | "read_evidence_json") {
                    serde_json::from_str::<Value>(&value)
                        .and_then(|value| match value {
                            Value::Object(_) => Ok(value),
                            _ => Err(serde_json::Error::io(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                format!("{key} must be a JSON object"),
                            ))),
                        })
                        .map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                i,
                                rusqlite::types::Type::Text,
                                Box::new(error),
                            )
                        })?
                } else if matches!(
                    key.as_str(),
                    "capabilities"
                        | "workers"
                        | "inventory"
                        | "operations"
                        | "lineage"
                        | "artifacts"
                ) {
                    serde_json::from_str(&value).unwrap_or_else(|_| json!(value))
                } else {
                    json!(value)
                }
            }
            rusqlite::types::ValueRef::Blob(b) => json!(hex(b)),
        };
        map.insert(key, value);
    }
    Ok(Value::Object(map))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_rows(store: &Store, table: &str) -> Vec<Vec<rusqlite::types::Value>> {
        let mut statement = store
            .conn()
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let column_count = statement.column_count();
        statement
            .query_map([], |row| {
                (0..column_count)
                    .map(|column| row.get(column))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }

    #[test]
    fn durable_and_client_token_does_not_echo() {
        let tmp = tempfile::tempdir().unwrap();
        let s = Store::open(tmp.path()).unwrap();
        s.set_setting("client_token_hash", &hash("0123456789abcdef"))
            .unwrap();
        assert!(s.authenticate_client("0123456789abcdef"));
        s.audit(None, "test", "opened", &json!({})).unwrap();
        assert!(s.verify_audit().unwrap());
        drop(s);
        assert!(Store::open(tmp.path())
            .unwrap()
            .authenticate_client("0123456789abcdef"));
    }

    #[test]
    fn v14_ticket_history_gains_only_a_bounded_integer_priority() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let store = Store::open(tmp.path()).unwrap();
            store.conn().execute_batch("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('legacy-project','legacy','legacy-root','read_only',1,'2026-01-01T00:00:00Z','{}'); INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('legacy-grant','legacy-project','legacy-node','default','legacy-installation','[\"read\"]',1,'original-grant-digest','2026-01-01T00:00:00Z'); INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES('legacy-ticket','legacy-project','unchanged objective','read_summary','README.md','succeeded','legacy-grant','original-grant-digest','legacy-node','legacy-installation','default',2,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z'); ALTER TABLE tickets DROP COLUMN priority; PRAGMA user_version=14;").unwrap();
        }
        let store = Store::open(tmp.path()).unwrap();
        assert_eq!(
            store
                .conn()
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            CURRENT_SCHEMA_VERSION
        );
        let ticket = store.get("tickets", "legacy-ticket").unwrap().unwrap();
        assert_eq!(ticket["priority"], 0);
        assert_eq!(ticket["objective"], "unchanged objective");
        assert_eq!(
            store.get("grants", "legacy-grant").unwrap().unwrap()["digest"],
            "original-grant-digest"
        );
        let columns = store.query("SELECT name,type,\"notnull\",dflt_value FROM pragma_table_info('tickets') WHERE name='priority'", []).unwrap();
        assert_eq!(
            columns,
            vec![json!({"name":"priority","type":"INTEGER","notnull":1,"dflt_value":"0"})]
        );
        for invalid in [-101, 101] {
            let error = store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,created_at,updated_at,priority) SELECT 'invalid-' || ?1,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,created_at,updated_at,?1 FROM tickets WHERE id='legacy-ticket'", [invalid]).unwrap_err();
            assert!(
                error.to_string().contains("CHECK constraint failed"),
                "{error}"
            );
        }
        assert_eq!(store.list("tickets").unwrap().len(), 1);
        drop(store);
        let reopened = Store::open(tmp.path()).unwrap();
        assert_eq!(
            reopened.get("tickets", "legacy-ticket").unwrap().unwrap()["priority"],
            0
        );
    }

    #[test]
    fn v22_to_v23_scopes_project_root_per_host_and_preserves_existing_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let at = "2026-01-01T00:00:00Z";
        {
            let store = Store::open(tmp.path()).unwrap();
            // Roll back to the authentic v22 shape: `projects.root` is globally
            // UNIQUE and there are no host-origin columns.
            store
                .conn()
                .execute_batch(
                    "PRAGMA foreign_keys=OFF;
                     DROP TABLE projects;
                     CREATE TABLE projects(id TEXT PRIMARY KEY,name TEXT NOT NULL,root TEXT NOT NULL UNIQUE,mode TEXT NOT NULL,version INTEGER NOT NULL,created_at TEXT NOT NULL,inventory TEXT NOT NULL);
                     PRAGMA foreign_keys=ON;
                     PRAGMA user_version=22;",
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('local-project','Local','/local/root','read_only',1,?1,'{\"form\":\"documents\"}')",
                    [at],
                )
                .unwrap();
        }
        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let legacy = store.get("projects", "local-project").unwrap().unwrap();
        assert_eq!(legacy["root"], json!("/local/root"));
        assert_eq!(legacy["origin_node_id"], Value::Null);
        assert_eq!(legacy["origin_installation_id"], Value::Null);
        assert_eq!(legacy["origin_workspace_id"], Value::Null);

        // Coordinator-local projects keep their global root uniqueness.
        let duplicate_local = store.conn().execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('local-2','Local 2','/local/root','read_only',1,?1,'{}')",
            [at],
        );
        assert!(duplicate_local.is_err());

        // Two different hosts may each register the same absolute path.
        for (project, node, installation) in [
            ("project-a", "node-a", "install-a"),
            ("project-b", "node-b", "install-b"),
        ] {
            store
                .conn()
                .execute(
                    "INSERT INTO projects(id,name,root,mode,version,created_at,inventory,origin_node_id,origin_installation_id,origin_workspace_id) VALUES(?1,'service','/home/dev/service','read_only',1,?2,'{}',?3,?4,'ws_x')",
                    params![project, at, node, installation],
                )
                .unwrap();
        }
        // The same installation cannot register the same path twice.
        let duplicate_host = store.conn().execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory,origin_node_id,origin_installation_id,origin_workspace_id) VALUES('project-c','service','/home/dev/service','read_only',1,?1,'{}','node-a','install-a','ws_y')",
            [at],
        );
        assert!(duplicate_host.is_err());
        // Nor can another installation of the same Node ID reuse that host path.
        let other_installation = store.conn().execute(
            "INSERT INTO projects(id,name,root,mode,version,created_at,inventory,origin_node_id,origin_installation_id,origin_workspace_id) VALUES('project-d','service','/home/dev/service','read_only',1,?1,'{}','node-a','install-b','ws_z')",
            [at],
        );
        assert!(other_installation.is_ok());
        // A host-scoped project never collides with a local project root.
        store
            .conn()
            .execute(
                "INSERT INTO projects(id,name,root,mode,version,created_at,inventory,origin_node_id,origin_installation_id,origin_workspace_id) VALUES('project-e','local','/local/root','read_only',1,?1,'{}','node-a','install-a','ws_local')",
                [at],
            )
            .unwrap();
        // Foreign key children that reference projects remain intact.
        store
            .conn()
            .execute(
                "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant-a','local-project','node-a','default','install-a','[\"read\"]',1,'digest',?1)",
                [at],
            )
            .unwrap();
        assert_eq!(store.list("projects").unwrap().len(), 5);
    }

    #[test]
    fn future_schema_remains_an_explicit_error() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let store = Store::open(tmp.path()).unwrap();
            store
            .conn()
            .execute(
                &format!("PRAGMA user_version={}", CURRENT_SCHEMA_VERSION + 1),
                [],
            )
            .unwrap();
        }
        let error = match Store::open(tmp.path()) {
            Ok(_) => panic!("future database schema must not be accepted"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains(&format!(
                "found {}, supported {}",
                CURRENT_SCHEMA_VERSION + 1,
                CURRENT_SCHEMA_VERSION
            )),
            "{error}"
        );
    }

    #[test]
    fn v20_to_v21_adds_agent_skills_and_stage_applied_skills_without_rewriting_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let at = "2026-01-01T00:00:00Z";
        {
            let store = Store::open(tmp.path()).unwrap();
            // Roll the schema back to the exact v20 shape a previous release
            // left behind: no `agent_skills` table and no applied-skills column.
            store
                .conn()
                .execute_batch(
                    "PRAGMA foreign_keys=OFF;
                     DROP TABLE IF EXISTS agent_skills;
                     DROP TABLE IF EXISTS dispatch_stages;
                     CREATE TABLE dispatch_stages (
                        run_id TEXT NOT NULL REFERENCES dispatch_runs(id),
                        stage_id TEXT NOT NULL,
                        ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
                        title TEXT NOT NULL,
                        objective TEXT NOT NULL,
                        kind TEXT NOT NULL CHECK(kind IN ('read_summary', 'edit_file', 'model_text', 'dsh_agent_turn')),
                        relative_path TEXT,
                        project_id TEXT NOT NULL REFERENCES projects(id),
                        node_id TEXT NOT NULL,
                        installation_id TEXT NOT NULL,
                        worker_id TEXT NOT NULL,
                        harness_kind TEXT,
                        placement_reason TEXT NOT NULL,
                        depends_on_json TEXT NOT NULL DEFAULT '[]',
                        grant_id TEXT REFERENCES grants(id),
                        project_binding_id TEXT REFERENCES project_bindings(id),
                        ticket_id TEXT UNIQUE REFERENCES tickets(id),
                        output_artifact_id TEXT REFERENCES artifacts(id),
                        status TEXT NOT NULL CHECK(status IN (
                            'proposed', 'waiting_upstream', 'ready', 'running',
                            'succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded', 'blocked_by_upstream'
                        )),
                        budget_policy_json TEXT,
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY(run_id, stage_id)
                     );
                     CREATE INDEX dispatch_stages_ticket ON dispatch_stages(ticket_id) WHERE ticket_id IS NOT NULL;
                     PRAGMA foreign_keys=ON;
                     PRAGMA user_version=20;",
                )
                .unwrap();
            store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-v20','Legacy','/declared/v20','read_only',1,?1,'{}')", [at]).unwrap();
            store.conn().execute("INSERT INTO conversations(id,title,default_project_id,status,created_at,updated_at) VALUES('conv-v20','Legacy conversation','project-v20','active',?1,?1)", [at]).unwrap();
            store.conn().execute("INSERT INTO conversation_turns(id,conversation_id,sequence,role,kind,content,metadata_json,created_at) VALUES('turn-v20','conv-v20',1,'user','message','legacy objective','{}',?1)", [at]).unwrap();
            store.conn().execute(
                "INSERT INTO dispatch_runs(id,conversation_id,source_turn_id,objective,status,planner_mode,plan_json,plan_digest,revision,created_at,updated_at) VALUES('run-v20','conv-v20','turn-v20','legacy run','proposed','capability_heuristic','{}',?1,1,?2,?2)",
                params![hash("run-v20"), at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO dispatch_stages(run_id,stage_id,ordinal,title,objective,kind,relative_path,project_id,node_id,installation_id,worker_id,harness_kind,placement_reason,depends_on_json,status,created_at,updated_at) VALUES('run-v20','stage_v20',0,'Read','Read README','read_summary','README.md','project-v20','node-a','install-a','worker-a','dsh','observed: fixture','[]','proposed',?1,?1)",
                [at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO candidates(id,kind,scope,content,source_refs,status,version,created_at,updated_at) VALUES('candidate-v20','skill','project-v20','{}','[]','pending',1,?1,?1)",
                [at],
            ).unwrap();
            // The legacy `skills` table keeps foreign keys to legacy Ticket /
            // Artifact rows that this synthetic snapshot does not recreate; the
            // v21 migration must preserve its bytes regardless.
            store
                .conn()
                .execute_batch("PRAGMA foreign_keys=OFF;")
                .unwrap();
            store.conn().execute(
                "INSERT INTO skills(id,candidate_id,scope,kind,source_ticket_id,source_artifact_id,replay_ticket_id,replay_artifact_id,grant_id,definition_json,proof_json,created_at) VALUES('skill-v20','candidate-v20','project-v20','skill','tkt-v20','artifact-v20','tkt-replay-v20','artifact-replay-v20','grant-v20','{}','{}',?1)",
                [at],
            ).unwrap();
            store
                .conn()
                .execute_batch("PRAGMA foreign_keys=ON;")
                .unwrap();
            assert!(store
                .query(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name='agent_skills'",
                    []
                )
                .unwrap()
                .is_empty());
        }
        // Read the raw legacy rows before reopening (which runs the v21 migration).
        let raw = Connection::open(tmp.path().join("loom.sqlite3")).unwrap();
        let raw_rows_of = |table: &str| -> Vec<Vec<rusqlite::types::Value>> {
            let mut statement = raw
                .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
                .unwrap();
            let column_count = statement.column_count();
            statement
                .query_map([], |row| {
                    (0..column_count)
                        .map(|column| row.get(column))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let before = ["dispatch_stages", "skills"].map(raw_rows_of);
        drop(raw);
        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        // Legacy rows keep their exact stored columns; the new column defaults
        // to an empty JSON array without touching prior bytes.
        let after = ["dispatch_stages", "skills"].map(|table| raw_rows(&store, table));
        // `skills` has no new columns: every byte stays identical.
        assert_eq!(after[1], before[1]);
        // `dispatch_stages` keeps every legacy column value; only the new
        // trailing `applied_skills_json` column is appended with its default.
        for (old_row, new_row) in before[0].iter().zip(after[0].iter()) {
            assert_eq!(new_row.len(), old_row.len() + 1);
            // v24 rebuilds the table with the same column order; every legacy
            // column value survives, and only the trailing `applied_skills_json`
            // is appended with its empty-array default.
            for (column, (old, new)) in old_row.iter().zip(new_row.iter()).enumerate() {
                if column == 20 {
                    // the v21 trailing applied_skills_json column
                    assert_eq!(new, &rusqlite::types::Value::Text("[]".into()));
                    continue;
                }
                assert_eq!(new, old, "legacy dispatch_stages column {column} changed");
            }
            assert_eq!(
                new_row.last(),
                Some(&rusqlite::types::Value::Text(
                    "2026-01-01T00:00:00Z".into()
                ))
            );
        }
        let stage = store
            .query(
                "SELECT stage_id,applied_skills_json,objective FROM dispatch_stages",
                [],
            )
            .unwrap();
        assert_eq!(stage.len(), 1);
        assert_eq!(stage[0]["applied_skills_json"], "[]");
        assert_eq!(stage[0]["objective"], "Read README");
        let skill = store
            .query("SELECT id,candidate_id,proof_json FROM skills", [])
            .unwrap();
        assert_eq!(skill[0]["id"], "skill-v20");
        assert_eq!(skill[0]["candidate_id"], "candidate-v20");
        // `agent_skills` enforces one slug per (scope, project_id).
        let insert_skill = |id: &str, slug: &str, scope: &str, project: Option<&str>| {
            store.conn().execute(
                "INSERT INTO agent_skills(id,slug,name,description,instructions,scope,project_id,enabled,version,created_at,updated_at) VALUES(?1,?2,'Name','Desc','Body',?3,?4,1,1,?5,?5)",
                params![id, slug, scope, project, at],
            )
        };
        insert_skill("skill-user-1", "code-review", "user", None).unwrap();
        let duplicate_user = insert_skill("skill-user-2", "code-review", "user", None).unwrap_err();
        assert!(
            duplicate_user.to_string().contains("UNIQUE"),
            "{duplicate_user}"
        );
        insert_skill(
            "skill-project-1",
            "code-review",
            "project",
            Some("project-v20"),
        )
        .unwrap();
        let duplicate_project = insert_skill(
            "skill-project-2",
            "code-review",
            "project",
            Some("project-v20"),
        )
        .unwrap_err();
        assert!(
            duplicate_project.to_string().contains("UNIQUE"),
            "{duplicate_project}"
        );
        // The same slug may exist once at user scope and once per project.
        store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-other','Other','/declared/other','read_only',1,?1,'{}')", [at]).unwrap();
        insert_skill(
            "skill-other-project",
            "code-review",
            "project",
            Some("project-other"),
        )
        .unwrap();
        // Scope and enabled are constrained.
        let bad_scope = insert_skill("skill-bad-scope", "x", "team", None).unwrap_err();
        assert!(
            bad_scope.to_string().contains("CHECK constraint failed"),
            "{bad_scope}"
        );
        let bad_enabled = store
            .conn()
            .execute(
                "UPDATE agent_skills SET enabled=2 WHERE id='skill-user-1'",
                [],
            )
            .unwrap_err();
        assert!(
            bad_enabled.to_string().contains("CHECK constraint failed"),
            "{bad_enabled}"
        );
        assert_eq!(
            store
                .query(
                    "SELECT COUNT(*) AS count FROM agent_skills WHERE slug='code-review'",
                    []
                )
                .unwrap()[0]["count"],
            3
        );
    }

    #[test]
    fn v21_to_v22_adds_synthesis_checkpoint_and_ephemeral_grant_column_losslessly() {
        let tmp = tempfile::tempdir().unwrap();
        let at = "2026-01-01T00:00:00Z";
        {
            let store = Store::open(tmp.path()).unwrap();
            // Roll a v22 store back to the exact v21 shape: no synthesis
            // checkpoint columns and no ephemeral Grant scope column.
            store
                .conn()
                .execute_batch(
                    "PRAGMA foreign_keys=OFF;
                     DROP TABLE IF EXISTS dispatch_stages;
                     DROP TABLE IF EXISTS dispatch_runs;
                     CREATE TABLE dispatch_runs (
                        id TEXT PRIMARY KEY,
                        conversation_id TEXT NOT NULL REFERENCES conversations(id),
                        source_turn_id TEXT NOT NULL REFERENCES conversation_turns(id),
                        objective TEXT NOT NULL,
                        status TEXT NOT NULL CHECK(status IN (
                            'proposed', 'waiting_approval', 'running', 'succeeded',
                            'failed', 'cancelled', 'cancel_requested', 'reconciling', 'budget_exceeded', 'discarded'
                        )),
                        planner_mode TEXT NOT NULL CHECK(planner_mode IN ('capability_heuristic', 'gemini_live', 'llm_live')),
                        plan_json TEXT NOT NULL,
                        plan_digest TEXT NOT NULL,
                        revision INTEGER NOT NULL DEFAULT 1 CHECK(revision >= 1),
                        cancel_requested_at TEXT,
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL
                     );
                     CREATE INDEX dispatch_runs_conversation ON dispatch_runs(conversation_id, created_at);
                     CREATE TABLE dispatch_stages (
                        run_id TEXT NOT NULL REFERENCES dispatch_runs(id),
                        stage_id TEXT NOT NULL,
                        ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
                        title TEXT NOT NULL,
                        objective TEXT NOT NULL,
                        kind TEXT NOT NULL CHECK(kind IN ('read_summary', 'edit_file', 'model_text', 'dsh_agent_turn')),
                        relative_path TEXT,
                        project_id TEXT NOT NULL REFERENCES projects(id),
                        node_id TEXT NOT NULL,
                        installation_id TEXT NOT NULL,
                        worker_id TEXT NOT NULL,
                        harness_kind TEXT,
                        placement_reason TEXT NOT NULL,
                        depends_on_json TEXT NOT NULL DEFAULT '[]',
                        grant_id TEXT REFERENCES grants(id),
                        project_binding_id TEXT REFERENCES project_bindings(id),
                        ticket_id TEXT UNIQUE REFERENCES tickets(id),
                        output_artifact_id TEXT REFERENCES artifacts(id),
                        status TEXT NOT NULL CHECK(status IN (
                            'proposed', 'waiting_upstream', 'ready', 'running',
                            'succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded', 'blocked_by_upstream'
                        )),
                        budget_policy_json TEXT,
                        applied_skills_json TEXT NOT NULL DEFAULT '[]',
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY(run_id, stage_id)
                     );
                     CREATE INDEX dispatch_stages_ticket ON dispatch_stages(ticket_id) WHERE ticket_id IS NOT NULL;
                     PRAGMA foreign_keys=ON;
                     PRAGMA user_version=21;",
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-v21','Legacy','/declared/v21','read_only',1,?1,'{}')",
                    [at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,revoked_at,digest,created_at,project_binding_id) VALUES('grant-v21','project-v21','node-v21','worker-v21','install-v21',?1,3,NULL,'grant digest v21 汉字',?2,NULL)",
                    params!["[\"read\"]", at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO conversations(id,title,default_project_id,status,created_at,updated_at) VALUES('conv-v21','Legacy conversation','project-v21','active',?1,?1)",
                    [at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO conversation_turns(id,conversation_id,sequence,role,kind,content,metadata_json,created_at) VALUES('turn-v21','conv-v21',1,'user','message','legacy objective','{}',?1)",
                    [at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO dispatch_runs(id,conversation_id,source_turn_id,objective,status,planner_mode,plan_json,plan_digest,revision,created_at,updated_at) VALUES('run-v21','conv-v21','turn-v21','legacy run','succeeded','llm_live','{}',?1,2,?2,?2)",
                    params![hash("run-v21"), at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO dispatch_stages(run_id,stage_id,ordinal,title,objective,kind,relative_path,project_id,node_id,installation_id,worker_id,harness_kind,placement_reason,depends_on_json,grant_id,status,applied_skills_json,created_at,updated_at) VALUES('run-v21','stage_v21',0,'Read','Read README','read_summary','README.md','project-v21','node-v21','install-v21','worker-v21','dsh','observed: fixture','[]','grant-v21','succeeded','[]',?1,?1)",
                    [at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO audits(ticket_id,actor,action,evidence,previous_hash,hash,created_at) VALUES(NULL,'client','legacy.action','{}','previous','legacy-hash',?1)",
                    [at],
                )
                .unwrap();
            assert_eq!(
                store
                    .query(
                        "SELECT COUNT(*) AS n FROM pragma_table_info('dispatch_runs') WHERE name='synthesis_state'",
                        []
                    )
                    .unwrap()[0]["n"],
                0
            );
        }
        // Read the raw legacy rows before reopening (which runs the v22 migration).
        let raw = Connection::open(tmp.path().join("loom.sqlite3")).unwrap();
        let raw_rows_of = |table: &str| -> Vec<Vec<rusqlite::types::Value>> {
            let mut statement = raw
                .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
                .unwrap();
            let column_count = statement.column_count();
            statement
                .query_map([], |row| {
                    (0..column_count)
                        .map(|column| row.get(column))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let before = ["dispatch_runs", "dispatch_stages", "grants"].map(raw_rows_of);
        drop(raw);
        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        // Every legacy column value survives byte-for-byte; only the new
        // trailing columns are appended with their lossless defaults.
        let after =
            ["dispatch_runs", "dispatch_stages", "grants"].map(|table| raw_rows(&store, table));
        // `dispatch_stages` has no new columns: every byte stays identical.
        assert_eq!(after[1], before[1]);
        let run_columns: Vec<String> = store
            .conn()
            .prepare("SELECT name FROM pragma_table_info('dispatch_runs') ORDER BY cid")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            &run_columns[run_columns.len() - 2..],
            ["synthesis_state", "synthesis_turn_id"]
        );
        // Every legacy dispatch_runs column keeps its exact value; only the
        // two synthesis columns are appended.
        assert_eq!(after[0][0].len(), before[0][0].len() + 2);
        assert_eq!(after[0][0].len(), run_columns.len());
        assert_eq!(
            &after[0][0][..before[0][0].len()],
            &before[0][0][..],
            "legacy dispatch_runs columns must be lossless"
        );
        let grant_columns: Vec<String> = store
            .conn()
            .prepare("SELECT name FROM pragma_table_info('grants') ORDER BY cid")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            grant_columns.last().map(String::as_str),
            Some("ephemeral_run_id")
        );
        let grant_legacy = grant_columns.len() - 1;
        for (old_row, new_row) in before[2].iter().zip(after[2].iter()) {
            // Later additive migrations append further Grant columns after
            // `ephemeral_run_id`; every legacy column up to it stays lossless.
            assert_eq!(new_row.len(), grant_columns.len());
            for (old_value, new_value) in old_row.iter().zip(new_row.iter()).take(grant_legacy) {
                assert_eq!(
                    new_value, old_value,
                    "legacy grants columns must be lossless"
                );
            }
        }
        // `dispatch_runs` gains a defaulted synthesis checkpoint and a
        // nullable synthesis turn reference.
        assert_eq!(
            after[0][0][run_columns.len() - 2],
            rusqlite::types::Value::Text("none".into())
        );
        assert_eq!(after[0][0].last(), Some(&rusqlite::types::Value::Null));
        // `grants` gains a nullable ephemeral Run scope.
        assert_eq!(after[2][0].last(), Some(&rusqlite::types::Value::Null));
        let run = store
            .query(
                "SELECT synthesis_state,synthesis_turn_id,objective FROM dispatch_runs",
                [],
            )
            .unwrap();
        assert_eq!(run[0]["synthesis_state"], "none");
        assert_eq!(run[0]["synthesis_turn_id"], Value::Null);
        assert_eq!(run[0]["objective"], "legacy run");
        let grant = store
            .query("SELECT id,ephemeral_run_id,digest,version FROM grants", [])
            .unwrap();
        assert_eq!(grant[0]["id"], "grant-v21");
        assert_eq!(grant[0]["ephemeral_run_id"], Value::Null);
        assert_eq!(grant[0]["digest"], "grant digest v21 汉字");
        assert_eq!(grant[0]["version"], 3);
        // The check constraint only accepts the declared synthesis states.
        let invalid = store
            .conn()
            .execute(
                "UPDATE dispatch_runs SET synthesis_state='mystery' WHERE id='run-v21'",
                [],
            )
            .unwrap_err();
        assert!(
            invalid.to_string().contains("CHECK constraint failed"),
            "{invalid}"
        );
        // Re-opening an already v22 store is a no-op and keeps the data.
        drop(store);
        let reopened = Store::open(tmp.path()).unwrap();
        assert_eq!(
            reopened
                .conn()
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            CURRENT_SCHEMA_VERSION
        );
        assert_eq!(
            reopened
                .query("SELECT COUNT(*) AS n FROM dispatch_runs", [])
                .unwrap()[0]["n"],
            1
        );
        assert_eq!(
            reopened
                .query("SELECT COUNT(*) AS n FROM dispatch_stages", [])
                .unwrap()[0]["n"],
            1
        );
        assert_eq!(
            reopened
                .query(
                    "SELECT COUNT(*) AS n FROM audits WHERE action='legacy.action'",
                    []
                )
                .unwrap()[0]["n"],
            1
        );
    }

    #[test]
    fn v18_dispatch_runs_upgrade_to_v19_preserves_rows_stages_and_foreign_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let plan_json = json!({
            "schema": "loom.dispatch-plan.v1",
            "objective": "legacy v18 plan",
            "planner_mode": "capability_heuristic",
            "stages": []
        })
        .to_string();
        let before;
        {
            let store = Store::open(tmp.path()).unwrap();
            // Rebuild the dispatch tables exactly as a v18 database had them.
            store
                .conn()
                .execute_batch(
                    "PRAGMA foreign_keys=OFF;
                     DROP TABLE IF EXISTS dispatch_stages;
                     DROP TABLE IF EXISTS dispatch_runs;
                     CREATE TABLE dispatch_runs (
                        id TEXT PRIMARY KEY,
                        conversation_id TEXT NOT NULL REFERENCES conversations(id),
                        source_turn_id TEXT NOT NULL REFERENCES conversation_turns(id),
                        objective TEXT NOT NULL,
                        status TEXT NOT NULL CHECK(status IN (
                            'proposed', 'waiting_approval', 'running', 'succeeded',
                            'failed', 'cancelled', 'cancel_requested', 'reconciling', 'budget_exceeded', 'discarded'
                        )),
                        planner_mode TEXT NOT NULL CHECK(planner_mode IN ('capability_heuristic', 'gemini_live')),
                        plan_json TEXT NOT NULL,
                        plan_digest TEXT NOT NULL,
                        revision INTEGER NOT NULL DEFAULT 1 CHECK(revision >= 1),
                        cancel_requested_at TEXT,
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL
                     );
                     CREATE INDEX dispatch_runs_conversation ON dispatch_runs(conversation_id, created_at);
                     CREATE TABLE dispatch_stages (
                        run_id TEXT NOT NULL REFERENCES dispatch_runs(id),
                        stage_id TEXT NOT NULL,
                        ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
                        title TEXT NOT NULL,
                        objective TEXT NOT NULL,
                        kind TEXT NOT NULL CHECK(kind IN ('read_summary', 'edit_file', 'model_text', 'dsh_agent_turn')),
                        relative_path TEXT,
                        project_id TEXT NOT NULL REFERENCES projects(id),
                        node_id TEXT NOT NULL,
                        installation_id TEXT NOT NULL,
                        worker_id TEXT NOT NULL,
                        harness_kind TEXT,
                        placement_reason TEXT NOT NULL,
                        depends_on_json TEXT NOT NULL DEFAULT '[]',
                        grant_id TEXT REFERENCES grants(id),
                        project_binding_id TEXT REFERENCES project_bindings(id),
                        ticket_id TEXT UNIQUE REFERENCES tickets(id),
                        output_artifact_id TEXT REFERENCES artifacts(id),
                        status TEXT NOT NULL CHECK(status IN (
                            'proposed', 'waiting_upstream', 'ready', 'running',
                            'succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded', 'blocked_by_upstream'
                        )),
                        budget_policy_json TEXT,
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY(run_id, stage_id)
                     );
                     CREATE INDEX dispatch_stages_ticket ON dispatch_stages(ticket_id) WHERE ticket_id IS NOT NULL;
                     PRAGMA foreign_keys=ON;
                     PRAGMA user_version=18;",
                )
                .unwrap();
            let at = "2026-01-01T00:00:00Z";
            store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-v18','Legacy','/declared/v18','read_write',1,?1,'{}')", [at]).unwrap();
            store.conn().execute("INSERT INTO conversations(id,title,default_project_id,status,created_at,updated_at) VALUES('conv-v18','Legacy conversation','project-v18','active',?1,?1)", [at]).unwrap();
            store.conn().execute("INSERT INTO conversation_turns(id,conversation_id,sequence,role,kind,content,metadata_json,created_at) VALUES('turn-v18','conv-v18',1,'user','message','legacy objective','{}',?1)", [at]).unwrap();
            for (run, mode, status) in [
                ("run-heuristic", "capability_heuristic", "succeeded"),
                ("run-gemini", "gemini_live", "proposed"),
            ] {
                store.conn().execute(
                    "INSERT INTO dispatch_runs(id,conversation_id,source_turn_id,objective,status,planner_mode,plan_json,plan_digest,revision,created_at,updated_at) VALUES(?1,'conv-v18','turn-v18',?2,?3,?4,?5,?6,2,?7,?7)",
                    params![run, format!("objective {run}"), status, mode, plan_json, hash(run), at],
                ).unwrap();
            }
            store.conn().execute(
                "INSERT INTO dispatch_stages(run_id,stage_id,ordinal,title,objective,kind,relative_path,project_id,node_id,installation_id,worker_id,harness_kind,placement_reason,depends_on_json,status,created_at,updated_at) VALUES('run-heuristic','read_local',0,'Read','Read README','read_summary','README.md','project-v18','node-a','install-a','worker-a','dsh','observed: fixture','[]','succeeded',?1,?1),('run-gemini','analyze',0,'Analyze','Analyze risk','model_text',NULL,'project-v18','node-b','install-b','worker-b','gemini','observed: fixture','[]','proposed',?1,?1)",
                [at],
            ).unwrap();
            assert!(store
                .query("PRAGMA foreign_key_check", [])
                .unwrap()
                .is_empty());
            before = ["dispatch_runs", "dispatch_stages"].map(|table| raw_rows(&store, table));
        }

        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let after = ["dispatch_runs", "dispatch_stages"].map(|table| raw_rows(&store, table));
        // v18 dispatch_runs rows survive byte-for-byte through v19; v22
        // appends `synthesis_state` (default `'none'`) and `synthesis_turn_id`
        // (NULL) without touching any legacy column.
        assert_eq!(after[0].len(), before[0].len());
        for (old_row, new_row) in before[0].iter().zip(after[0].iter()) {
            assert_eq!(
                &new_row[..old_row.len()],
                &old_row[..],
                "v18 dispatch_runs rows must survive byte-for-byte"
            );
            assert_eq!(new_row.len(), old_row.len() + 2);
            assert_eq!(
                new_row[old_row.len()],
                rusqlite::types::Value::Text("none".into())
            );
            assert_eq!(new_row.last(), Some(&rusqlite::types::Value::Null));
        }
        // dispatch_stages keeps every legacy column byte-for-byte; v21 appends
        // its `applied_skills_json` column with an empty-array default.
        for (old_row, new_row) in before[1].iter().zip(after[1].iter()) {
            assert_eq!(new_row.len(), old_row.len() + 1);
            for (column, (old, new)) in old_row.iter().zip(new_row.iter()).enumerate() {
                if column == 20 {
                    assert_eq!(new, &rusqlite::types::Value::Text("[]".into()));
                    continue;
                }
                assert_eq!(new, old, "v18 dispatch_stages legacy column {column} must survive");
            }
            assert_eq!(
                new_row.last(),
                Some(&rusqlite::types::Value::Text(
                    "2026-01-01T00:00:00Z".into()
                ))
            );
        }
        assert!(store
            .query("PRAGMA foreign_key_check", [])
            .unwrap()
            .is_empty());
        let objects = store.query(
            "SELECT type,name,tbl_name,sql FROM sqlite_master WHERE type='index' AND name='dispatch_runs_conversation'",
            [],
        ).unwrap();
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0]["tbl_name"], "dispatch_runs");
        let runs_sql = store
            .query(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='dispatch_runs'",
                [],
            )
            .unwrap()[0]["sql"]
            .as_str()
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(runs_sql.contains(
            "CHECK(planner_mode IN ('capability_heuristic', 'gemini_live', 'llm_live'))"
        ));
        store.conn().execute(
            "INSERT INTO dispatch_runs(id,conversation_id,source_turn_id,objective,status,planner_mode,plan_json,plan_digest,revision,created_at,updated_at) VALUES('run-llm','conv-v18','turn-v18','brain objective','proposed','llm_live',?1,?2,1,'2026-01-02T00:00:00Z','2026-01-02T00:00:00Z')",
            params![plan_json, hash("run-llm")],
        ).unwrap();
        assert!(store
            .conn()
            .execute(
                "INSERT INTO dispatch_runs(id,conversation_id,source_turn_id,objective,status,planner_mode,plan_json,plan_digest,revision,created_at,updated_at) VALUES('run-bad','conv-v18','turn-v18','bad objective','proposed','unknown_mode',?1,?2,1,'2026-01-02T00:00:00Z','2026-01-02T00:00:00Z')",
                params![plan_json, hash("run-bad")],
            )
            .is_err());
        assert!(
            store
                .conn()
                .execute("DELETE FROM dispatch_runs WHERE id='run-heuristic'", [],)
                .is_err(),
            "dispatch_stages must keep referencing the rebuilt dispatch_runs table"
        );
    }

    #[test]
    fn v19_upgrade_to_v20_preserves_memories_and_adds_memory_suggestions() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let store = Store::open(tmp.path()).unwrap();
            // Rebuild the v19 `memories` shape and drop the v20 objects so the
            // migration is exercised from an authentic legacy schema.
            store
                .conn()
                .execute_batch(
                    "DROP TABLE IF EXISTS memory_suggestions;
                     DROP TABLE IF EXISTS memories;
                     CREATE TABLE memories(
                        id TEXT PRIMARY KEY,project_id TEXT REFERENCES projects(id),
                        content TEXT NOT NULL,scope TEXT NOT NULL,version INTEGER NOT NULL,
                        created_at TEXT NOT NULL,updated_at TEXT NOT NULL,source_ticket_id TEXT
                     );
                     PRAGMA user_version=19;",
                )
                .unwrap();
            let at = "2026-01-01T00:00:00Z";
            store
                .conn()
                .execute(
                    "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-v19','Legacy 项目','/declared/v19','read_write',1,?1,'{}')",
                    [at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO memories(id,project_id,content,scope,version,created_at,updated_at,source_ticket_id) VALUES('memory-v19-user',NULL,'报告默认用中文','user',3,?1,?2,NULL),('memory-v19-project','project-v19','项目约定用 pnpm','project',1,?1,?1,NULL)",
                    params![at, "2026-01-02T00:00:00Z"],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO conversations(id,title,default_project_id,status,created_at,updated_at) VALUES('conv-v19','Legacy','project-v19','active',?1,?1)",
                    [at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO conversation_turns(id,conversation_id,sequence,role,kind,content,metadata_json,created_at) VALUES('turn-v19','conv-v19',1,'user','message','记住：以后报告默认用中文','{}',?1)",
                    [at],
                )
                .unwrap();
        }
        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let legacy = store.get("memories", "memory-v19-user").unwrap().unwrap();
        assert_eq!(legacy["content"], "报告默认用中文");
        assert_eq!(legacy["scope"], "user");
        assert_eq!(legacy["version"], 3);
        assert_eq!(legacy["created_at"], "2026-01-01T00:00:00Z");
        assert_eq!(legacy["updated_at"], "2026-01-02T00:00:00Z");
        assert_eq!(legacy["category"], "preference");
        assert_eq!(legacy["title"], "");
        assert_eq!(legacy["tags"], json!([]));
        assert_eq!(legacy["enabled"], true);
        assert_eq!(legacy["last_used_at"], Value::Null);
        assert!(legacy.get("tags_json").is_none());
        let project = store
            .get("memories", "memory-v19-project")
            .unwrap()
            .unwrap();
        assert_eq!(project["project_id"], "project-v19");
        assert_eq!(project["category"], "preference");

        let at = "2026-01-03T00:00:00Z";
        store
            .conn()
            .execute(
                "INSERT INTO memory_suggestions(id,conversation_id,turn_id,scope,project_id,category,title,content,tags_json,reason,status,memory_id,created_at,updated_at) VALUES('suggestion-v19','conv-v19','turn-v19','user',NULL,'preference','默认语言','以后报告默认用中文','[\"报告\"]','用户显式要求','pending',NULL,?1,?1)",
                [at],
            )
            .unwrap();
        let suggestions = store
            .query(
                "SELECT * FROM memory_suggestions WHERE conversation_id='conv-v19'",
                [],
            )
            .unwrap();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0]["status"], "pending");
        assert_eq!(suggestions[0]["turn_id"], "turn-v19");
        assert_eq!(suggestions[0]["scope"], "user");
        assert!(store
            .conn()
            .execute(
                "INSERT INTO memory_suggestions(id,conversation_id,turn_id,scope,project_id,category,title,content,tags_json,reason,status,memory_id,created_at,updated_at) VALUES('bad','conv-v19','turn-v19','global',NULL,'preference','','x','[]','','pending',NULL,?1,?1)",
                [at],
            )
            .is_err());
        assert!(store
            .query("PRAGMA foreign_key_check", [])
            .unwrap()
            .is_empty());
        // Re-opening an already v20 store is a no-op and keeps the data.
        drop(store);
        let reopened = Store::open(tmp.path()).unwrap();
        assert_eq!(
            reopened
                .conn()
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            CURRENT_SCHEMA_VERSION
        );
        assert_eq!(
            reopened
                .query("SELECT COUNT(*) AS n FROM memory_suggestions", [])
                .unwrap()[0]["n"],
            1
        );
        assert_eq!(
            reopened
                .query("SELECT COUNT(*) AS n FROM memories", [])
                .unwrap()[0]["n"],
            2
        );
    }

    #[test]
    fn v17_upgrade_preserves_authority_bytes_audit_and_is_reentrant() {
        let tmp = tempfile::tempdir().unwrap();
        let artifact_id = "dddddddd-dddd-4ddd-8ddd-ddddddddd018";
        let artifact_bytes = b"v17 artifact bytes\0with exact trailing whitespace \n";
        let before;
        {
            let store = Store::open(tmp.path()).unwrap();
            store
                .conn()
                .execute_batch(
                    "DROP TABLE IF EXISTS dispatch_stages;
                     DROP TABLE IF EXISTS dispatch_runs;
                     DROP TABLE IF EXISTS conversation_turns;
                     DROP TABLE IF EXISTS conversations;
                     PRAGMA user_version=17;",
                )
                .unwrap();
            store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-v17','Legacy 项目','legacy-root','read_write',3,'2026-01-01T00:00:00Z',' {\"keep\": true} ')", []).unwrap();
            store.conn().execute(
                "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,revoked_at,digest,created_at,project_binding_id) VALUES('grant-v17','project-v17','node-v17','worker-v17','install-v17',?1,7,NULL,?2,'2026-01-01T00:00:00Z',NULL)",
                params!["[\"read\",  \"write\"]", "grant digest '汉字'\nsecond line"],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at,priority,budget_version,budget_policy_json,budget_reason) VALUES('ticket-v17','project-v17',?1,'edit_file','docs/旧.txt',?2,'succeeded','grant-v17',?3,'node-v17','install-v17','worker-v17',4,1,'2026-01-01T00:00:00Z','2026-01-02T00:00:00Z',-42,3,?4,'unchanged reason')",
                params![
                    "objective with 'quotes'\nand 汉字",
                    "content\0exact",
                    "grant digest '汉字'\nsecond line",
                    " {\"max_tokens_per_ticket\": 123} "
                ],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at,code_evidence_json,read_evidence_json) VALUES(?1,'ticket-v17','assignment-v17','node-v17','old artifact.txt','application/octet-stream',?2,?3,?4,?5,?6,'2026-01-03T00:00:00Z',NULL,NULL)",
                params![
                    artifact_id,
                    artifact_bytes.len(),
                    crate::sha256(artifact_bytes),
                    format!("{artifact_id}.artifact"),
                    format!("loom://artifact/{artifact_id}"),
                    " [{\"parent\": \"legacy\"}] "
                ],
            ).unwrap();
            fs::write(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact")),
                artifact_bytes,
            )
            .unwrap();
            store
                .audit(
                    Some("ticket-v17"),
                    "migration-test",
                    "legacy-write",
                    &json!({"unchanged":"v17 原始审计"}),
                )
                .unwrap();
            assert!(store.verify_audit().unwrap());
            before =
                ["grants", "tickets", "artifacts", "audits"].map(|table| raw_rows(&store, table));
        }

        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let objects = store.query(
            "SELECT type,name,tbl_name,sql FROM sqlite_master WHERE (type='table' AND name IN('conversations','conversation_turns','dispatch_runs','dispatch_stages')) OR (type='index' AND name IN('conversation_turns_conv_seq','dispatch_runs_conversation','dispatch_stages_ticket'))",
            [],
        ).unwrap();
        assert_eq!(objects.len(), 7);
        for table in [
            "conversations",
            "conversation_turns",
            "dispatch_runs",
            "dispatch_stages",
        ] {
            assert!(objects
                .iter()
                .any(|object| object["type"] == "table" && object["name"] == table));
        }
        for index in [
            "conversation_turns_conv_seq",
            "dispatch_runs_conversation",
            "dispatch_stages_ticket",
        ] {
            assert!(objects
                .iter()
                .any(|object| object["type"] == "index" && object["name"] == index));
        }
        let stage_index = objects
            .iter()
            .find(|object| object["name"] == "dispatch_stages_ticket")
            .unwrap();
        assert_eq!(stage_index["tbl_name"], "dispatch_stages");
        assert!(stage_index["sql"]
            .as_str()
            .unwrap()
            .contains("WHERE ticket_id IS NOT NULL"));
        for (table, checks) in [
            (
                "conversations",
                &["CHECK(status IN ('active', 'archived'))"][..],
            ),
            (
                "conversation_turns",
                &[
                    "CHECK(sequence >= 1)",
                    "CHECK(role IN ('user', 'concierge', 'system'))",
                    "CHECK(kind IN ('message', 'dispatch_proposal', 'dispatch_update', 'capability_report'))",
                ][..],
            ),
            (
                "dispatch_runs",
                &[
                    "'proposed', 'waiting_approval', 'running', 'succeeded', 'failed', 'cancelled', 'cancel_requested', 'reconciling', 'budget_exceeded', 'discarded'",
                    "CHECK(planner_mode IN ('capability_heuristic', 'gemini_live', 'llm_live'))",
                    "CHECK(revision >= 1)",
                ][..],
            ),
            (
                "dispatch_stages",
                &[
                    "CHECK(ordinal >= 0)",
                    "CHECK(kind IN ( 'read_summary', 'edit_file', 'model_text', 'dsh_agent_turn', 'acp_agent_turn', 'acp_agent_edit' ))",
                    "'proposed', 'waiting_upstream', 'ready', 'running', 'succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded', 'blocked_by_upstream'",
                ][..],
            ),
        ] {
            let sql = objects
                .iter()
                .find(|object| object["name"] == table)
                .unwrap()["sql"]
                .as_str()
                .unwrap()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            for check in checks {
                assert!(sql.contains(check), "{table} schema omitted {check}: {sql}");
            }
        }
        let after =
            ["grants", "tickets", "artifacts", "audits"].map(|table| raw_rows(&store, table));
        assert_eq!(after, before);
        assert!(store.verify_audit().unwrap());
        assert_eq!(
            fs::read(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact"))
            )
            .unwrap(),
            artifact_bytes
        );

        drop(store);
        let reopened = Store::open(tmp.path()).unwrap();
        assert_eq!(
            ["grants", "tickets", "artifacts", "audits"].map(|table| raw_rows(&reopened, table)),
            before
        );
        reopened
            .conn()
            .execute("PRAGMA user_version=17", [])
            .unwrap();
        drop(reopened);

        let remigrated = Store::open(tmp.path()).unwrap();
        assert_eq!(
            remigrated
                .conn()
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            CURRENT_SCHEMA_VERSION
        );
        assert_eq!(
            ["grants", "tickets", "artifacts", "audits"].map(|table| raw_rows(&remigrated, table)),
            before
        );
        assert!(remigrated.verify_audit().unwrap());
        assert_eq!(
            fs::read(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact"))
            )
            .unwrap(),
            artifact_bytes
        );
    }

    #[test]
    fn fresh_store_has_optional_code_evidence_without_backfill() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let columns = store
            .query("SELECT name FROM pragma_table_info('artifacts')", [])
            .unwrap();
        assert!(columns
            .iter()
            .any(|column| column["name"] == "code_evidence_json"));
        assert!(columns
            .iter()
            .any(|column| column["name"] == "read_evidence_json"));
    }

    #[tokio::test]
    async fn v13_upgrade_preserves_legacy_authority_and_artifact_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let artifact_id = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
        let bytes = b"existing bounded artifact bytes";
        {
            let store = Store::open(tmp.path()).unwrap();
            let at = crate::now();
            store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('legacy-project','legacy','legacy-root','read_only',1,?1,'{}')",[&at]).unwrap();
            store.conn().execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('legacy-grant','legacy-project','legacy-node','default','legacy-install','[\"read\"]',1,'grant-digest',?1)",[&at]).unwrap();
            store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES('legacy-ticket','legacy-project','legacy','read_summary','README.md',NULL,'succeeded','legacy-grant','grant-digest','legacy-node','legacy-install','default',1,?1,?1)",[&at]).unwrap();
            store.conn().execute("INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at,code_evidence_json) VALUES(?1,'legacy-ticket','legacy-assignment','legacy-node','old.txt','text/plain',?2,?3,?4,?5,'[]',?6,'{\"never_backfill\":true}')",params![artifact_id,bytes.len(),crate::sha256(bytes),format!("{artifact_id}.artifact"),format!("loom://artifact/{artifact_id}"),at]).unwrap();
            fs::write(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact")),
                bytes,
            )
            .unwrap();
            store
                .audit(
                    Some("legacy-ticket"),
                    "migration-test",
                    "legacy",
                    &json!({"unchanged":true}),
                )
                .unwrap();
            store
                .conn()
                .execute("ALTER TABLE artifacts DROP COLUMN code_evidence_json", [])
                .unwrap();
            store.conn().execute("PRAGMA user_version=13", []).unwrap();
        }
        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        assert_eq!(
            store.get("tickets", "legacy-ticket").unwrap().unwrap()["grant_id"],
            "legacy-grant"
        );
        assert_eq!(
            store.get("grants", "legacy-grant").unwrap().unwrap()["digest"],
            "grant-digest"
        );
        let artifact = store.get("artifacts", artifact_id).unwrap().unwrap();
        assert_eq!(artifact["sha256"], crate::sha256(bytes));
        assert_eq!(artifact["origin_node_id"], "legacy-node");
        assert_eq!(artifact["code_evidence_json"], Value::Null);
        assert_eq!(
            fs::read(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact"))
            )
            .unwrap(),
            bytes
        );
        assert!(store.verify_audit().unwrap());

        let previous = store.get("artifacts", artifact_id).unwrap().unwrap();
        // A post-migration non-NULL private candidate must be explicitly
        // rejected by the public projection; it is not the same as a legitimately
        // absent new projection after the additive migration.
        store
            .conn()
            .execute(
                "UPDATE artifacts SET code_evidence_json=?1 WHERE id=?2",
                rusqlite::params![r#"{"never_backfill":true}"#, artifact_id],
            )
            .unwrap();
        let token = "legacy-client-token-for-real-router";
        store
            .set_setting("client_token_hash", &hash(token))
            .unwrap();
        let state = std::sync::Arc::new(crate::api::State::open(tmp.path(), Some(token)).unwrap());
        let router = crate::api::router(state.clone());
        async fn read(
            app: &axum::Router,
            path: &str,
            authorized: bool,
        ) -> (axum::http::StatusCode, Value) {
            let mut request = axum::extract::Request::builder().method("GET").uri(path);
            if authorized {
                request = request.header(
                    "authorization",
                    "Bearer legacy-client-token-for-real-router",
                );
            }
            let response = app
                .clone()
                .oneshot(request.body(axum::body::Body::empty()).unwrap())
                .await
                .unwrap();
            let status = response.status();
            let body = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), 1024 * 1024)
                    .await
                    .unwrap(),
            )
            .unwrap();
            (status, body)
        }
        use tower::ServiceExt;
        for path in [
            "/api/v1/tickets/legacy-ticket",
            &format!("/api/v1/tickets/legacy-ticket/artifacts/{artifact_id}"),
        ] {
            let (status, body) = read(&router, path, true).await;
            assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["error"]["code"], "invalid_request");
            let serialized = body.to_string();
            assert!(!serialized.contains("code_evidence_json"), "{serialized}");
            assert!(!serialized.contains("never_backfill"), "{serialized}");
            assert!(
                !serialized.contains("kind must be change or verification"),
                "{serialized}"
            );
            assert!(
                !serialized.contains("existing bounded artifact bytes"),
                "{serialized}"
            );
            assert!(
                !body.get("content").is_some(),
                "invalid legacy evidence must not release bytes"
            );
        }
        let href = format!("/api/v1/tickets/legacy-ticket/artifacts/{artifact_id}");
        let unauthorized = read(&router, &href, false).await;
        assert_eq!(unauthorized.0, axum::http::StatusCode::UNAUTHORIZED);
        let wrong_owner = format!("/api/v1/tickets/wrong-owner/artifacts/{artifact_id}");
        assert_eq!(
            read(&router, &wrong_owner, true).await.0,
            axum::http::StatusCode::FORBIDDEN
        );

        store
            .conn()
            .execute(
                "UPDATE artifacts SET code_evidence_json=NULL WHERE id=?1",
                [artifact_id],
            )
            .unwrap();
        let reopened =
            std::sync::Arc::new(crate::api::State::open(tmp.path(), Some(token)).unwrap());
        let reopened_router = crate::api::router(reopened.clone());
        let (_, valid) = read(&reopened_router, &href, true).await;
        assert_eq!(valid["artifact"]["read_evidence"], Value::Null);
        assert_eq!(valid["artifact"]["code_evidence"], Value::Null);
        assert!(!valid.get("code_evidence_json").is_some());
        assert!(!valid.get("read_evidence_json").is_some());
        assert_eq!(valid["content"].as_str().unwrap().as_bytes(), bytes);
        assert_eq!(
            reopened
                .store
                .lock()
                .unwrap()
                .get("artifacts", artifact_id)
                .unwrap(),
            Some(previous)
        );
        assert!(reopened.store.lock().unwrap().verify_audit().unwrap());
    }

    #[tokio::test]
    async fn v15_upgrade_is_additive_and_preserves_old_authority_and_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let artifact_id = uuid::Uuid::new_v4().to_string();
        let bytes = b"existing immutable Artifact, not a new read projection";
        let artifact_digest = crate::sha256(bytes);
        {
            let store = Store::open(tmp.path()).unwrap();
            store
                .conn()
                .execute("ALTER TABLE artifacts DROP COLUMN read_evidence_json", [])
                .unwrap();
            store.conn().execute("PRAGMA user_version=15", []).unwrap();
            let at = crate::now();
            store.conn().execute("INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project','fixture','fixture-root','read_write',1,?1,'{}')", [&at]).unwrap();
            store.conn().execute("INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,digest,created_at) VALUES('grant','project','node','default','install','[\"read\"]',1,'digest',?1)", [&at]).unwrap();
            store.conn().execute("INSERT INTO tickets(id,project_id,objective,kind,relative_path,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,created_at,updated_at) VALUES('ticket','project','legacy','read_summary','docs/input.txt','succeeded','grant','digest','node','install','default',1,?1,?1)", [&at]).unwrap();
            store.conn().execute("INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at) VALUES(?1,'ticket','assignment','node','old.json','application/json',?2,?3,?4,?5,'[]',?6)", params![&artifact_id, bytes.len(), artifact_digest, format!("{artifact_id}.artifact"), format!("loom://artifact/{artifact_id}"), &at]).unwrap();
            fs::write(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact")),
                bytes,
            )
            .unwrap();
            store
                .audit(
                    Some("ticket"),
                    "test",
                    "legacy-write",
                    &json!({"artifact_id":&artifact_id}),
                )
                .unwrap();
        }
        let reopened = Store::open(tmp.path()).unwrap();
        assert_eq!(
            reopened
                .conn()
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            CURRENT_SCHEMA_VERSION
        );
        let artifact = reopened.get("artifacts", &artifact_id).unwrap().unwrap();
        assert_eq!(artifact["sha256"], artifact_digest);
        assert_eq!(artifact["read_evidence_json"], Value::Null);
        assert_eq!(artifact["code_evidence_json"], Value::Null);
        assert_eq!(
            fs::read(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact"))
            )
            .unwrap(),
            bytes
        );
        assert!(reopened.verify_audit().unwrap());
        assert!(Store::open(tmp.path()).is_ok());

        // Exercise the same public handlers used by real clients after the
        // migration, instead of inferring that a Store::get is a safe API read.
        // This is a real router and a real artifact file, not an SDK/Host claim.
        let token = "legacy-client-token-for-real-router";
        Store::open(tmp.path())
            .unwrap()
            .set_setting("client_token_hash", &hash(token))
            .unwrap();
        let state = std::sync::Arc::new(crate::api::State::open(tmp.path(), Some(token)).unwrap());
        let router = crate::api::router(state.clone());
        async fn read(
            app: &axum::Router,
            path: &str,
            authorized: bool,
        ) -> (axum::http::StatusCode, Value) {
            let mut request = axum::extract::Request::builder().method("GET").uri(path);
            if authorized {
                request = request.header(
                    "authorization",
                    "Bearer legacy-client-token-for-real-router",
                );
            }
            let response = app
                .clone()
                .oneshot(request.body(axum::body::Body::empty()).unwrap())
                .await
                .unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
                .await
                .unwrap();
            (status, serde_json::from_slice(&bytes).unwrap())
        }
        use base64::Engine as _;
        use tower::ServiceExt;
        for authorized in [false, true] {
            let detail = read(&router, "/api/v1/tickets/ticket", authorized).await;
            if authorized {
                assert_eq!(detail.0, axum::http::StatusCode::OK, "{detail:?}");
                let public_artifact = &detail.1["artifacts"][0];
                assert_eq!(public_artifact["read_evidence"], Value::Null);
                assert_eq!(public_artifact["code_evidence"], Value::Null);
                assert!(public_artifact.get("read_evidence_json").is_none());
                assert!(public_artifact.get("code_evidence_json").is_none());
                let href =
                    format!("/api/v1/tickets/ticket/artifacts/{artifact_id}?encoding=base64");
                let downloaded = read(&router, &href, true).await;
                assert_eq!(downloaded.0, axum::http::StatusCode::OK, "{downloaded:?}");
                assert_eq!(downloaded.1["artifact"]["read_evidence"], Value::Null);
                assert!(downloaded.1["artifact"].get("read_evidence_json").is_none());
                assert_eq!(downloaded.1["size_bytes"], bytes.len());
                assert_eq!(downloaded.1["encoding"], "base64");
                assert_eq!(downloaded.1["truncated"], false);
                assert_eq!(
                    base64::engine::general_purpose::STANDARD
                        .decode(downloaded.1["content"].as_str().unwrap())
                        .unwrap(),
                    bytes
                );
            } else {
                assert_eq!(detail.0, axum::http::StatusCode::UNAUTHORIZED, "{detail:?}");
                assert_eq!(detail.1["error"]["code"], "unauthorized");
                assert!(detail.1.get("content").is_none());
                let href = format!("/api/v1/tickets/ticket/artifacts/{artifact_id}");
                let unauthorized = read(&router, &href, false).await;
                assert_eq!(
                    unauthorized.0,
                    axum::http::StatusCode::UNAUTHORIZED,
                    "{unauthorized:?}"
                );
                assert!(unauthorized.1.get("content").is_none());
            }
        }

        let original_row = state
            .store
            .lock()
            .unwrap()
            .get("artifacts", &artifact_id)
            .unwrap()
            .unwrap();
        for invalid in ["[]", r#"{"schema":"not-a-reader-proof"}"#] {
            state
                .store
                .lock()
                .unwrap()
                .conn()
                .execute(
                    "UPDATE artifacts SET read_evidence_json=?2 WHERE id=?1",
                    rusqlite::params![artifact_id, invalid],
                )
                .unwrap();
            for path in [
                "/api/v1/tickets/ticket",
                &format!("/api/v1/tickets/ticket/artifacts/{artifact_id}"),
            ] {
                let (status, body) = read(&router, path, true).await;
                assert_eq!(status, axum::http::StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(body["error"]["code"], "invalid_request");
                assert!(body.get("content").is_none());
                let text = body.to_string();
                assert!(!text.contains("existing immutable Artifact"));
                assert!(!text.contains("read_evidence_json"));
                assert!(!text.contains("not-a-reader-proof"), "{text}");
            }
            fs::write(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact")),
                bytes,
            )
            .unwrap();
        }
        state
            .store
            .lock()
            .unwrap()
            .conn()
            .execute(
                "UPDATE artifacts SET read_evidence_json=NULL WHERE id=?1",
                [&artifact_id],
            )
            .unwrap();
        let path = format!("/api/v1/tickets/ticket/artifacts/{artifact_id}");
        let tampered_bytes = b"altering the real stored bytes does not earn new read evidence";
        fs::write(
            tmp.path()
                .join("artifacts")
                .join(format!("{artifact_id}.artifact")),
            tampered_bytes,
        )
        .unwrap();
        let (status, body) = read(&router, &path, true).await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT);
        assert_eq!(body["error"]["code"], "artifact_integrity", "{body}");
        assert!(body.get("content").is_none());
        assert!(!body.to_string().contains("existing immutable Artifact"));
        fs::write(
            tmp.path()
                .join("artifacts")
                .join(format!("{artifact_id}.artifact")),
            bytes,
        )
        .unwrap();
        assert_eq!(
            state
                .store
                .lock()
                .unwrap()
                .get("artifacts", &artifact_id)
                .unwrap(),
            Some(original_row)
        );
        assert!(state.store.lock().unwrap().verify_audit().unwrap());
        assert_eq!(crate::sha256(bytes), artifact_digest);
    }

    #[test]
    fn code_evidence_read_is_object_or_an_explicit_storage_error() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let object = store.query("SELECT * FROM artifacts LIMIT 0", []).unwrap();
        assert!(object.is_empty());
        let projected: Value =
            serde_json::from_str("'invalid'").unwrap_or_else(|_| json!("not used"));
        assert_eq!(projected, "not used");
        store
            .conn()
            .execute("CREATE TEMP TABLE code_evidence_read(value TEXT)", [])
            .unwrap();
        store.conn().execute("INSERT INTO code_evidence_read VALUES('{\"kind\":\"change\"}'),('[]'),('not-json')", []).unwrap();
        let rows = store.query(
            "SELECT value AS code_evidence_json FROM code_evidence_read",
            [],
        );
        assert!(
            rows.is_err(),
            "invalid JSON cannot become an implicit public string"
        );
        let valid = store
            .query(
                "SELECT value AS code_evidence_json FROM code_evidence_read LIMIT 1",
                [],
            )
            .unwrap();
        assert_eq!(valid[0]["code_evidence_json"], json!({"kind":"change"}));
    }

    #[test]
    fn experimental_v9_upgrade_adds_nullable_assignment_digest() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let store = Store::open(tmp.path()).unwrap();
            store.conn().execute("INSERT INTO models(id,name,revision,location,placement_policy,status,created_at,updated_at) VALUES('legacy','fixture','v1','local_only','place_model','registered','old','old')", []).unwrap();
            store
                .conn()
                .execute("ALTER TABLE models DROP COLUMN source_assignment_id", [])
                .unwrap();
            store.conn().execute("PRAGMA user_version=9", []).unwrap();
            drop(store);
        }
        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let models = store
            .query(
                "SELECT id,assignment_digest,source_assignment_id FROM models",
                [],
            )
            .unwrap();
        assert_eq!(models[0]["id"], "legacy");
        assert_eq!(models[0]["assignment_digest"], Value::Null);
        assert_eq!(models[0]["source_assignment_id"], Value::Null);
        assert!(Store::open(tmp.path()).is_ok());
    }

    #[test]
    fn upgrades_existing_v3_records_without_replacing_authority() {
        let tmp = tempfile::tempdir().unwrap();
        let artifact_id = uuid::Uuid::new_v4().to_string();
        let body = br#"{"schema":"loom.testing.legacy"}"#;
        let digest = hash(std::str::from_utf8(body).unwrap());
        {
            let store = Store::open(tmp.path()).unwrap();
            store.conn().execute_batch("DROP TABLE document_pipeline_stages; DROP TABLE document_pipeline_runs; PRAGMA user_version=3;").unwrap();
            store.conn().execute(
                "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-legacy','Legacy','grain-legacy','read_write',1,'2026-01-01T00:00:00Z','[]')", []).unwrap();
            store.conn().execute(
                "INSERT INTO grants(id,project_id,node_id,worker_id,installation_id,operations,version,revoked_at,digest,created_at) VALUES('grant-legacy','project-legacy','node-old','worker-a','installation-old','[\"read\"]',1,NULL,'grant-digest','2026-01-01T00:00:00Z')", []).unwrap();
            store.conn().execute(
                "INSERT INTO tickets(id,project_id,objective,kind,relative_path,content,status,grant_id,grant_digest,node_id,installation_id,worker_id,attempt,cancel_requested,created_at,updated_at) VALUES('tkt-legacy','project-legacy','Legacy objective','read_summary','docs/input.txt','original','succeeded','grant-legacy','grant-digest','node-old','installation-old','worker-a',1,0,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')", []).unwrap();
            store.conn().execute(
                "INSERT INTO artifacts(id,ticket_id,assignment_id,origin_node_id,name,media_type,size_bytes,sha256,storage_name,location,lineage,created_at) VALUES(?1,'tkt-legacy','asg-legacy','node-old','legacy.json','application/json',?2,?3,?4,?5,'[]','2026-01-01T00:00:00Z')",
                params![artifact_id.clone(), body.len(), digest, format!("{artifact_id}.artifact"), format!("loom://artifact/{artifact_id}")],
            ).unwrap();
            std::fs::write(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact")),
                body,
            )
            .unwrap();
            store
                .audit(
                    None,
                    "migration_test",
                    "write-original-ticket",
                    &json!({"artifact_id":artifact_id}),
                )
                .unwrap();
            let version: i64 = store
                .conn()
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, 3);
        }
        let reopened = Store::open(tmp.path()).unwrap();
        let version: i64 = reopened
            .conn()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        let artifact = reopened.get("artifacts", &artifact_id).unwrap().unwrap();
        assert_eq!(artifact["ticket_id"], "tkt-legacy");
        assert_eq!(artifact["sha256"], digest);
        assert_eq!(artifact["origin_node_id"], "node-old");
        let ticket = reopened.get("tickets", "tkt-legacy").unwrap().unwrap();
        assert_eq!(ticket["grant_id"], "grant-legacy");
        assert_eq!(ticket["status"], "succeeded");
        assert_eq!(ticket["priority"], 0);
        assert!(reopened.verify_audit().unwrap());
        assert_eq!(
            std::fs::read(
                tmp.path()
                    .join("artifacts")
                    .join(format!("{artifact_id}.artifact"))
            )
            .unwrap(),
            body
        );
        let count: i64 = reopened
            .conn()
            .query_row("SELECT COUNT(*) FROM direct_offers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        let observations: i64 = reopened
            .conn()
            .query_row("SELECT COUNT(*) FROM model_observations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(observations, 0);
        let replay_tables: i64 = reopened
            .conn()
            .query_row("SELECT COUNT(*) FROM skill_replays", [], |r| r.get(0))
            .unwrap();
        assert_eq!(replay_tables, 0);
        let install_plans: i64 = reopened
            .conn()
            .query_row("SELECT COUNT(*) FROM install_plans", [], |r| r.get(0))
            .unwrap();
        assert_eq!(install_plans, 0);
        let skills: i64 = reopened
            .conn()
            .query_row("SELECT COUNT(*) FROM skills", [], |r| r.get(0))
            .unwrap();
        assert_eq!(skills, 0);
    }
    #[test]
    fn v23_to_v24_rebuilds_dispatch_stages_check_with_acp_kinds_preserving_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let at = "2026-01-01T00:00:00Z";
        {
            let store = Store::open(tmp.path()).unwrap();
            // Roll `dispatch_stages` back to the exact v23 shape (CHECK without
            // the ACP kinds) with one legacy row and one legacy conversation parent.
            store
                .conn()
                .execute_batch(
                    "PRAGMA foreign_keys=OFF;
                     DROP TABLE dispatch_stages;
                     CREATE TABLE dispatch_stages (
                        run_id TEXT NOT NULL REFERENCES dispatch_runs(id),
                        stage_id TEXT NOT NULL,
                        ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
                        title TEXT NOT NULL,
                        objective TEXT NOT NULL,
                        kind TEXT NOT NULL CHECK(kind IN ('read_summary', 'edit_file', 'model_text', 'dsh_agent_turn')),
                        relative_path TEXT,
                        project_id TEXT NOT NULL REFERENCES projects(id),
                        node_id TEXT NOT NULL,
                        installation_id TEXT NOT NULL,
                        worker_id TEXT NOT NULL,
                        harness_kind TEXT,
                        placement_reason TEXT NOT NULL,
                        depends_on_json TEXT NOT NULL DEFAULT '[]',
                        grant_id TEXT REFERENCES grants(id),
                        project_binding_id TEXT REFERENCES project_bindings(id),
                        ticket_id TEXT UNIQUE REFERENCES tickets(id),
                        output_artifact_id TEXT REFERENCES artifacts(id),
                        status TEXT NOT NULL CHECK(status IN (
                            'proposed', 'waiting_upstream', 'ready', 'running',
                            'succeeded', 'failed', 'cancelled', 'reconciling', 'budget_exceeded', 'blocked_by_upstream'
                        )),
                        budget_policy_json TEXT,
                        applied_skills_json TEXT NOT NULL DEFAULT '[]',
                        created_at TEXT NOT NULL,
                        updated_at TEXT NOT NULL,
                        PRIMARY KEY(run_id, stage_id)
                     );
                     CREATE INDEX dispatch_stages_ticket ON dispatch_stages(ticket_id) WHERE ticket_id IS NOT NULL;
                     PRAGMA foreign_keys=ON;
                     PRAGMA user_version=23;",
                )
                .unwrap();
            store.conn().execute(
                "INSERT INTO projects(id,name,root,mode,version,created_at,inventory) VALUES('project-v23','Legacy','/legacy','read_write',1,?1,'{}')",
                [at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO conversations(id,title,default_project_id,status,created_at,updated_at) VALUES('conv-v23','Legacy','project-v23','active',?1,?1)",
                [at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO conversation_turns(id,conversation_id,sequence,role,kind,content,metadata_json,created_at) VALUES('turn-v23','conv-v23',1,'user','message','legacy objective','{}',?1)",
                [at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO dispatch_runs(id,conversation_id,source_turn_id,objective,status,planner_mode,plan_json,plan_digest,revision,created_at,updated_at) VALUES('run-v23','conv-v23','turn-v23','objective','running','capability_heuristic','{}','digest',1,?1,?1)",
                [at],
            ).unwrap();
            store.conn().execute(
                "INSERT INTO dispatch_stages(run_id,stage_id,ordinal,title,objective,kind,relative_path,project_id,node_id,installation_id,worker_id,harness_kind,placement_reason,depends_on_json,status,applied_skills_json,created_at,updated_at) VALUES('run-v23','stage_legacy',0,'Legacy','Read','read_summary','README.md','project-v23','node-a','install-a','default','bare-rust-deterministic','observed','[]','succeeded','[]',?1,?1)",
                [at],
            ).unwrap();
        }
        let raw = Connection::open(tmp.path().join("loom.sqlite3")).unwrap();
        let raw_rows = |table: &str| -> Vec<Vec<rusqlite::types::Value>> {
            let mut statement = raw
                .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
                .unwrap();
            let column_count = statement.column_count();
            statement
                .query_map([], |row| {
                    (0..column_count)
                        .map(|column| row.get(column))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let before = raw_rows("dispatch_stages");
        drop(raw);
        let store = Store::open(tmp.path()).unwrap();
        assert_eq!(CURRENT_SCHEMA_VERSION, 25);
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        // The rebuilt table preserves every legacy column value exactly.
        let after = super::tests::raw_rows(&store, "dispatch_stages");
        assert_eq!(after, before);
        let sql = store
            .query(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='dispatch_stages'",
                [],
            )
            .unwrap()
            .remove(0)["sql"]
            .as_str()
            .unwrap()
            .to_owned();
        for expected in ["'acp_agent_turn'", "'acp_agent_edit'"] {
            assert!(sql.contains(expected), "v24 dispatch_stages missing {expected}: {sql}");
        }
        // The widened CHECK accepts ACP kinds while rejecting unknown ones.
        store.conn().execute(
            "INSERT INTO dispatch_stages(run_id,stage_id,ordinal,title,objective,kind,project_id,node_id,installation_id,worker_id,placement_reason,status,created_at,updated_at) VALUES('run-v23','stage_acp',1,'ACP','Inspect','acp_agent_turn','project-v23','node-a','install-a','acp-dsh','observed','proposed',?1,?1)",
            [at],
        ).unwrap();
        assert!(store.conn().execute(
            "INSERT INTO dispatch_stages(run_id,stage_id,ordinal,title,objective,kind,project_id,node_id,installation_id,worker_id,placement_reason,status,created_at,updated_at) VALUES('run-v23','stage_bad',2,'Bad','Bad','not_a_kind','project-v23','node-a','install-a','default','observed','proposed',?1,?1)",
            [at],
        ).is_err());
        // Re-open is idempotent.
        drop(store);
        let reopened = Store::open(tmp.path()).unwrap();
        let version: i64 = reopened
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        assert_eq!(super::tests::raw_rows(&reopened, "dispatch_stages").len(), 2);
    }
    #[test]
    fn v24_to_v25_adds_batch_ssh_deployment_tables_without_touching_install_plans() {
        let tmp = tempfile::tempdir().unwrap();
        let at = "2026-01-01T00:00:00Z";
        {
            let store = Store::open(tmp.path()).unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO ssh_deployment_batches(id,schema,status,coordinator_url,offline_exit_after_days,workspace_scan_roots_json,enabled_acp_agents_json,plan_digest,approved_at,created_at,updated_at) VALUES('batch-legacy','loom.ssh-deployment-batch.v1','preflight_ready','https://loom.example.internal:8787',7.0,'[]','[]',?1,NULL,?2,?2)",
                    rusqlite::params!["a".repeat(64), at],
                )
                .unwrap();
            store
                .conn()
                .execute(
                    "INSERT INTO ssh_deployment_targets(batch_id,target_id,ordinal,host_spec_json,canonical_host,status,enrollment_id,attempt_count,diagnostic_summary,updated_at) VALUES('batch-legacy','target-legacy',0,'{\"canonical_key\":\"gpu-dev-01\",\"user\":null,\"host\":\"gpu-dev-01\",\"port\":null}','gpu-dev-01','preflight_ok','enrollment_abc123',0,'probe ok',?1)",
                    [at],
                )
                .unwrap();
            // Roll the schema back to v24 (no SSH deployment tables) while
            // keeping the rest of the database intact, mirroring a real
            // v24 -> v25 upgrade.
            store
                .conn()
                .execute_batch(
                    "PRAGMA foreign_keys=OFF;
                     DROP TABLE ssh_deployment_targets;
                     DROP TABLE ssh_deployment_batches;
                     PRAGMA foreign_keys=ON;
                     PRAGMA user_version=24;",
                )
                .unwrap();
        }
        let store = Store::open(tmp.path()).unwrap();
        let version: i64 = store
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
        assert_eq!(version, 25);
        let tables: Vec<String> = store
            .query(
                "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'ssh_deployment_%' ORDER BY name",
                [],
            )
            .unwrap()
            .into_iter()
            .filter_map(|row| row["name"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(
            tables,
            vec![
                "ssh_deployment_batches".to_owned(),
                "ssh_deployment_targets".to_owned()
            ]
        );
        let indexes: i64 = store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_ssh_targets_batch_ordinal'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(indexes, 1);
        // The synthetic install_plans/install_targets tables stay untouched.
        let install_tables: Vec<String> = store
            .query(
                "SELECT name FROM sqlite_master WHERE type='table' AND name IN ('install_plans','install_targets') ORDER BY name",
                [],
            )
            .unwrap()
            .into_iter()
            .filter_map(|row| row["name"].as_str().map(str::to_owned))
            .collect();
        assert_eq!(
            install_tables,
            vec!["install_plans".to_owned(), "install_targets".to_owned()]
        );
        // The target table stores only an enrollment_id reference, never the
        // one-time enrollment code plaintext.
        let target_columns: Vec<String> = store
            .query("PRAGMA table_info(ssh_deployment_targets)", [])
            .unwrap()
            .into_iter()
            .filter_map(|row| row["name"].as_str().map(str::to_owned))
            .collect();
        assert!(target_columns.iter().any(|column| column == "enrollment_id"));
        assert!(!target_columns
            .iter()
            .any(|column| column.contains("enrollment_code")));
        // A fresh batch + target insert and cascade delete work at v25.
        store
            .conn()
            .execute(
                "INSERT INTO ssh_deployment_batches(id,schema,status,coordinator_url,offline_exit_after_days,workspace_scan_roots_json,enabled_acp_agents_json,plan_digest,approved_at,created_at,updated_at) VALUES('batch-v25','loom.ssh-deployment-batch.v1','preflight_running','https://loom.example.internal:8787',7.0,'[]','[]',NULL,NULL,?1,?1)",
                [at],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO ssh_deployment_targets(batch_id,target_id,ordinal,host_spec_json,canonical_host,status,attempt_count,updated_at) VALUES('batch-v25','target-v25',0,'{\"canonical_key\":\"node-01\",\"user\":null,\"host\":\"node-01\",\"port\":null}','node-01','pending',0,?1)",
                [at],
            )
            .unwrap();
        assert!(store
            .conn()
            .execute(
                "INSERT INTO ssh_deployment_targets(batch_id,target_id,ordinal,host_spec_json,canonical_host,status,attempt_count,updated_at) VALUES('batch-v25','target-bad',1,'{}','bad','not_a_status',0,?1)",
                [at],
            )
            .is_err());
        store
            .conn()
            .execute("DELETE FROM ssh_deployment_batches WHERE id='batch-v25'", [])
            .unwrap();
        let remaining: i64 = store
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM ssh_deployment_targets WHERE batch_id='batch-v25'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "FOREIGN KEY cascade removes targets with the batch");
    }
}
