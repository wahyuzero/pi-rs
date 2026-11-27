use crate::jssemantics::{js_imul, js_u32_to_base36, utf16_units};

fn shr_unsigned(h: i32, n: u32) -> i32 {
    ((h as u32) >> n) as i32
}

/// `shortHash(str)` (hash.ts:3-12).
pub fn short_hash(input: &str) -> String {
    let mut h1: i32 = 0xdeadbeefu32 as i32;
    let mut h2: i32 = 0x41c6ce57u32 as i32;
    for ch in utf16_units(input) {
        let ch_i32 = ch as i32;
        h1 = js_imul(h1 ^ ch_i32, 2654435761u32 as i32);
        h2 = js_imul(h2 ^ ch_i32, 1597334677u32 as i32);
    }
    h1 = js_imul(h1 ^ shr_unsigned(h1, 16), 2246822507u32 as i32)
        ^ js_imul(h2 ^ shr_unsigned(h2, 13), 3266489909u32 as i32);
    h2 = js_imul(h2 ^ shr_unsigned(h2, 16), 2246822507u32 as i32)
        ^ js_imul(h1 ^ shr_unsigned(h1, 13), 3266489909u32 as i32);
    let h1u = h1 as u32;
    let h2u = h2 as u32;
    format!("{}{}", js_u32_to_base36(h2u), js_u32_to_base36(h1u))
}
