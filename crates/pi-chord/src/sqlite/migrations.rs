use serde_json::Value;

use js_semantics::{js_number_to_string, js_string_to_number};

use crate::errors::ChordFailure;
use crate::sqlite::database::{SqliteDatabase, SqliteValue};

/// `SqliteMigration` (migrations.ts:5).
#[derive(Clone, Debug)]
pub struct SqliteMigration {
    pub version: u32,
    pub statements: Vec<String>,
}

fn row_version_number(value: &SqliteValue) -> f64 {
    match value {
        SqliteValue::Number(number) => *number,
        SqliteValue::BigInt(int) => *int as f64,
        SqliteValue::Text(text) => js_string_to_number(text),
        SqliteValue::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

fn row_version_to_string(value: &SqliteValue) -> String {
    match value {
        SqliteValue::Number(number) => js_number_to_string(*number),
        SqliteValue::BigInt(int) => {
            js_number_to_string(*int as f64)
        }
        SqliteValue::Text(text) => text.clone(),
        SqliteValue::Bool(flag) => {
            if *flag {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        SqliteValue::Null => "null".to_string(),
        SqliteValue::Blob(_) => "[object Object]".to_string(),
    }
}

/// `applySqliteMigrations(database, migrations, { table })` (migrations.ts:10).
pub fn apply_sqlite_migrations(
    database: &mut dyn SqliteDatabase,
    migrations: &[SqliteMigration],
    table: &str,
) -> Result<(), ChordFailure> {
    crate::sqlite::schema::validate_sqlite_schema_prefix(table)?;
    for (index, migration) in migrations.iter().enumerate() {
        if migration.version != (index + 1) as u32 {
            return Err(ChordFailure::Generic(
                "SQLite migrations must have contiguous versions starting at 1".to_string(),
            ));
        }
    }
    database.transaction(&mut |transaction| -> Result<Value, ChordFailure> {
        transaction.exec(&format!(
            "CREATE TABLE IF NOT EXISTS {} (\n\t\t\tsingleton INTEGER PRIMARY KEY CHECK (singleton = 1),\n\t\t\tversion INTEGER NOT NULL CHECK (version >= 0)\n\t\t) STRICT",
            table
        ))?;
        transaction.run(
            &format!("INSERT OR IGNORE INTO {} (singleton, version) VALUES (1, 0)", table),
            &[],
        )?;
        let row = transaction.get(&format!("SELECT version FROM {} WHERE singleton = 1", table), &[])?;
        let Some(row) = row else {
            return Err(ChordFailure::Generic("SQLite schema metadata is missing".to_string()));
        };
        let current_version = migrations.last().map(|m| m.version).unwrap_or(0) as f64;
        let row_version = row.first().cloned().unwrap_or(SqliteValue::Null);
        if row_version_number(&row_version) > current_version {
            return Err(ChordFailure::Generic(format!(
                "SQLite schema version {} is newer than supported version {}",
                row_version_to_string(&row_version),
                js_number_to_string(current_version)
            )));
        }
        for migration in migrations {
            if (migration.version as f64) <= row_version_number(&row_version) {
                continue;
            }
            for statement in &migration.statements {
                transaction.exec(statement)?;
            }
            transaction.run(
                &format!("UPDATE {} SET version = ? WHERE singleton = 1", table),
                &[SqliteValue::BigInt(migration.version as i128)],
            )?;
        }
        Ok(Value::Null)
    })?;
    Ok(())
}
