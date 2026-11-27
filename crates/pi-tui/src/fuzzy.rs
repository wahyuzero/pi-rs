#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FuzzyMatch {
    pub matches: bool,
    pub score: f64,
}

/// `scorePositions(textLower, positions)` — unit UTF-16.
fn score_positions(text_lower: &[u16], positions: &[usize]) -> f64 {
    let mut score = 0.0f64;
    let mut last_match_index: i64 = -1;
    let mut consecutive_matches = 0i64;

    for &i in positions {
        let i = i as i64;
        // Reward consecutive matches
        if last_match_index == i - 1 {
            consecutive_matches += 1;
            score -= (consecutive_matches * 5) as f64;
        } else {
            consecutive_matches = 0;
            // Penalize gaps
            if last_match_index >= 0 {
                score += ((i - last_match_index - 1) * 2) as f64;
            }
        }

        if i == 0 || is_boundary_unit(text_lower[(i - 1) as usize]) {
            score -= 10.0;
        }

        // Slight penalty for later matches
        score += i as f64 * 0.1;

        last_match_index = i;
    }

    score
}

fn is_boundary_unit(unit: u16) -> bool {
    match char::from_u32(u32::from(unit)) {
        Some(c) => js_semantics::is_js_ws(c) || matches!(c, '-' | '_' | '.' | '/' | ':'),
        None => false,
    }
}

/// `matchQuery(normalizedQuery, textLower)`.
fn match_query(normalized_query: &[u16], text_lower: &[u16]) -> FuzzyMatch {
    if normalized_query.is_empty() {
        return FuzzyMatch { matches: true, score: 0.0 };
    }

    if normalized_query.len() > text_lower.len() {
        return FuzzyMatch { matches: false, score: 0.0 };
    }

    let mut positions: Vec<usize> = Vec::new();
    let mut last_match_index: i64 = -1;
    for &q in normalized_query {
        let start = (last_match_index + 1) as usize;
        let found = if start <= text_lower.len() {
            text_lower[start..].iter().position(|&u| u == q).map(|off| off + start)
        } else {
            None
        };
        let Some(i) = found else {
            return FuzzyMatch { matches: false, score: 0.0 };
        };
        positions.push(i);
        last_match_index = i as i64;
    }

    let mut score = score_positions(text_lower, &positions);

    let mut start = find_sub(text_lower, normalized_query, 0);
    while let Some(s) = start {
        for (k, pos) in positions.iter_mut().enumerate() {
            *pos = s + k;
        }
        score = score.min(score_positions(text_lower, &positions));
        start = find_sub(text_lower, normalized_query, s + 1);
    }

    if normalized_query == text_lower {
        score -= 100.0;
    }

    FuzzyMatch { matches: true, score }
}

fn find_sub(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(haystack.len()));
    }
    if from >= haystack.len() || needle.len() > haystack.len() - from {
        return None;
    }
    (from..=haystack.len() - needle.len())
        .find(|&i| &haystack[i..i + needle.len()] == needle)
}

/// `fuzzyMatch(query, text)`.
pub fn fuzzy_match(query: &str, text: &str) -> FuzzyMatch {
    let query_lower = query.to_lowercase();
    let text_lower = text.to_lowercase();
    let query_units: Vec<u16> = query_lower.encode_utf16().collect();
    let text_units: Vec<u16> = text_lower.encode_utf16().collect();

    let primary_match = match_query(&query_units, &text_units);
    if primary_match.matches {
        return primary_match;
    }

    let swapped_query = swap_alphanumeric(&query_units);
    let Some(swapped) = swapped_query else {
        return primary_match;
    };

    let swapped_match = match_query(&swapped, &text_units);
    if !swapped_match.matches {
        return primary_match;
    }

    FuzzyMatch { matches: true, score: swapped_match.score + 5.0 }
}

fn swap_alphanumeric(units: &[u16]) -> Option<Vec<u16>> {
    let is_lower = |u: u16| (b'a' as u16..=b'z' as u16).contains(&u);
    let is_digit = |u: u16| (b'0' as u16..=b'9' as u16).contains(&u);
    let letters: Vec<u16> = units.iter().copied().take_while(|&u| is_lower(u)).collect();
    if letters.len() == units.len() {
        return None;
    }
    let rest = &units[letters.len()..];
    if rest.iter().all(|&u| is_digit(u)) {
        // letters+digits → digits+letters
        return Some([rest.to_vec(), letters].concat());
    }
    let digits: Vec<u16> = units.iter().copied().take_while(|&u| is_digit(u)).collect();
    if !digits.is_empty() && units[digits.len()..].iter().all(|&u| is_lower(u)) {
        // digits+letters → letters+digits
        return Some([units[digits.len()..].to_vec(), digits].concat());
    }
    None
}

pub fn fuzzy_filter(items: &[String], query: &str) -> Vec<String> {
    let indices = fuzzy_filter_by_key(items, query, |s| s.clone());
    indices.into_iter().map(|i| items[i].clone()).collect()
}

pub fn fuzzy_filter_by_key<T, F: Fn(&T) -> String>(items: &[T], query: &str, get_text: F) -> Vec<usize> {
    if js_semantics::js_trim(query).is_empty() {
        return (0..items.len()).collect();
    }

    // query.trim().split(/[\s/]+/).filter(len > 0)
    let tokens: Vec<&str> = js_semantics::js_trim(query)
        .split(|c| js_semantics::is_js_ws(c) || c == '/')
        .filter(|t| !t.is_empty())
        .collect();

    if tokens.is_empty() {
        return (0..items.len()).collect();
    }

    let mut results: Vec<(usize, f64)> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let text = get_text(item);
        let mut total_score = 0.0f64;
        let mut all_match = true;

        for token in &tokens {
            let token_units: Vec<u16> = token.to_lowercase().encode_utf16().collect();
            let text_units: Vec<u16> = text.to_lowercase().encode_utf16().collect();
            let m = match_query(&token_units, &text_units);
            if m.matches {
                total_score += m.score;
            } else {
                all_match = false;
                break;
            }
        }

        if all_match {
            results.push((idx, total_score));
        }
    }

    results.sort_by(|a, b| a.1.total_cmp(&b.1));
    results.into_iter().map(|(idx, _)| idx).collect()
}

pub fn fuzzy_filter_by_indices<T, F: Fn(&T) -> String>(
    items: &[T],
    indices: &[usize],
    query: &str,
    get_text: F,
) -> Vec<usize> {
    let mut results: Vec<(usize, f64)> = Vec::new();
    if js_semantics::js_trim(query).is_empty() {
        return indices.to_vec();
    }
    let tokens: Vec<&str> = js_semantics::js_trim(query)
        .split(|c| js_semantics::is_js_ws(c) || c == '/')
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return indices.to_vec();
    }
    for &idx in indices {
        let text = get_text(&items[idx]);
        let mut total_score = 0.0f64;
        let mut all_match = true;
        for token in &tokens {
            let token_units: Vec<u16> = token.to_lowercase().encode_utf16().collect();
            let text_units: Vec<u16> = text.to_lowercase().encode_utf16().collect();
            let m = match_query(&token_units, &text_units);
            if m.matches {
                total_score += m.score;
            } else {
                all_match = false;
                break;
            }
        }
        if all_match {
            results.push((idx, total_score));
        }
    }
    results.sort_by(|a, b| a.1.total_cmp(&b.1));
    results.into_iter().map(|(idx, _)| idx).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_matches() {
        assert!(fuzzy_match("abc", "abcdef").matches);
        assert!(!fuzzy_match("az", "abcdef").matches);
        assert_eq!(fuzzy_match("", "anything").score, 0.0);
        // exact match bonus
        assert!(fuzzy_match("abc", "abc").score <= -100.0 + 1e-9);
    }

    #[test]
    fn boundary_reward() {
        let at_start = fuzzy_match("f", "foo").score;
        let in_middle = fuzzy_match("o", "xoo").score;
        assert!(at_start < in_middle);
    }

    #[test]
    fn swap_digits() {
        assert!(fuzzy_match("2fa", "totp 2fa").matches);
        assert!(fuzzy_match("fa2", "totp 2fa").matches);
    }
}
