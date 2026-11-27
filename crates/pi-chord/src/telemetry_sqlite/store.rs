use serde_json::{Map, Value};

use crate::errors::ChordFailure;
use crate::jscompat::js_number_value;
use crate::sqlite::database::{SqliteExecutor, SqliteDatabase, SqliteValue};

pub const SPAN_COLUMNS: [&str; 10] = [
    "id",
    "trace_id",
    "parent_id",
    "name",
    "started_ms",
    "ended_ms",
    "attributes",
    "events",
    "links",
    "status",
];

pub const METRIC_COLUMNS: [&str; 10] = [
    "interval_ms",
    "series_key",
    "name",
    "kind",
    "unit",
    "attributes",
    "count",
    "sum",
    "min",
    "max",
];

pub type NamedRow = Vec<(String, SqliteValue)>;

fn zip_row(row: &[SqliteValue], columns: &[&str]) -> NamedRow {
    row.iter()
        .enumerate()
        .map(|(index, value)| {
            let name = columns.get(index).map(|c| c.to_string()).unwrap_or_default();
            (name, value.clone())
        })
        .collect()
}

fn row_get<'a>(row: &'a NamedRow, column: &str) -> &'a SqliteValue {
    row.iter()
        .find(|(name, _)| name == column)
        .map(|(_, value)| value)
        .unwrap_or(&SqliteValue::Null)
}

fn sv_text(value: &SqliteValue) -> String {
    match value {
        SqliteValue::Text(text) => text.clone(),
        other => match other.to_json() {
            Value::String(text) => text,
            _ => String::new(),
        },
    }
}

fn sv_number(value: &SqliteValue) -> f64 {
    match value {
        SqliteValue::Number(n) => *n,
        SqliteValue::BigInt(n) => *n as f64,
        _ => 0.0,
    }
}

fn parse_json_column(value: &SqliteValue) -> Value {
    serde_json::from_str(&sv_text(value)).unwrap_or(Value::Null)
}

fn stored_span(row: &NamedRow) -> Value {
    let mut out = Map::new();
    out.insert("id".to_string(), row_get(row, "id").to_json());
    out.insert("traceId".to_string(), row_get(row, "trace_id").to_json());
    if !matches!(row_get(row, "parent_id"), SqliteValue::Null) {
        out.insert("parentId".to_string(), row_get(row, "parent_id").to_json());
    }
    out.insert("name".to_string(), row_get(row, "name").to_json());
    out.insert("startedMs".to_string(), js_number_value(sv_number(row_get(row, "started_ms"))));
    out.insert("endedMs".to_string(), js_number_value(sv_number(row_get(row, "ended_ms"))));
    out.insert("attributes".to_string(), parse_json_column(row_get(row, "attributes")));
    // events: {name, timeMs: time_ms, attributes}.
    let events: Vec<Value> = parse_json_column(row_get(row, "events"))
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|event| {
            let mut mapped = Map::new();
            mapped.insert(
                "name".to_string(),
                event.get("name").cloned().unwrap_or(Value::Null),
            );
            mapped.insert(
                "timeMs".to_string(),
                event
                    .get("time_ms")
                    .map(js_number_from_value)
                    .unwrap_or(Value::Null),
            );
            if let Some(attributes) = event.get("attributes") {
                mapped.insert("attributes".to_string(), attributes.clone());
            }
            Value::Object(mapped)
        })
        .collect();
    out.insert("events".to_string(), Value::Array(events));
    let links: Vec<Value> = parse_json_column(row_get(row, "links"))
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|link| {
            let mut mapped = Map::new();
            mapped.insert(
                "traceId".to_string(),
                link.get("trace_id").cloned().unwrap_or(Value::Null),
            );
            mapped.insert(
                "spanId".to_string(),
                link.get("span_id").cloned().unwrap_or(Value::Null),
            );
            if let Some(attributes) = link.get("attributes") {
                mapped.insert("attributes".to_string(), attributes.clone());
            }
            Value::Object(mapped)
        })
        .collect();
    out.insert("links".to_string(), Value::Array(links));
    out.insert("status".to_string(), parse_json_column(row_get(row, "status")));
    Value::Object(out)
}

fn js_number_from_value(value: &Value) -> Value {
    match value {
        Value::Number(n) => js_number_value(n.as_f64().unwrap_or(0.0)),
        other => other.clone(),
    }
}

fn attributes_sql(attributes: Option<&Value>, column: &str, params: &mut Vec<SqliteValue>) -> String {
    let Some(entries) = attributes.and_then(|a| a.as_object()) else {
        return "1".to_string();
    };
    let parts: Vec<String> = entries
        .iter()
        .map(|(key, value)| {
            let type_clause = match value {
                Value::Number(_) => "entry.type IN ('integer', 'real')".to_string(),
                Value::Bool(b) => format!("entry.type = '{}'", if *b { "true" } else { "false" }),
                _ => "entry.type = 'text'".to_string(),
            };
            params.push(SqliteValue::Text(key.clone()));
            params.push(match value {
                Value::Bool(b) => SqliteValue::Number(if *b { 1.0 } else { 0.0 }),
                Value::Number(n) => SqliteValue::Number(n.as_f64().unwrap_or(0.0)),
                Value::String(text) => SqliteValue::Text(text.clone()),
                _ => SqliteValue::Null,
            });
            format!(
                "EXISTS (SELECT 1 FROM json_each({}) entry WHERE entry.key = ? AND {} AND entry.value = ?)",
                column, type_clause
            )
        })
        .collect();
    if parts.is_empty() {
        "1".to_string()
    } else {
        parts.join(" AND ")
    }
}

/// `getTrace(db, traceId)` — `undefined` → `None`.
pub fn get_trace(db: &mut dyn SqliteDatabase, trace_id: &str) -> Result<Option<Value>, ChordFailure> {
    let rows = db.all(
        "SELECT * FROM telemetry_spans WHERE trace_id = ? ORDER BY started_ms, id",
        &[SqliteValue::Text(trace_id.to_string())],
    )?;
    if rows.is_empty() {
        return Ok(None);
    }
    let spans: Vec<Value> = rows.iter().map(|row| stored_span(&zip_row(row, &SPAN_COLUMNS))).collect();
    let mut out = Map::new();
    out.insert("traceId".to_string(), Value::String(trace_id.to_string()));
    out.insert("spans".to_string(), Value::Array(spans));
    Ok(Some(Value::Object(out)))
}

#[derive(Clone, Debug, Default)]
pub struct TraceQuery {
    pub limit: Option<f64>,
    pub name: Option<String>,
    pub start_min: Option<f64>,
    pub start_max: Option<f64>,
    pub errors: bool,
    pub attributes: Option<Value>,
    pub cursor: Option<String>,
}

pub fn find_traces(db: &mut dyn SqliteDatabase, query: &TraceQuery) -> Result<Value, ChordFailure> {
    db.transaction(&mut |tx: &mut dyn SqliteExecutor| {
    let limit = query.limit.unwrap_or(20.0);
    let mut conditions: Vec<String> = Vec::new();
    let mut params: Vec<SqliteValue> = Vec::new();
    if let Some(name) = &query.name {
        conditions.push(
            "(SELECT name FROM telemetry_spans WHERE trace_id = heads.trace_id ORDER BY started_ms, id LIMIT 1) = ?"
                .to_string(),
        );
        params.push(SqliteValue::Text(name.clone()));
    }
    if let Some(start_min) = query.start_min {
        conditions.push("started_ms >= ?".to_string());
        params.push(SqliteValue::Number(start_min));
    }
    if let Some(start_max) = query.start_max {
        conditions.push("started_ms <= ?".to_string());
        params.push(SqliteValue::Number(start_max));
    }
    if query.errors {
        conditions.push(
            "EXISTS (SELECT 1 FROM telemetry_spans WHERE trace_id = heads.trace_id AND json_extract(status, '$.status') = 'error')"
                .to_string(),
        );
    }
    if query.attributes.is_some() {
        conditions.push(format!(
            "EXISTS (SELECT 1 FROM telemetry_spans candidate WHERE candidate.trace_id = heads.trace_id AND {})",
            attributes_sql(query.attributes.as_ref(), "candidate.attributes", &mut params)
        ));
    }
    if let Some(cursor) = &query.cursor {
        let parsed: Value =
            serde_json::from_str(cursor).map_err(|_| ChordFailure::Type("bad cursor".to_string()))?;
        let index_value = |at: usize| -> Value {
            match &parsed {
                Value::Array(items) => items.get(at).cloned().unwrap_or(Value::Null),
                Value::String(text) => text
                    .chars()
                    .nth(at)
                    .map(|c| Value::String(c.to_string()))
                    .unwrap_or(Value::Null),
                _ => Value::Null,
            }
        };
        let to_param = |value: Value| match value {
            Value::Number(number) => SqliteValue::Number(number.as_f64().unwrap_or(0.0)),
            Value::String(text) => SqliteValue::Text(text),
            Value::Bool(flag) => SqliteValue::Bool(flag),
            _ => SqliteValue::Null,
        };
        let first = index_value(0);
        let second = index_value(1);
        conditions.push("(started_ms < ? OR (started_ms = ? AND trace_id > ?))".to_string());
        params.push(to_param(first.clone()));
        params.push(to_param(first));
        params.push(to_param(second));
    }
    let heads_sql = format!(
        "WITH heads AS (\n\t\t\tSELECT trace_id, min(started_ms) started_ms FROM telemetry_spans GROUP BY trace_id\n\t\t) SELECT * FROM heads WHERE {} ORDER BY started_ms DESC, trace_id LIMIT ?",
        if conditions.is_empty() { "1".to_string() } else { conditions.join(" AND ") }
    );
    params.push(SqliteValue::Number(limit + 1.0));
    let mut heads_rows = tx.all(&heads_sql, &params)?;
    let more = heads_rows.len() as f64 > limit;
    if more {
        heads_rows.pop();
    }
    if heads_rows.is_empty() {
        let mut out = Map::new();
        out.insert("traces".to_string(), Value::Array(Vec::new()));
        return Ok(Value::Object(out));
    }
    let heads: Vec<(String, f64)> = heads_rows
        .iter()
        .map(|row| {
            let named = zip_row(row, &["trace_id", "started_ms"]);
            (
                sv_text(row_get(&named, "trace_id")),
                sv_number(row_get(&named, "started_ms")),
            )
        })
        .collect();
    let ids: Vec<Value> = heads.iter().map(|(id, _)| Value::String(id.clone())).collect();
    let rows = tx.all(
        "SELECT * FROM telemetry_spans WHERE trace_id IN (SELECT value FROM json_each(?)) ORDER BY started_ms, id",
        &[SqliteValue::Text(serde_json::to_string(&ids).unwrap_or_default())],
    )?;
    let mut grouped: Vec<(String, Vec<Value>)> = heads.iter().map(|(id, _)| (id.clone(), Vec::new())).collect();
    for row in &rows {
        let named = zip_row(row, &SPAN_COLUMNS);
        let trace_id = sv_text(row_get(&named, "trace_id"));
        if let Some(entry) = grouped.iter_mut().find(|(id, _)| *id == trace_id) {
            entry.1.push(stored_span(&named));
        }
    }
    let traces: Vec<Value> = grouped
        .into_iter()
        .map(|(trace_id, spans)| {
            let mut out = Map::new();
            out.insert("traceId".to_string(), Value::String(trace_id));
            out.insert("spans".to_string(), Value::Array(spans));
            Value::Object(out)
        })
        .collect();
    let mut out = Map::new();
    out.insert("traces".to_string(), Value::Array(traces));
    if more {
        let (last_id, last_started) = heads.last().expect("heads is non-empty").clone();
        let cursor = serde_json::to_string(&serde_json::json!([
            crate::jscompat::js_number_value(last_started),
            Value::String(last_id),
        ]))
        .unwrap_or_default();
        out.insert("cursor".to_string(), Value::String(cursor));
    }
    Ok(Value::Object(out))
    })
}

#[derive(Clone, Debug, Default)]
pub struct MetricQuery {
    pub name: String,
    pub start_min: Option<f64>,
    pub start_max: Option<f64>,
    pub attributes: Option<Value>,
}

/// `findMetrics(db, query)`.
pub fn find_metrics(db: &mut dyn SqliteDatabase, query: &MetricQuery) -> Result<Vec<Value>, ChordFailure> {
    let mut params: Vec<SqliteValue> = vec![SqliteValue::Text(query.name.clone())];
    let mut conditions: Vec<String> = vec!["name = ?".to_string()];
    if let Some(start_min) = query.start_min {
        conditions.push("interval_ms >= ?".to_string());
        params.push(SqliteValue::Number(start_min));
    }
    if let Some(start_max) = query.start_max {
        conditions.push("interval_ms <= ?".to_string());
        params.push(SqliteValue::Number(start_max));
    }
    conditions.push(attributes_sql(query.attributes.as_ref(), "attributes", &mut params));
    let sql = format!(
        "SELECT * FROM telemetry_metrics WHERE {} ORDER BY interval_ms, series_key",
        conditions.join(" AND ")
    );
    let rows = db.all(&sql, &params)?;
    Ok(rows
        .iter()
        .map(|row| {
            let row = &zip_row(row, &METRIC_COLUMNS);
            let mut out = Map::new();
            out.insert(
                "intervalMs".to_string(),
                js_number_value(sv_number(row_get(row, "interval_ms"))),
            );
            out.insert("name".to_string(), row_get(row, "name").to_json());
            out.insert("kind".to_string(), row_get(row, "kind").to_json());
            if !matches!(row_get(row, "unit"), SqliteValue::Null) {
                out.insert("unit".to_string(), row_get(row, "unit").to_json());
            }
            out.insert("attributes".to_string(), parse_json_column(row_get(row, "attributes")));
            out.insert("count".to_string(), js_number_value(sv_number(row_get(row, "count"))));
            out.insert("sum".to_string(), js_number_value(sv_number(row_get(row, "sum"))));
            out.insert("min".to_string(), js_number_value(sv_number(row_get(row, "min"))));
            out.insert("max".to_string(), js_number_value(sv_number(row_get(row, "max"))));
            Value::Object(out)
        })
        .collect())
}
