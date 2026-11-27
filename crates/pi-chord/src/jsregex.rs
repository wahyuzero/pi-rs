pub const TOO_NESTED: &str =
    "Out of memory: Invalid regular expression: too many nested disjunctions";

const MAX_PARSE_DEPTH: usize = 128;

const STEP_BUDGET: u32 = 200_000;

enum ParseError {
    Invalid,
    TooNested,
}

pub fn try_test(pattern: &str, value: &str) -> Result<bool, String> {
    let ast = match parse(pattern) {
        Ok(ast) => ast,
        Err(ParseError::TooNested) => return Err(TOO_NESTED.to_string()),
        Err(ParseError::Invalid) => return Ok(false),
    };
    let text: Vec<char> = value.chars().collect();
    let budget = std::cell::Cell::new(STEP_BUDGET);
    for start in 0..=text.len() {
        if m_nodes(std::slice::from_ref(&ast), start, &text, &budget, &|_| true) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn test(pattern: &str, value: &str) -> bool {
    try_test(pattern, value).unwrap_or(false)
}

#[derive(Debug, Clone)]
enum Node {
    Char(char),
    Any,
    Class { negated: bool, items: Vec<ClassItem> },
    Start,
    End,
    WordBoundary(bool),
    Alt(Vec<Vec<Node>>),
    Repeat { node: Box<Node>, min: u32, max: Option<u32>, greedy: bool },
}

#[derive(Debug, Clone)]
enum ClassItem {
    Ch(char),
    Range(char, char),
    Digit(bool),
    Word(bool),
    Space(bool),
}

// ─── parser ──────────────────────────────────────────────────────────────────

fn parse(pattern: &str) -> Result<Node, ParseError> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut parser = Parser { chars: &chars, pos: 0, depth: 0 };
    let ast = parser.parse_alt()?;
    if parser.pos != parser.chars.len() {
        return Err(ParseError::Invalid);
    }
    Ok(ast)
}

struct Parser<'a> {
    chars: &'a [char],
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_alt(&mut self) -> Result<Node, ParseError> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        Ok(Node::Alt(branches))
    }

    fn parse_seq(&mut self) -> Result<Vec<Node>, ParseError> {
        let mut nodes = Vec::new();
        loop {
            match self.peek() {
                None | Some('|') | Some(')') => break,
                _ => {}
            }
            let atom = self.parse_atom()?;
            let atom = self.parse_quantifier(atom)?;
            nodes.push(atom);
        }
        Ok(nodes)
    }

    fn parse_atom(&mut self) -> Result<Node, ParseError> {
        let c = self.bump().ok_or(ParseError::Invalid)?;
        match c {
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '.' => Ok(Node::Any),
            '(' => {
                self.depth += 1;
                if self.depth > MAX_PARSE_DEPTH {
                    self.depth -= 1;
                    return Err(ParseError::TooNested);
                }
                let out = if self.peek() == Some('?') {
                    self.pos += 1;
                    if self.bump().ok_or(ParseError::Invalid)? != ':' {
                        return Err(ParseError::Invalid);
                    }
                    let inner = self.parse_alt()?;
                    if self.bump() != Some(')') {
                        return Err(ParseError::Invalid);
                    }
                    inner
                } else {
                    let inner = self.parse_alt()?;
                    if self.bump() != Some(')') {
                        return Err(ParseError::Invalid);
                    }
                    inner
                };
                self.depth -= 1;
                Ok(out)
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            other => Ok(Node::Char(other)),
        }
    }

    fn parse_quantifier(&mut self, atom: Node) -> Result<Node, ParseError> {
        let (min, max) = match self.peek() {
            None => return Ok(atom),
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') => {
                self.pos += 1;
                let min = self.parse_u32()?;
                let max = match self.peek() {
                    Some('}') => {
                        self.pos += 1;
                        Some(min)
                    }
                    Some(',') => {
                        self.pos += 1;
                        if self.peek() == Some('}') {
                            self.pos += 1;
                            None
                        } else {
                            let hi = self.parse_u32()?;
                            if self.bump() != Some('}') {
                                return Err(ParseError::Invalid);
                            }
                            Some(hi)
                        }
                    }
                    _ => return Err(ParseError::Invalid),
                };
                if max.is_some_and(|hi| hi < min) {
                    return Err(ParseError::Invalid);
                }
                (min, max)
            }
            _ => return Ok(atom),
        };
        let greedy = if self.peek() == Some('?') {
            self.pos += 1;
            false
        } else {
            true
        };
        Ok(Node::Repeat { node: Box::new(atom), min, max, greedy })
    }

    fn parse_u32(&mut self) -> Result<u32, ParseError> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(ParseError::Invalid);
        }
        let digits: String = self.chars[start..self.pos].iter().collect();
        Ok(digits.parse::<u64>().unwrap_or(u64::MAX).min(u64::from(u32::MAX)) as u32)
    }

    fn parse_escape(&mut self) -> Result<Node, ParseError> {
        let e = self.bump().ok_or(ParseError::Invalid)?;
        match e {
            'd' => Ok(Node::Class { negated: false, items: vec![ClassItem::Digit(true)] }),
            'D' => Ok(Node::Class { negated: false, items: vec![ClassItem::Digit(false)] }),
            'w' => Ok(Node::Class { negated: false, items: vec![ClassItem::Word(true)] }),
            'W' => Ok(Node::Class { negated: false, items: vec![ClassItem::Word(false)] }),
            's' => Ok(Node::Class { negated: false, items: vec![ClassItem::Space(true)] }),
            'S' => Ok(Node::Class { negated: false, items: vec![ClassItem::Space(false)] }),
            'b' => Ok(Node::WordBoundary(true)),
            'B' => Ok(Node::WordBoundary(false)),
            _ => Ok(Node::Char(escape_char(e).ok_or(ParseError::Invalid)?)),
        }
    }

    fn parse_class(&mut self) -> Result<Node, ParseError> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        loop {
            let c = self.bump().ok_or(ParseError::Invalid)?;
            if c == ']' {
                break;
            }
            let low = if c == '\\' {
                let e = self.bump().ok_or(ParseError::Invalid)?;
                match e {
                    'd' => {
                        items.push(ClassItem::Digit(true));
                        continue;
                    }
                    'D' => {
                        items.push(ClassItem::Digit(false));
                        continue;
                    }
                    'w' => {
                        items.push(ClassItem::Word(true));
                        continue;
                    }
                    'W' => {
                        items.push(ClassItem::Word(false));
                        continue;
                    }
                    's' => {
                        items.push(ClassItem::Space(true));
                        continue;
                    }
                    'S' => {
                        items.push(ClassItem::Space(false));
                        continue;
                    }
                    'b' => '\u{8}',
                    other => escape_char(other).ok_or(ParseError::Invalid)?,
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&n| n != ']') {
                self.pos += 1;
                let next = self.bump().ok_or(ParseError::Invalid)?;
                let high = if next == '\\' {
                    escape_char(self.bump().ok_or(ParseError::Invalid)?).ok_or(ParseError::Invalid)?
                } else {
                    next
                };
                if high < low {
                    return Err(ParseError::Invalid);
                }
                items.push(ClassItem::Range(low, high));
            } else {
                items.push(ClassItem::Ch(low));
            }
        }
        Ok(Node::Class { negated, items })
    }
}

fn escape_char(e: char) -> Option<char> {
    match e {
        'n' => Some('\n'),
        'r' => Some('\r'),
        't' => Some('\t'),
        'f' => Some('\u{c}'),
        'v' => Some('\u{b}'),
        '0' => Some('\0'),
        'x' | 'u' => None,
        '.' | '*' | '+' | '?' | '^' | '$' | '{' | '}' | '(' | ')' | '|' | '[' | ']' | '\\' | '/' | '-' => {
            Some(e)
        }
        _ => None,
    }
}

fn m_nodes(
    seq: &[Node],
    pos: usize,
    text: &[char],
    budget: &std::cell::Cell<u32>,
    k: &dyn Fn(usize) -> bool,
) -> bool {
    match seq.split_first() {
        None => k(pos),
        Some((first, rest)) => m_atom(first, pos, text, budget, &|next| {
            m_nodes(rest, next, text, budget, k)
        }),
    }
}

fn m_atom(
    node: &Node,
    pos: usize,
    text: &[char],
    budget: &std::cell::Cell<u32>,
    k: &dyn Fn(usize) -> bool,
) -> bool {
    let left = budget.get();
    if left == 0 {
        return false;
    }
    budget.set(left - 1);
    match node {
        Node::Char(c) => text.get(pos) == Some(c) && k(pos + 1),
        Node::Any => matches!(text.get(pos), Some(c) if !is_line_terminator(*c)) && k(pos + 1),
        Node::Class { negated, items } => {
            matches!(text.get(pos), Some(c) if class_match(*negated, items, *c)) && k(pos + 1)
        }
        Node::Start => pos == 0 && k(pos),
        Node::End => pos == text.len() && k(pos),
        Node::WordBoundary(expected) => (word_boundary(text, pos) == *expected) && k(pos),
        Node::Alt(branches) => branches.iter().any(|branch| m_nodes(branch, pos, text, budget, k)),
        Node::Repeat { node, min, max, greedy } => {
            m_repeat(node, *min, *max, *greedy, 0, pos, text, budget, k)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn m_repeat(
    node: &Node,
    min: u32,
    max: Option<u32>,
    greedy: bool,
    count: u32,
    pos: usize,
    text: &[char],
    budget: &std::cell::Cell<u32>,
    k: &dyn Fn(usize) -> bool,
) -> bool {
    let can_more = max.is_none_or(|hi| count < hi);
    let more = can_more
        && m_atom(node, pos, text, budget, &|next| {
            if next == pos {
                k(pos)
            } else {
                m_repeat(node, min, max, greedy, count + 1, next, text, budget, k)
            }
        });
    let done = count >= min && k(pos);
    if greedy {
        more || done
    } else {
        done || more
    }
}

fn class_match(negated: bool, items: &[ClassItem], c: char) -> bool {
    let hit = items.iter().any(|item| match item {
        ClassItem::Ch(x) => *x == c,
        ClassItem::Range(lo, hi) => *lo <= c && c <= *hi,
        ClassItem::Digit(positive) => c.is_ascii_digit() == *positive,
        ClassItem::Word(positive) => is_word_char(c) == *positive,
        ClassItem::Space(positive) => is_js_space(c) == *positive,
    });
    hit != negated
}

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_js_space(c: char) -> bool {
    crate::jscompat::is_js_whitespace(c)
}

fn word_boundary(text: &[char], pos: usize) -> bool {
    let before = pos > 0 && is_word_char(text[pos - 1]);
    let after = pos < text.len() && is_word_char(text[pos]);
    before != after
}

#[cfg(test)]
mod tests {
    use super::{test, try_test};

    #[test]
    fn literal_and_anchored() {
        assert!(!test("^z", "ab"));
        assert!(test("^z", "zebra"));
        // Unanchored search.
        assert!(test("z", "abz"));
        assert!(test("o$", "foo"));
        assert!(!test("^o$", "foo"));
    }

    #[test]
    fn class_quantifier_group() {
        assert!(test("[0-9]+", "abc123"));
        assert!(!test("[0-9]+", "abc"));
        assert!(test("^\\d{3}-\\d{4}$", "555-1234"));
        assert!(!test("^\\d{3}-\\d{4}$", "55-1234"));
        assert!(test("^(foo|bar)baz$", "foobaz"));
        assert!(!test("^(foo|bar)baz$", "foobax"));
        assert!(test("^(?:ab)+$", "abab"));
        assert!(test("a{2,3}", "aaa"));
        assert!(test("^a+$", "aaa"));
        assert!(test("^colou?r$", "color"));
        assert!(test("[^ab]", "cat"));
        assert!(!test("^a.c$", "a\nc"));
        assert!(test("^\\w+\\s\\w+$", "foo bar"));
        assert!(test("\\bword\\b", "a word here"));
        assert!(!test("\\Bword", "word"));
        assert!(test("^é$", "é")); // code point non-ASCII
        assert!(test("^[a-z]+[0-9]+$", "abc123"));
        assert!(!test("^[a-z]+[0-9]+$", "abc12x"));
        assert!(test("^z$", "z"));
        assert!(test("cat$", "tomcat"));
    }

    #[test]
    fn pattern_unsupported_fail_closed() {
        assert!(!test("[", "a"));
        assert!(!test("(?=x)y", "xy"));
        assert!(!test("a\\q", "aq"));
        assert!(!test("a{3,1}", "aaa"));
        assert!(!test("\\u0041", "A"));
        assert!(!test("\\x41", "A"));
    }

    #[test]
    fn depth_guard_not_abort() {
        let poc = format!("{}{}", "(".repeat(50_000), ")".repeat(50_000));
        assert_eq!(try_test(&poc, "a"), Err(super::TOO_NESTED.to_string()));
        assert!(!test(&poc, "a"));
        assert_eq!(try_test(&"(".repeat(50_000), "a"), Err(super::TOO_NESTED.to_string()));
        let deep_ok = format!("{}a{}", "(".repeat(120), ")".repeat(120));
        assert_eq!(try_test(&deep_ok, "a"), Ok(true));
        let deep_no = format!("{}a{}", "(".repeat(129), ")".repeat(129));
        assert_eq!(try_test(&deep_no, "a"), Err(super::TOO_NESTED.to_string()));
    }

    #[test]
    fn step_budget_hostile_quantifier() {
        let hostile = format!("{}b", "a".repeat(22));
        assert_eq!(try_test("(a+)+$", &hostile), Ok(false));
        assert_eq!(try_test("(x+x+)+y", &format!("{}z", "x".repeat(22))), Ok(false));
        assert_eq!(try_test("(a+)+b", "xaaab"), Ok(true));
    }
}
