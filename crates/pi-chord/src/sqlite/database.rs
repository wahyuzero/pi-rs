use serde_json::Value;

use crate::errors::ChordFailure;

#[derive(Clone, Debug, PartialEq)]
pub enum SqliteValue {
    Null,
    Number(f64),
    BigInt(i128),
    Text(String),
    Bool(bool),
    Blob(Vec<u8>),
}

impl SqliteValue {
    pub fn to_json(&self) -> Value {
        match self {
            SqliteValue::Null => Value::Null,
            SqliteValue::Number(n) => crate::jscompat::js_number_value(*n),
            SqliteValue::BigInt(n) => {
                if let Ok(safe) = i64::try_from(*n) {
                    Value::Number(serde_json::Number::from(safe))
                } else {
                    Value::String(n.to_string())
                }
            }
            SqliteValue::Text(text) => Value::String(text.clone()),
            SqliteValue::Bool(b) => Value::Bool(*b),
            SqliteValue::Blob(bytes) => {
                Value::Array(bytes.iter().map(|b| Value::Number(serde_json::Number::from(*b))).collect())
            }
        }
    }
}

pub trait SqliteExecutor {
    fn exec(&mut self, sql: &str) -> Result<(), ChordFailure>;
    /// `run(sql, ...params)`.
    fn run(&mut self, sql: &str, params: &[SqliteValue]) -> Result<(), ChordFailure>;
    fn get(&mut self, sql: &str, params: &[SqliteValue]) -> Result<Option<Vec<SqliteValue>>, ChordFailure>;
    fn all(&mut self, sql: &str, params: &[SqliteValue]) -> Result<Vec<Vec<SqliteValue>>, ChordFailure>;
}

pub trait SqliteDatabase: SqliteExecutor {
    fn transaction(
        &mut self,
        callback: &mut dyn FnMut(&mut dyn SqliteExecutor) -> Result<Value, ChordFailure>,
    ) -> Result<Value, ChordFailure>;
    /// `close()`.
    fn close(&mut self) -> Result<(), ChordFailure>;
}
