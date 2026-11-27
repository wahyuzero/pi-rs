use serde_json::Value;

pub(crate) fn fold_json_parse_integers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            let folded = if let Some(int_value) = number.as_i64() {
                let as_f64 = int_value as f64;
                (as_f64 as i64 != int_value).then_some(as_f64)
            } else if let Some(uint_value) = number.as_u64() {
                let as_f64 = uint_value as f64;
                (as_f64 as u64 != uint_value).then_some(as_f64)
            } else {
                None
            };
            if let Some(as_f64) = folded {
                if let Some(float_number) = serde_json::Number::from_f64(as_f64) {
                    *number = float_number;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                fold_json_parse_integers(item);
            }
        }
        Value::Object(entries) => {
            for entry in entries.values_mut() {
                fold_json_parse_integers(entry);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fold_from_text(text: &str) -> Value {
        let mut value: Value = serde_json::from_str(text).expect("serde parse");
        fold_json_parse_integers(&mut value);
        value
    }

    #[test]
    fn folds_odd_above_2p53() {
        let v = fold_from_text("9007199254740993");
        assert_eq!(v.as_f64(), Some(9_007_199_254_740_992.0));
        let v = fold_from_text("9007199254740995");
        assert_eq!(v.as_f64(), Some(9_007_199_254_740_996.0));
        let v = fold_from_text("9007199254740997");
        assert_eq!(v.as_f64(), Some(9_007_199_254_740_996.0));
    }

    #[test]
    fn folds_negative_odd() {
        // -(2^53+5) → -(2^53+4).
        let v = fold_from_text("-9007199254740997");
        assert_eq!(v.as_f64(), Some(-9_007_199_254_740_996.0));
        // -(2^53+1) → -2^53.
        let v = fold_from_text("-9007199254740993");
        assert_eq!(v.as_f64(), Some(-9_007_199_254_740_992.0));
    }

    #[test]
    fn keeps_even_representable_integers() {
        let v = fold_from_text("9007199254740994");
        assert!(v.is_i64(), "must remain exact integer");
        assert_eq!(v.as_i64(), Some(9_007_199_254_740_994));
        let v = fold_from_text("18014398509481984");
        assert_eq!(v.as_i64(), Some(18_014_398_509_481_984));
    }

    #[test]
    fn keeps_small_and_safe_integers() {
        for text in ["0", "1", "-5", "2", "9007199254740991", "-9007199254740991"] {
            let v = fold_from_text(text);
            assert!(v.is_i64() || v.is_u64(), "{text} must remain integer");
        }
        let v = fold_from_text("-0");
        assert!(v.is_f64(), "-0 must remain float");
        let v = fold_from_text("-9223372036854775808");
        assert_eq!(v.as_i64(), Some(i64::MIN));
    }

    #[test]
    fn folds_u64_above_i64_range() {
        let v = fold_from_text("10000000000000000001");
        assert_eq!(v.as_f64(), Some(1e19));
        let v = fold_from_text("18446744073709551615");
        assert_eq!(v.as_f64(), Some(18446744073709551616.0));
    }

    #[test]
    fn leaves_floats_and_non_numbers_untouched() {
        let v = fold_from_text(r#"{"a":9007199254740993.0,"b":"9007199254740993","c":[1e21,true,null]}"#);
        assert!(v["a"].is_f64());
        assert_eq!(v["b"], json!("9007199254740993"));
        assert!(v["c"][0].is_f64());
    }

    #[test]
    fn folds_nested_structures() {
        let v = fold_from_text(r#"{"deep":{"list":[9007199254740993,{"x":-9007199254740997}]}}"#);
        assert_eq!(v["deep"]["list"][0].as_f64(), Some(9_007_199_254_740_992.0));
        assert_eq!(v["deep"]["list"][1]["x"].as_f64(), Some(-9_007_199_254_740_996.0));
    }

    #[test]
    fn serialization_matches_js_tostring() {
        let v = fold_from_text("9007199254740993");
        let number = v.as_f64().expect("f64");
        assert_eq!(
            crate::jssemantics::js_number_to_string(number),
            "9007199254740992"
        );
    }
}
