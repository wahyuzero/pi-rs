use crate::utf16_json::decode_utf16_units;

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..=0xDBFF).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&unit)
}

pub fn sanitize_surrogates(text: &str) -> String {
    let units = decode_utf16_units(text);
    let mut kept: Vec<u16> = Vec::with_capacity(units.len());
    for (index, &unit) in units.iter().enumerate() {
        let next_is_low = units.get(index + 1).copied().map_or(false, is_low_surrogate);
        let prev_is_high = if index == 0 {
            false
        } else {
            units.get(index - 1).copied().map_or(false, is_high_surrogate)
        };
        let drop_it = (is_high_surrogate(unit) && !next_is_low) || (is_low_surrogate(unit) && !prev_is_high);
        if !drop_it {
            kept.push(unit);
        }
    }
    String::from_utf16_lossy(&kept)
}
