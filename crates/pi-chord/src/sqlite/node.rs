use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::Value;

use crate::errors::ChordFailure;
use crate::sqlite::database::{SqliteDatabase, SqliteExecutor, SqliteValue};

pub const DEFAULT_WAL_AUTO_CHECKPOINT_PAGES: f64 = 1_000.0;
pub const DEFAULT_BUSY_TIMEOUT_MS: f64 = 5_000.0;

/// `NodeSqliteDatabaseOptions`.
#[derive(Clone, Copy, Debug, Default)]
pub struct NodeSqliteDatabaseOptions {
    pub wal_auto_checkpoint_pages: Option<f64>,
    pub busy_timeout_ms: Option<f64>,
}

pub trait NodeSqliteDriver {
    fn exec(&mut self, sql: &str) -> Result<(), ChordFailure>;
    fn prepare(&mut self, sql: &str) -> Result<u64, ChordFailure>;
    fn statement_run(&mut self, statement: u64, params: &[SqliteValue]) -> Result<(), ChordFailure>;
    fn statement_get(
        &mut self,
        statement: u64,
        params: &[SqliteValue],
    ) -> Result<Option<Vec<SqliteValue>>, ChordFailure>;
    fn statement_all(
        &mut self,
        statement: u64,
        params: &[SqliteValue],
    ) -> Result<Vec<Vec<SqliteValue>>, ChordFailure>;
    fn close(&mut self) -> Result<(), ChordFailure>;
}

pub trait NodeSqliteOpener {
    fn open(&mut self, path: &str, timeout_ms: f64) -> Result<Box<dyn NodeSqliteDriver>, ChordFailure>;
}

#[derive(Default)]
struct StatementCache {
    by_sql: HashMap<String, u64>,
}

impl StatementCache {
    fn statement(
        &mut self,
        driver: &mut Box<dyn NodeSqliteDriver>,
        sql: &str,
    ) -> Result<u64, ChordFailure> {
        if let Some(id) = self.by_sql.get(sql) {
            return Ok(*id);
        }
        let id = driver.prepare(sql)?;
        self.by_sql.insert(sql.to_string(), id);
        Ok(id)
    }
}

struct SharedConnection {
    driver: RefCell<Box<dyn NodeSqliteDriver>>,
    statements: RefCell<StatementCache>,
}

impl SharedConnection {
    fn exec(&self, sql: &str) -> Result<(), ChordFailure> {
        self.driver.borrow_mut().exec(sql)
    }

    fn run(&self, sql: &str, params: &[SqliteValue]) -> Result<(), ChordFailure> {
        let id = self.statements.borrow_mut().statement(&mut self.driver.borrow_mut(), sql)?;
        self.driver.borrow_mut().statement_run(id, params)
    }

    fn get(&self, sql: &str, params: &[SqliteValue]) -> Result<Option<Vec<SqliteValue>>, ChordFailure> {
        let id = self.statements.borrow_mut().statement(&mut self.driver.borrow_mut(), sql)?;
        self.driver.borrow_mut().statement_get(id, params)
    }

    fn all(&self, sql: &str, params: &[SqliteValue]) -> Result<Vec<Vec<SqliteValue>>, ChordFailure> {
        let id = self.statements.borrow_mut().statement(&mut self.driver.borrow_mut(), sql)?;
        self.driver.borrow_mut().statement_all(id, params)
    }
}

struct TransactionScope {
    active: RefCell<bool>,
}

pub struct NodeSqliteTransaction {
    connection: Rc<SharedConnection>,
    scope: Rc<TransactionScope>,
}

impl NodeSqliteTransaction {
    fn check(&self) -> Result<(), ChordFailure> {
        if !*self.scope.active.borrow() {
            return Err(ChordFailure::Generic(
                "SQLite transaction handle is no longer active".to_string(),
            ));
        }
        Ok(())
    }
}

impl SqliteExecutor for NodeSqliteTransaction {
    fn exec(&mut self, sql: &str) -> Result<(), ChordFailure> {
        self.check()?;
        self.connection.exec(sql)
    }

    fn run(&mut self, sql: &str, params: &[SqliteValue]) -> Result<(), ChordFailure> {
        self.check()?;
        self.connection.run(sql, params)
    }

    fn get(&mut self, sql: &str, params: &[SqliteValue]) -> Result<Option<Vec<SqliteValue>>, ChordFailure> {
        self.check()?;
        self.connection.get(sql, params)
    }

    fn all(&mut self, sql: &str, params: &[SqliteValue]) -> Result<Vec<Vec<SqliteValue>>, ChordFailure> {
        self.check()?;
        self.connection.all(sql, params)
    }
}

pub struct NodeSqliteDatabase {
    connection: Rc<SharedConnection>,
    closed: RefCell<bool>,
}

impl NodeSqliteDatabase {
    /// `new NodeSqliteDatabase(database)`.
    pub fn new(driver: Box<dyn NodeSqliteDriver>) -> NodeSqliteDatabase {
        NodeSqliteDatabase {
            connection: Rc::new(SharedConnection {
                driver: RefCell::new(driver),
                statements: RefCell::new(StatementCache::default()),
            }),
            closed: RefCell::new(false),
        }
    }
}

impl SqliteExecutor for NodeSqliteDatabase {
    fn exec(&mut self, sql: &str) -> Result<(), ChordFailure> {
        self.connection.exec(sql)
    }

    fn run(&mut self, sql: &str, params: &[SqliteValue]) -> Result<(), ChordFailure> {
        self.connection.run(sql, params)
    }

    fn get(&mut self, sql: &str, params: &[SqliteValue]) -> Result<Option<Vec<SqliteValue>>, ChordFailure> {
        self.connection.get(sql, params)
    }

    fn all(&mut self, sql: &str, params: &[SqliteValue]) -> Result<Vec<Vec<SqliteValue>>, ChordFailure> {
        self.connection.all(sql, params)
    }
}

impl SqliteDatabase for NodeSqliteDatabase {
    fn transaction(
        &mut self,
        callback: &mut dyn FnMut(&mut dyn SqliteExecutor) -> Result<Value, ChordFailure>,
    ) -> Result<Value, ChordFailure> {
        self.connection.exec("BEGIN IMMEDIATE")?;
        let scope = Rc::new(TransactionScope { active: RefCell::new(true) });
        let mut transaction = NodeSqliteTransaction {
            connection: Rc::clone(&self.connection),
            scope: Rc::clone(&scope),
        };
        match callback(&mut transaction) {
            Ok(result) => {
                *scope.active.borrow_mut() = false;
                self.connection.exec("COMMIT")?;
                Ok(result)
            }
            Err(error) => {
                *scope.active.borrow_mut() = false;
                if self.connection.exec("ROLLBACK").is_err() {
                    return Err(ChordFailure::Generic(
                        "SQLite transaction failed and rollback failed".to_string(),
                    ));
                }
                Err(error)
            }
        }
    }

    fn close(&mut self) -> Result<(), ChordFailure> {
        if *self.closed.borrow() {
            return Ok(());
        }
        *self.closed.borrow_mut() = true;
        self.connection.statements.borrow_mut().by_sql.clear();
        let checkpoint = self.connection.exec("PRAGMA wal_checkpoint(TRUNCATE)");
        let closed = self.connection.driver.borrow_mut().close();
        checkpoint?;
        closed
    }
}

pub fn open_node_sqlite_database(
    opener: &mut dyn NodeSqliteOpener,
    path: &str,
    options: NodeSqliteDatabaseOptions,
) -> Result<NodeSqliteDatabase, ChordFailure> {
    let checkpoint_pages = options.wal_auto_checkpoint_pages.unwrap_or(DEFAULT_WAL_AUTO_CHECKPOINT_PAGES);
    let timeout = options.busy_timeout_ms.unwrap_or(DEFAULT_BUSY_TIMEOUT_MS);
    let driver = opener.open(path, timeout)?;
    let mut adapter = NodeSqliteDatabase::new(driver);
    let configured = (|| -> Result<(), ChordFailure> {
        adapter.exec("PRAGMA journal_mode = WAL")?;
        adapter.exec("PRAGMA synchronous = NORMAL")?;
        adapter.exec(&format!(
            "PRAGMA wal_autocheckpoint = {}",
            crate::jscompat::js_number_to_string(checkpoint_pages)
        ))?;
        Ok(())
    })();
    if configured.is_err() {
        let _ = adapter.close();
        return Err(configured.unwrap_err());
    }
    Ok(adapter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct RecordingDriver {
        log: Rc<RefCell<Vec<String>>>,
        fail_sql: Vec<String>,
        close_fails: bool,
        next_id: Cell<u64>,
    }

    impl RecordingDriver {
        fn new() -> (Self, Rc<RefCell<Vec<String>>>) {
            let log = Rc::new(RefCell::new(Vec::new()));
            (
                RecordingDriver {
                    log: Rc::clone(&log),
                    fail_sql: Vec::new(),
                    close_fails: false,
                    next_id: Cell::new(0),
                },
                log,
            )
        }

        fn note(&self, entry: String) {
            self.log.borrow_mut().push(entry);
        }
    }

    impl NodeSqliteDriver for RecordingDriver {
        fn exec(&mut self, sql: &str) -> Result<(), ChordFailure> {
            self.note(sql.to_string());
            if self.fail_sql.iter().any(|bad| bad == sql) {
                return Err(ChordFailure::Generic(format!("driver failed: {}", sql)));
            }
            Ok(())
        }

        fn prepare(&mut self, sql: &str) -> Result<u64, ChordFailure> {
            self.next_id.set(self.next_id.get() + 1);
            self.note(format!("prepare#{} {}", self.next_id.get(), sql));
            Ok(self.next_id.get())
        }

        fn statement_run(&mut self, _statement: u64, _params: &[SqliteValue]) -> Result<(), ChordFailure> {
            Ok(())
        }

        fn statement_get(
            &mut self,
            _statement: u64,
            _params: &[SqliteValue],
        ) -> Result<Option<Vec<SqliteValue>>, ChordFailure> {
            Ok(None)
        }

        fn statement_all(
            &mut self,
            _statement: u64,
            _params: &[SqliteValue],
        ) -> Result<Vec<Vec<SqliteValue>>, ChordFailure> {
            Ok(Vec::new())
        }

        fn close(&mut self) -> Result<(), ChordFailure> {
            if self.close_fails {
                return Err(ChordFailure::Generic("driver close failed".to_string()));
            }
            self.note("driverClose".to_string());
            Ok(())
        }
    }

    #[test]
    fn transaction_commit_rollback_and_handle_dead() {
        let (driver, log) = RecordingDriver::new();
        let mut db = NodeSqliteDatabase::new(Box::new(driver));
        db.transaction(&mut |tx: &mut dyn SqliteExecutor| {
            tx.run("INSERT INTO t VALUES (?)", &[SqliteValue::Number(1.0)])?;
            Ok(Value::Null)
        })
        .unwrap();
        let error = match db.transaction(&mut |_tx: &mut dyn SqliteExecutor| {
            Err(ChordFailure::Generic("no can do".to_string()))
        }) {
            Err(error) => error,
            Ok(_) => unreachable!("rollback must fail"),
        };
        assert_eq!(error.message(), "no can do");
        let entries = log.borrow().clone();
        assert_eq!(
            entries,
            vec![
                "BEGIN IMMEDIATE".to_string(),
                "prepare#1 INSERT INTO t VALUES (?)".to_string(),
                "COMMIT".to_string(),
                "BEGIN IMMEDIATE".to_string(),
                "ROLLBACK".to_string(),
            ]
        );
        let mut failing = NodeSqliteDatabase::new(Box::new(RecordingDriver {
            log: Rc::new(RefCell::new(Vec::new())),
            fail_sql: vec!["ROLLBACK".to_string()],
            close_fails: false,
            next_id: Cell::new(0),
        }));
        let error = match failing.transaction(&mut |_tx: &mut dyn SqliteExecutor| {
            Err(ChordFailure::Generic("boom".to_string()))
        }) {
            Err(error) => error,
            Ok(_) => unreachable!("rollback failure must propagate"),
        };
        assert_eq!(error.message(), "SQLite transaction failed and rollback failed");
    }

    #[test]
    fn close_checkpoint_once_and_cache_empty() {
        let (driver, log) = RecordingDriver::new();
        let mut db = NodeSqliteDatabase::new(Box::new(driver));
        db.run("SELECT 1", &[]).unwrap();
        db.run("SELECT 1", &[]).unwrap();
        SqliteDatabase::close(&mut db).unwrap();
        SqliteDatabase::close(&mut db).unwrap();
        let entries = log.borrow().clone();
        assert_eq!(
            entries,
            vec![
                "prepare#1 SELECT 1".to_string(),
                "PRAGMA wal_checkpoint(TRUNCATE)".to_string(),
                "driverClose".to_string(),
            ]
        );
    }

    #[test]
    fn open_orders_pragma_with_default_and_fail_config() {
        struct OpenRecorder {
            log: Rc<RefCell<Vec<String>>>,
        }
        impl NodeSqliteOpener for OpenRecorder {
            fn open(&mut self, path: &str, timeout_ms: f64) -> Result<Box<dyn NodeSqliteDriver>, ChordFailure> {
                self.log.borrow_mut().push(format!("open {} {}", path, timeout_ms));
                Ok(Box::new(RecordingDriver {
                    log: Rc::clone(&self.log),
                    fail_sql: vec!["PRAGMA wal_autocheckpoint = 500".to_string()],
                    close_fails: false,
                    next_id: Cell::new(0),
                }))
            }
        }
        let log = Rc::new(RefCell::new(Vec::new()));
        let mut opener = OpenRecorder { log: Rc::clone(&log) };
        let db = open_node_sqlite_database(&mut opener, ":memory:", NodeSqliteDatabaseOptions::default()).unwrap();
        drop(db);
        let error = match open_node_sqlite_database(
            &mut opener,
            ":memory:",
            NodeSqliteDatabaseOptions { wal_auto_checkpoint_pages: Some(500.0), busy_timeout_ms: Some(50.0) },
        ) {
            Err(error) => error,
            Ok(_) => unreachable!("config failure must propagate"),
        };
        assert_eq!(error.message(), "driver failed: PRAGMA wal_autocheckpoint = 500");
        let entries = log.borrow().clone();
        assert_eq!(
            entries,
            vec![
                "open :memory: 5000".to_string(),
                "PRAGMA journal_mode = WAL".to_string(),
                "PRAGMA synchronous = NORMAL".to_string(),
                "PRAGMA wal_autocheckpoint = 1000".to_string(),
                "open :memory: 50".to_string(),
                "PRAGMA journal_mode = WAL".to_string(),
                "PRAGMA synchronous = NORMAL".to_string(),
                "PRAGMA wal_autocheckpoint = 500".to_string(),
                "PRAGMA wal_checkpoint(TRUNCATE)".to_string(),
                "driverClose".to_string(),
            ]
        );
    }
}
