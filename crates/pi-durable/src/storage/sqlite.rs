use pi_chord::sqlite::migrations::SqliteMigration;
use serde_json::{json, Map, Value};

use pi_chord::sqlite::database::SqliteDatabase;

const TABLE_NAMES: [(&str, &str); 9] = [
    ("durableSchema", "durable_schema"),
    ("durableMetadata", "durable_metadata"),
    ("recordIds", "record_ids"),
    ("conversations", "conversations"),
    ("entries", "entries"),
    ("tasks", "tasks"),
    ("submissions", "submissions"),
    ("documents", "documents"),
    ("documentRevisions", "document_revisions"),
];

/// `INDEX_NAMES` (schema.ts:21-38).
const INDEX_NAMES: [(&str, &str); 16] = [
    ("conversationsByOwnerConversation", "conversations_by_owner_conversation"),
    ("conversationsByOwnerTask", "conversations_by_owner_task"),
    ("entriesByConversation", "entries_by_conversation"),
    ("entryHeadsByConversation", "entry_heads_by_conversation"),
    ("tasksByStatus", "tasks_by_status"),
    ("tasksByConversation", "tasks_by_conversation"),
    ("tasksByKind", "tasks_by_kind"),
    ("tasksByAbortRequested", "tasks_by_abort_requested"),
    ("tasksByBackground", "tasks_by_background"),
    ("submissionsByRequest", "submissions_by_request"),
    ("submissionsByConversation", "submissions_by_conversation"),
    ("submissionsByStatus", "submissions_by_status"),
    ("documentsByAddress", "documents_by_address"),
    ("documentsByScope", "documents_by_scope"),
    ("documentsByScopeKind", "documents_by_scope_kind"),
    ("documentRevisionsByKind", "document_revisions_by_kind"),
];

fn prefix_identifiers(names: &[(&str, &str)], prefix: &str) -> Value {
    let mut out = Map::new();
    for (key, name) in names {
        out.insert((*key).to_string(), json!(format!("{prefix}{name}")));
    }
    Value::Object(out)
}

/// `createSqliteSchema` (schema.ts:54-61) — prefix = `prefix ?? ""`;
/// `prefix !== undefined` → validateSqliteSchemaPrefix (pi-chord REUSE).
pub fn create_sqlite_schema(prefix: Option<&str>) -> Result<Value, String> {
    if let Some(prefix) = prefix {
        pi_chord::sqlite::schema::validate_sqlite_schema_prefix(prefix)
            .map_err(|failure| failure.to_string())?;
    }
    let actual_prefix = prefix.unwrap_or("");
    Ok(json!({
        "tables": prefix_identifiers(&TABLE_NAMES, actual_prefix),
        "indexes": prefix_identifiers(&INDEX_NAMES, actual_prefix),
    }))
}

/// `DEFAULT_SQLITE_SCHEMA` (schema.ts:63).
pub fn default_sqlite_schema() -> Value {
    create_sqlite_schema(None).unwrap_or(Value::Null)
}

fn schema_tables(schema: &Value) -> Value {
    schema.get("tables").cloned().unwrap_or(Value::Null)
}

pub fn create_sqlite_migrations(schema: &Value) -> Vec<SqliteMigration> {
    let tables = schema_tables(schema);
    let indexes = schema.get("indexes").cloned().unwrap_or(Value::Null);
    let table = |key: &str| -> String {
        tables.get(key).and_then(Value::as_str).unwrap_or("").to_string()
    };
    let index = |key: &str| -> String {
        indexes.get(key).and_then(Value::as_str).unwrap_or("").to_string()
    };
    // Version 1 (migrations.ts:14-90).
    let initial_schema: Vec<String> = vec![
        format!(
            "CREATE TABLE {} (\n\t\t\tsingleton INTEGER PRIMARY KEY CHECK (singleton = 1),\n\t\t\tnext_id TEXT NOT NULL,\n\t\t\tnext_seq INTEGER NOT NULL\n\t\t) STRICT",
            table("durableMetadata")
        ),
        format!(
            "INSERT INTO {} (singleton, next_id, next_seq) VALUES (1, '2', 1)",
            table("durableMetadata")
        ),
        format!(
            "CREATE TABLE {} (\n\t\t\tid INTEGER PRIMARY KEY,\n\t\t\trecord_type TEXT NOT NULL CHECK (record_type IN ('conversation', 'entry', 'task', 'submission', 'document'))\n\t\t) STRICT",
            table("recordIds")
        ),
        format!(
            "CREATE TABLE {} (\n\t\t\tid INTEGER PRIMARY KEY,\n\t\t\towner_conversation_id INTEGER,\n\t\t\towner_task_id INTEGER,\n\t\t\trecord TEXT NOT NULL CHECK (json_valid(record))\n\t\t) STRICT",
            table("conversations")
        ),
        format!(
            "CREATE INDEX {} ON {} (owner_conversation_id, id)",
            index("conversationsByOwnerConversation"),
            table("conversations")
        ),
        format!(
            "CREATE INDEX {} ON {} (owner_task_id, id)",
            index("conversationsByOwnerTask"),
            table("conversations")
        ),
        format!(
            "CREATE TABLE {} (\n\t\t\tid INTEGER PRIMARY KEY,\n\t\t\tconversation_id INTEGER NOT NULL,\n\t\t\thead INTEGER,\n\t\t\tcommit_seq INTEGER NOT NULL,\n\t\t\trecord TEXT NOT NULL CHECK (json_valid(record))\n\t\t) STRICT",
            table("entries")
        ),
        format!(
            "CREATE INDEX {} ON {} (conversation_id, id DESC)",
            index("entriesByConversation"),
            table("entries")
        ),
        format!(
            "CREATE INDEX {} ON {} (conversation_id, id DESC) WHERE head IS NOT NULL",
            index("entryHeadsByConversation"),
            table("entries")
        ),
        format!(
            "CREATE TABLE {} (\n\t\t\tid INTEGER PRIMARY KEY,\n\t\t\tconversation_id INTEGER NOT NULL,\n\t\t\tkind TEXT NOT NULL,\n\t\t\tstatus TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting', 'completing', 'terminal')),\n\t\t\tabort_requested INTEGER NOT NULL CHECK (abort_requested IN (0, 1)),\n\t\t\tbackground INTEGER NOT NULL CHECK (background IN (0, 1)),\n\t\t\trecord TEXT NOT NULL CHECK (json_valid(record))\n\t\t) STRICT",
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (status, id)",
            index("tasksByStatus"),
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (conversation_id, id)",
            index("tasksByConversation"),
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (kind, id)",
            index("tasksByKind"),
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (abort_requested, id)",
            index("tasksByAbortRequested"),
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (background, id)",
            index("tasksByBackground"),
            table("tasks")
        ),
        format!(
            "CREATE TABLE {} (\n\t\t\tid INTEGER PRIMARY KEY,\n\t\t\tconversation_id INTEGER NOT NULL,\n\t\t\trequest_id TEXT,\n\t\t\tstatus TEXT NOT NULL CHECK (status IN ('queued', 'placed', 'done', 'unanswered')),\n\t\t\trecord TEXT NOT NULL CHECK (json_valid(record))\n\t\t) STRICT",
            table("submissions")
        ),
        format!(
            "CREATE INDEX {} ON {} (conversation_id, request_id)",
            index("submissionsByRequest"),
            table("submissions")
        ),
        format!(
            "CREATE INDEX {} ON {} (conversation_id, id)",
            index("submissionsByConversation"),
            table("submissions")
        ),
        format!(
            "CREATE INDEX {} ON {} (status, id)",
            index("submissionsByStatus"),
            table("submissions")
        ),
        format!(
            "CREATE TABLE {} (\n\t\t\tid INTEGER PRIMARY KEY,\n\t\t\tkind TEXT NOT NULL,\n\t\t\tfamily INTEGER NOT NULL CHECK (family IN (0, 1)),\n\t\t\tkey_value TEXT NOT NULL,\n\t\t\tscope_kind TEXT NOT NULL CHECK (scope_kind IN ('session', 'conversation', 'task')),\n\t\t\towner_id INTEGER NOT NULL,\n\t\t\tcreated_at INTEGER NOT NULL,\n\t\t\tretired_at INTEGER,\n\t\t\trecord TEXT NOT NULL CHECK (json_valid(record))\n\t\t) STRICT",
            table("documents")
        ),
        format!(
            "CREATE INDEX {}\n\t\t\tON {} (kind, scope_kind, owner_id, family, key_value, created_at DESC, retired_at)",
            index("documentsByAddress"),
            table("documents")
        ),
        format!(
            "CREATE INDEX {} ON {} (scope_kind, owner_id, id)",
            index("documentsByScope"),
            table("documents")
        ),
        format!(
            "CREATE INDEX {} ON {} (scope_kind, owner_id, kind, id)",
            index("documentsByScopeKind"),
            table("documents")
        ),
        format!(
            "CREATE TABLE {} (\n\t\t\tdocument_id INTEGER NOT NULL,\n\t\t\tseq INTEGER NOT NULL,\n\t\t\tkind TEXT NOT NULL CHECK (kind IN ('base', 'delta')),\n\t\t\tversion INTEGER NOT NULL,\n\t\t\tcontent TEXT NOT NULL CHECK (json_valid(content)),\n\t\t\tPRIMARY KEY (document_id, seq)\n\t\t) STRICT",
            table("documentRevisions")
        ),
        format!(
            "CREATE INDEX {} ON {} (document_id, kind, seq DESC)",
            index("documentRevisionsByKind"),
            table("documentRevisions")
        ),
    ];
    let rebuilt_tasks = format!("{}_v2", table("tasks"));
    let sleeping_status: Vec<String> = vec![
        format!(
            "CREATE TABLE {} (\n\t\t\tid INTEGER PRIMARY KEY,\n\t\t\tconversation_id INTEGER NOT NULL,\n\t\t\tkind TEXT NOT NULL,\n\t\t\tstatus TEXT NOT NULL CHECK (status IN ('pending', 'running', 'waiting', 'sleeping', 'completing', 'terminal')),\n\t\t\tabort_requested INTEGER NOT NULL CHECK (abort_requested IN (0, 1)),\n\t\t\tbackground INTEGER NOT NULL CHECK (background IN (0, 1)),\n\t\t\trecord TEXT NOT NULL CHECK (json_valid(record))\n\t\t) STRICT",
            rebuilt_tasks
        ),
        format!(
            "INSERT INTO {} (id, conversation_id, kind, status, abort_requested, background, record)\n\t\t\tSELECT id, conversation_id, kind, status, abort_requested, background, record FROM {}",
            rebuilt_tasks,
            table("tasks")
        ),
        format!("DROP TABLE {}", table("tasks")),
        format!("ALTER TABLE {} RENAME TO {}", rebuilt_tasks, table("tasks")),
        format!(
            "CREATE INDEX {} ON {} (status, id)",
            index("tasksByStatus"),
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (conversation_id, id)",
            index("tasksByConversation"),
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (kind, id)",
            index("tasksByKind"),
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (abort_requested, id)",
            index("tasksByAbortRequested"),
            table("tasks")
        ),
        format!(
            "CREATE INDEX {} ON {} (background, id)",
            index("tasksByBackground"),
            table("tasks")
        ),
    ];
    vec![
        SqliteMigration { version: 1, statements: initial_schema },
        SqliteMigration { version: 2, statements: sleeping_status },
    ]
}

/// `SQLITE_MIGRATIONS` (migrations.ts:119).
pub fn sqlite_migrations() -> Vec<SqliteMigration> {
    create_sqlite_migrations(&default_sqlite_schema())
}

/// `CURRENT_SQLITE_SCHEMA_VERSION` (migrations.ts:121) — `.at(-1)?.version ?? 0`.
pub fn current_sqlite_schema_version() -> u32 {
    sqlite_migrations().last().map(|migration| migration.version).unwrap_or(0)
}

pub fn apply_sqlite_migrations(
    database: &mut dyn SqliteDatabase,
    migrations: &[SqliteMigration],
) -> Result<(), pi_chord::errors::ChordFailure> {
    apply_sqlite_migrations_for_schema(database, &default_sqlite_schema(), migrations)
}

pub fn apply_sqlite_migrations_for_schema(
    database: &mut dyn SqliteDatabase,
    schema: &Value,
    migrations: &[SqliteMigration],
) -> Result<(), pi_chord::errors::ChordFailure> {
    let table = schema
        .get("tables")
        .and_then(|tables| tables.get("durableSchema"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    pi_chord::sqlite::migrations::apply_sqlite_migrations(database, migrations, &table)
}

/// Wire migration: {version, statements[]}.
pub fn migration_wire(migration: &SqliteMigration) -> Value {
    json!({"version": migration.version, "statements": migration.statements})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_prefix_and_key() {
        let schema = create_sqlite_schema(None).unwrap();
        assert_eq!(schema["tables"]["durableSchema"], "durable_schema");
        assert_eq!(schema["tables"]["documentRevisions"], "document_revisions");
        assert_eq!(schema["indexes"]["documentRevisionsByKind"], "document_revisions_by_kind");
        let prefixed = create_sqlite_schema(Some("x_")).unwrap();
        assert_eq!(prefixed["tables"]["tasks"], "x_tasks");
        assert!(create_sqlite_schema(Some("")).is_err());
        assert!(create_sqlite_schema(Some("x-")).is_err());
        assert!(create_sqlite_schema(Some("1_")).is_err());
        assert!(create_sqlite_schema(Some("X_")).is_ok());
    }

    #[test]
    fn migrations_two_version_sql_byte_exact() {
        let migrations = sqlite_migrations();
        assert_eq!(migrations.len(), 2);
        assert_eq!(current_sqlite_schema_version(), 2);
        assert_eq!(
            migrations[0].statements[0],
            "CREATE TABLE durable_metadata (\n\t\t\tsingleton INTEGER PRIMARY KEY CHECK (singleton = 1),\n\t\t\tnext_id TEXT NOT NULL,\n\t\t\tnext_seq INTEGER NOT NULL\n\t\t) STRICT"
        );
        assert_eq!(
            migrations[0].statements[1],
            "INSERT INTO durable_metadata (singleton, next_id, next_seq) VALUES (1, '2', 1)"
        );
        assert_eq!(
            migrations[0].statements.last().unwrap(),
            "CREATE INDEX document_revisions_by_kind ON document_revisions (document_id, kind, seq DESC)"
        );
        assert!(migrations[1].statements[0].contains("CREATE TABLE tasks_v2 ("));
        assert!(migrations[1].statements[0].contains("'pending', 'running', 'waiting', 'sleeping', 'completing', 'terminal'"));
        assert_eq!(migrations[1].statements[2], "DROP TABLE tasks");
        assert_eq!(migrations[1].statements[3], "ALTER TABLE tasks_v2 RENAME TO tasks");
        let prefixed = create_sqlite_migrations(&create_sqlite_schema(Some("x_")).unwrap());
        assert!(prefixed[0].statements[0].starts_with("CREATE TABLE x_durable_metadata ("));
        assert!(prefixed[1].statements[0].starts_with("CREATE TABLE x_tasks_v2 ("));
    }
}
