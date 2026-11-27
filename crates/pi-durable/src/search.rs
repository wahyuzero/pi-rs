#[derive(Debug, Clone)]
pub struct SearchDocument {
    pub name: String,
    pub text: String,
}

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "is", "it", "of", "on",
    "or", "that", "the", "this", "to", "with",
];

fn is_stop_word(term: &str) -> bool {
    STOP_WORDS.contains(&term)
}

fn stem(term: &str) -> String {
    let units = term.len();
    if units > 4 && term.ends_with("ies") {
        let mut out = String::from(&term[..units - 3]);
        out.push('y');
        return out;
    }
    if units > 4
        && (term.ends_with("ches")
            || term.ends_with("shes")
            || term.ends_with("sses")
            || term.ends_with("xes")
            || term.ends_with("zes"))
    {
        return term[..units - 2].to_string();
    }
    if units > 3 && term.ends_with('s') && !term.ends_with("ss") {
        return term[..units - 1].to_string();
    }
    term.to_string()
}

fn is_lower_alnum(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

fn split_lower_upper(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len()
            && is_lower_alnum(chars[i])
            && chars[i + 1].is_ascii_uppercase()
        {
            out.push(chars[i]);
            out.push(' ');
            out.push(chars[i + 1]);
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn split_upper_run(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_uppercase() {
            let mut run_end = i;
            while run_end < chars.len() && chars[run_end].is_ascii_uppercase() {
                run_end += 1;
            }
            if run_end - i >= 2 && run_end < chars.len() && chars[run_end].is_ascii_lowercase() {
                for c in &chars[i..run_end - 1] {
                    out.push(*c);
                }
                out.push(' ');
                out.push(chars[run_end - 1]);
                out.push(chars[run_end]);
                i = run_end + 1;
                continue;
            }
            out.push(chars[i]);
            i += 1;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Lowercase terms, split at camelCase boundaries and non-alphanumerics,
/// without stop words (search.ts:42-51).
pub fn tokenize(text: &str) -> Vec<String> {
    let lowered = split_upper_run(&split_lower_upper(text)).to_lowercase();
    lowered
        .split(|c: char| !is_lower_alnum(c))
        .filter(|term| !term.is_empty() && !is_stop_word(term))
        .map(stem)
        .collect()
}

pub fn rank_documents(
    query: &str,
    documents: &[SearchDocument],
    limit: f64,
) -> Vec<String> {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;

    let mut query_terms: Vec<String> = Vec::new();
    for term in tokenize(query) {
        if !query_terms.contains(&term) {
            query_terms.push(term);
        }
    }
    if query_terms.is_empty() || documents.is_empty() || limit <= 0.0 {
        return Vec::new();
    }

    let term_counts: Vec<std::collections::HashMap<String, f64>> = documents
        .iter()
        .map(|document| {
            let mut counts: std::collections::HashMap<String, f64> =
                std::collections::HashMap::new();
            for term in tokenize(&document.text) {
                *counts.entry(term).or_insert(0.0) += 1.0;
            }
            counts
        })
        .collect();

    let lengths: Vec<f64> = term_counts
        .iter()
        .map(|counts| counts.values().sum())
        .collect();
    let total: f64 = lengths.iter().sum();
    let average_length = {
        let avg = total / documents.len() as f64;
        if avg == 0.0 || avg.is_nan() {
            1.0
        } else {
            avg
        }
    };

    let idf: Vec<f64> = query_terms
        .iter()
        .map(|term| {
            let frequency = term_counts
                .iter()
                .filter(|counts| counts.contains_key(term.as_str()))
                .count() as f64;
            (1.0 + (documents.len() as f64 - frequency + 0.5) / (frequency + 0.5)).ln()
        })
        .collect();

    let mut matches: Vec<(String, f64)> = Vec::new();
    for (index, document) in documents.iter().enumerate() {
        let mut score = 0.0;
        for (term_index, term) in query_terms.iter().enumerate() {
            let count = match term_counts[index].get(term.as_str()) {
                Some(count) if *count != 0.0 => *count,
                _ => continue,
            };
            let norm = K1 * (1.0 - B + (B * lengths[index]) / average_length);
            score += idf[term_index] * ((count * (K1 + 1.0)) / (count + norm));
        }
        if score > 0.0 {
            matches.push((document.name.clone(), score));
        }
    }

    matches.sort_by(|left, right| {
        right
            .1
            .partial_cmp(&left.1)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    matches
        .into_iter()
        .take(limit as usize)
        .map(|(name, _)| name.to_string())
        .collect()
}
