use serde_json::{Map, Value};

pub fn provider_headers_to_record(
    header_sources: &[Option<&Map<String, Value>>],
) -> Option<Map<String, Value>> {
    let mut merged: Vec<(String, String, Value)> = Vec::new();
    for source in header_sources.iter().flatten() {
        for (name, value) in source.iter() {
            let normalized = name.to_lowercase();
            merged.retain(|(existing_norm, _, _)| *existing_norm != normalized);
            if !value.is_null() {
                merged.push((normalized, name.clone(), value.clone()));
            }
        }
    }
    if merged.is_empty() {
        return None;
    }
    let mut out = Map::new();
    for (_normalized, original_name, value) in merged {
        out.insert(original_name, value);
    }
    Some(out)
}
