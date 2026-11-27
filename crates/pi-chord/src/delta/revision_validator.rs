use serde_json::Value;

use crate::errors::ChordFailure;

/// `JsonRevisionValidator` (revision-validator.ts:8).
#[derive(Default)]
pub struct JsonRevisionValidator {
    validated: Vec<String>,
}

impl JsonRevisionValidator {
    pub fn new() -> JsonRevisionValidator {
        JsonRevisionValidator::default()
    }

    pub fn validate(&mut self, value: &Value) -> Result<Value, ChordFailure> {
        let mut ancestors: Vec<String> = Vec::new();
        self.validate_inner(value, &mut ancestors)
    }

    fn validate_inner(
        &mut self,
        value: &Value,
        ancestors: &mut Vec<String>,
    ) -> Result<Value, ChordFailure> {
        let is_container = matches!(value, Value::Object(_) | Value::Array(_));
        if !is_container {
            // assertPrimitive (revision-validator.ts:44).
            return match value {
                Value::Null | Value::Bool(_) | Value::String(_) => Ok(value.clone()),
                Value::Number(n) if n.as_f64().map(|f| f.is_finite()).unwrap_or(true) => {
                    Ok(value.clone())
                }
                _ => Err(ChordFailure::Type(
                    "Replicated state values must be strict JSON".to_string(),
                )),
            };
        }
        let canonical = crate::schema::canonical_json(value);
        if self.validated.iter().any(|k| *k == canonical) {
            return Ok(value.clone());
        }
        if ancestors.iter().any(|k| *k == canonical) {
            return Err(ChordFailure::Type(
                "Replicated state cannot contain cycles".to_string(),
            ));
        }
        ancestors.push(canonical.clone());
        let result = (|| -> Result<(), ChordFailure> {
            match value {
                Value::Array(items) => {
                    for item in items {
                        self.validate_inner(item, ancestors)?;
                    }
                    Ok(())
                }
                Value::Object(map) => {
                    for item in map.values() {
                        self.validate_inner(item, ancestors)?;
                    }
                    Ok(())
                }
                _ => unreachable!("container already filtered"),
            }
        })();
        ancestors.pop();
        result?;
        self.validated.push(canonical);
        Ok(value.clone())
    }
}
