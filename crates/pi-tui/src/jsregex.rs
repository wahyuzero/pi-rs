use crate::generated::unicode_tables;

fn member(ranges: &[u32], cp: u32) -> bool {
    let (mut lo, mut hi) = (0usize, ranges.len() / 2);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let (start, end) = (ranges[mid * 2], ranges[mid * 2 + 1]);
        if cp < start {
            hi = mid;
        } else if cp > end {
            lo = mid + 1;
        } else {
            return true;
        }
    }
    false
}

pub fn is_js_ws_cp(cp: u32) -> bool {
    member(unicode_tables::JS_WS, cp)
}

pub fn is_cjk_friendly_cp(cp: u32) -> bool {
    member(unicode_tables::CJK_FRIENDLY, cp)
}

fn prop_predicate(name: &str) -> Option<fn(u32) -> bool> {
    Some(match name {
        "P" | "Punct" | "Punctuation" => |cp: u32| member(unicode_tables::PUNCTUATION, cp),
        "S" | "Symbol" => |cp: u32| member(unicode_tables::SYMBOL, cp),
        "L" | "Letter" => |cp: u32| member(unicode_tables::LETTER, cp),
        "N" | "Number" => |cp: u32| member(unicode_tables::NUMBER, cp),
        "Pi" | "Initial_Punctuation" => |cp: u32| member(unicode_tables::INITIAL_PUNCTUATION, cp),
        "Ps" | "Open_Punctuation" => |cp: u32| member(unicode_tables::OPEN_PUNCTUATION, cp),
        _ => return None,
    })
}

// ======================================================================
// AST
// ======================================================================

#[derive(Debug, Clone)]
enum Node {
    Char(CharMatcher),
    Any,
    Alt(Vec<Vec<Node>>),
    Seq(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: Option<u32>,
        lazy: bool,
    },
    Group {
        index: usize,
        node: Box<Node>,
    },
    Backref(usize),
    StartLine,
    EndLine,
    WordBoundary(bool), // \b (true) / \B (false) — \w ASCII
    Look {
        behind: bool,
        negate: bool,
        node: Box<Node>,
    },
}

#[derive(Debug, Clone)]
enum CharMatcher {
    Cp(u32, bool), // codepoint + fold (flag i)
    Class(Box<ClassSpec>),
}

#[derive(Debug, Clone, Default)]
struct ClassSpec {
    negate: bool,
    items: Vec<ClassItem>,
}

#[derive(Debug, Clone)]
enum ClassItem {
    Char(u32),
    Range(u32, u32),
    Digit(bool), // \d (false) / \D (true)
    Ws(bool),    // \s / \S
    Word(bool),  // \w / \W
    Prop(fn(u32) -> bool, bool), // \p{..} / \P{..}
}

struct Parser {
    src: Vec<char>,
    pos: usize,
    fold: bool,
    n_groups: usize,
    named: Vec<(String, usize)>,
}

enum ClassAtom {
    Cp(u32),
    Item(ClassItem),
}

enum Escaped {
    Char(CharMatcher),
    Backref(usize),
}

impl Parser {
    fn err(&self, msg: &str) -> String {
        format!("jsregex compile error at {} (byte {}): {}", self.charpos(), self.pos, msg)
    }

    fn charpos(&self) -> usize {
        self.pos
    }

    fn peek(&self) -> Option<char> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, off: usize) -> Option<char> {
        self.src.get(self.pos + off).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    fn parse_pattern(&mut self) -> Result<Node, String> {
        let alts = self.parse_alternatives()?;
        if self.pos != self.src.len() {
            return Err(self.err("trailing input (unclosed group?)"));
        }
        Ok(seq_to_node_vec(alts))
    }

    fn parse_alternatives(&mut self) -> Result<Vec<Vec<Node>>, String> {
        let mut alts = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            alts.push(self.parse_seq()?);
        }
        Ok(alts)
    }

    fn parse_seq(&mut self) -> Result<Vec<Node>, String> {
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

    fn parse_quantifier(&mut self, atom: Node) -> Result<Node, String> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.pos += 1;
                (0u32, None)
            }
            Some('+') => {
                self.pos += 1;
                (1u32, None)
            }
            Some('?') => {
                self.pos += 1;
                (0u32, Some(1u32))
            }
            Some('{') => {
                let save = self.pos;
                self.pos += 1;
                let mut m = String::new();
                while matches!(self.peek(), Some('0'..='9')) {
                    m.push(self.bump().unwrap());
                }
                if m.is_empty() {
                    self.pos = save;
                    return Ok(atom);
                }
                let min: u32 = m.parse().map_err(|_| self.err("quantifier min"))?;
                let max = match self.peek() {
                    Some('}') => {
                        self.pos += 1;
                        Some(min)
                    }
                    Some(',') => {
                        self.pos += 1;
                        let mut n = String::new();
                        while matches!(self.peek(), Some('0'..='9')) {
                            n.push(self.bump().unwrap());
                        }
                        if self.bump() != Some('}') {
                            self.pos = save;
                            return Ok(atom);
                        }
                        if n.is_empty() {
                            None
                        } else {
                            Some(n.parse().map_err(|_| self.err("quantifier max"))?)
                        }
                    }
                    _ => {
                        self.pos = save;
                        return Ok(atom);
                    }
                };
                (min, max)
            }
            _ => return Ok(atom),
        };
        let lazy = if self.peek() == Some('?') {
            self.pos += 1;
            true
        } else {
            false
        };
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            lazy,
        })
    }

    fn expect_close(&mut self) -> Result<(), String> {
        if self.bump() == Some(')') {
            Ok(())
        } else {
            Err(self.err("expected )"))
        }
    }

    fn parse_atom(&mut self) -> Result<Node, String> {
        match self.bump() {
            Some('^') => Ok(Node::StartLine),
            Some('$') => Ok(Node::EndLine),
            Some('.') => Ok(Node::Any),
            Some('(') => {
                if self.peek() == Some('?') {
                    self.pos += 1;
                    match self.bump() {
                        Some(':') => {
                            let alts = self.parse_alternatives()?;
                            self.expect_close()?;
                            Ok(seq_node_from_alts(alts))
                        }
                        Some('=') => {
                            let alts = self.parse_alternatives()?;
                            self.expect_close()?;
                            Ok(Node::Look {
                                behind: false,
                                negate: false,
                                node: Box::new(seq_node_from_alts(alts)),
                            })
                        }
                        Some('!') => {
                            let alts = self.parse_alternatives()?;
                            self.expect_close()?;
                            Ok(Node::Look {
                                behind: false,
                                negate: true,
                                node: Box::new(seq_node_from_alts(alts)),
                            })
                        }
                        Some('<') => match self.peek() {
                            Some('=') | Some('!') => {
                                let negate = self.bump() == Some('!');
                                let alts = self.parse_alternatives()?;
                                self.expect_close()?;
                                Ok(Node::Look {
                                    behind: true,
                                    negate,
                                    node: Box::new(seq_node_from_alts(alts)),
                                })
                            }
                            _ => {
                                // named group (?<name>..)
                                let mut name = String::new();
                                while let Some(c) = self.bump() {
                                    if c == '>' {
                                        break;
                                    }
                                    name.push(c);
                                }
                                self.n_groups += 1;
                                let index = self.n_groups;
                                self.named.push((name, index));
                                let alts = self.parse_alternatives()?;
                                self.expect_close()?;
                                Ok(Node::Group {
                                    index,
                                    node: Box::new(seq_node_from_alts(alts)),
                                })
                            }
                        },
                        _ => Err(self.err("unsupported (? group")),
                    }
                } else {
                    self.n_groups += 1;
                    let index = self.n_groups;
                    let alts = self.parse_alternatives()?;
                    self.expect_close()?;
                    Ok(Node::Group {
                        index,
                        node: Box::new(seq_node_from_alts(alts)),
                    })
                }
            }
            Some('[') => self.parse_class(),
            Some('\\') => {
                if matches!(self.peek(), Some('b') | Some('B')) {
                    let word = self.bump() == Some('b');
                    return Ok(Node::WordBoundary(word));
                }
                match self.parse_escape()? {
                    Escaped::Char(m) => Ok(Node::Char(m)),
                    Escaped::Backref(n) => Ok(Node::Backref(n)),
                }
            }
            Some(c) => Ok(Node::Char(CharMatcher::Cp(c as u32, self.fold))),
            None => Err(self.err("unexpected end of pattern")),
        }
    }

    fn parse_escape(&mut self) -> Result<Escaped, String> {
        match self.bump() {
            Some('d') => Ok(Escaped::Char(class_digit(false))),
            Some('D') => Ok(Escaped::Char(class_digit(true))),
            Some('s') => Ok(Escaped::Char(class_ws(false))),
            Some('S') => Ok(Escaped::Char(class_ws(true))),
            Some('w') => Ok(Escaped::Char(class_word(false))),
            Some('W') => Ok(Escaped::Char(class_word(true))),
            Some('n') => Ok(Escaped::Char(CharMatcher::Cp(0x0A, false))),
            Some('t') => Ok(Escaped::Char(CharMatcher::Cp(0x09, false))),
            Some('r') => Ok(Escaped::Char(CharMatcher::Cp(0x0D, false))),
            Some('f') => Ok(Escaped::Char(CharMatcher::Cp(0x0C, false))),
            Some('v') => Ok(Escaped::Char(CharMatcher::Cp(0x0B, false))),
            Some('0') => Ok(Escaped::Char(CharMatcher::Cp(0x00, false))),
            Some('x') => {
                let cp = self.hex_escape(2)?;
                Ok(Escaped::Char(CharMatcher::Cp(cp, self.fold)))
            }
            Some('u') => {
                let cp = if self.peek() == Some('{') {
                    self.brace_escape()?
                } else {
                    self.hex_escape(4)?
                };
                Ok(Escaped::Char(CharMatcher::Cp(cp, self.fold)))
            }
            Some('c') => {
                let c = self.bump().ok_or_else(|| self.err("c escape"))?;
                Ok(Escaped::Char(CharMatcher::Cp(
                    c.to_ascii_uppercase() as u32 - 64,
                    false,
                )))
            }
            Some('p') | Some('P') => {
                let negate = self.src[self.pos - 1] == 'P';
                if self.bump() != Some('{') {
                    return Err(self.err("p{..} expected"));
                }
                let mut name = String::new();
                while let Some(c) = self.bump() {
                    if c == '}' {
                        break;
                    }
                    name.push(c);
                }
                let f = prop_predicate(&name).ok_or_else(|| self.err("unsupported \\p"))?;
                Ok(Escaped::Char(class_prop(f, negate)))
            }
            Some('k') => {
                if self.bump() != Some('<') {
                    return Err(self.err("k<..> expected"));
                }
                let mut name = String::new();
                while let Some(c) = self.bump() {
                    if c == '>' {
                        break;
                    }
                    name.push(c);
                }
                let index = self
                    .named
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, i)| *i)
                    .ok_or_else(|| self.err("unknown named backref"))?;
                Ok(Escaped::Backref(index))
            }
            Some(c) if c.is_ascii_digit() && c != '0' => {
                let mut n = c.to_digit(10).unwrap() as usize;
                while matches!(self.peek(), Some('0'..='9')) {
                    n = n * 10 + self.bump().unwrap().to_digit(10).unwrap() as usize;
                    if n > 999 {
                        return Err(self.err("backref too large"));
                    }
                }
                if n > self.n_groups {
                    return Err(self.err("backref to unknown group"));
                }
                Ok(Escaped::Backref(n))
            }
            Some(c) => Ok(Escaped::Char(CharMatcher::Cp(c as u32, self.fold))),
            None => Err(self.err("dangling backslash")),
        }
    }

    fn hex_escape(&mut self, n: usize) -> Result<u32, String> {
        let mut cp = 0u32;
        for _ in 0..n {
            let c = self.bump().ok_or_else(|| self.err("hex escape"))?;
            cp = cp * 16 + c.to_digit(16).ok_or_else(|| self.err("hex digit"))?;
        }
        Ok(cp)
    }

    fn brace_escape(&mut self) -> Result<u32, String> {
        self.pos += 1; // '{'
        let mut hexs = String::new();
        while matches!(self.peek(), Some('0'..='9') | Some('a'..='f') | Some('A'..='F')) {
            hexs.push(self.bump().unwrap());
        }
        if self.bump() != Some('}') {
            return Err(self.err("u{..} escape"));
        }
        u32::from_str_radix(&hexs, 16).map_err(|_| self.err("u{..} hex"))
    }

    fn parse_class(&mut self) -> Result<Node, String> {
        let mut spec = ClassSpec::default();
        if self.peek() == Some('^') {
            self.pos += 1;
            spec.negate = true;
        }
        loop {
            match self.peek() {
                None => return Err(self.err("unterminated class")),
                Some(']') => {
                    self.pos += 1;
                    break;
                }
                _ => {}
            }
            let first = self.class_char()?;
            if self.peek() == Some('-')
                && matches!(self.peek_at(1), Some(c) if c != ']')
            {
                self.pos += 1;
                let second = self.class_char()?;
                match (first, second) {
                    (ClassAtom::Cp(a), ClassAtom::Cp(b)) => {
                        if a > b {
                            return Err(self.err("range out of order"));
                        }
                        spec.items.push(ClassItem::Range(a, b));
                    }
                    _ => return Err(self.err("range endpoints must be chars")),
                }
            } else {
                match first {
                    ClassAtom::Cp(cp) => spec.items.push(ClassItem::Char(cp)),
                    ClassAtom::Item(it) => spec.items.push(it),
                }
            }
        }
        Ok(Node::Char(CharMatcher::Class(Box::new(spec))))
    }

    fn class_char(&mut self) -> Result<ClassAtom, String> {
        match self.bump() {
            Some('\\') => Ok(match self.bump() {
                Some('d') => ClassAtom::Item(ClassItem::Digit(false)),
                Some('D') => ClassAtom::Item(ClassItem::Digit(true)),
                Some('s') => ClassAtom::Item(ClassItem::Ws(false)),
                Some('S') => ClassAtom::Item(ClassItem::Ws(true)),
                Some('w') => ClassAtom::Item(ClassItem::Word(false)),
                Some('W') => ClassAtom::Item(ClassItem::Word(true)),
                Some('n') => ClassAtom::Cp(0x0A),
                Some('t') => ClassAtom::Cp(0x09),
                Some('r') => ClassAtom::Cp(0x0D),
                Some('f') => ClassAtom::Cp(0x0C),
                Some('v') => ClassAtom::Cp(0x0B),
                Some('b') => ClassAtom::Cp(0x08),
                Some('0') => ClassAtom::Cp(0x00),
                Some('x') => ClassAtom::Cp(self.hex_escape(2)?),
                Some('u') => match self.peek() {
                    Some('{') => ClassAtom::Cp(self.brace_escape()?),
                    _ => ClassAtom::Cp(self.hex_escape(4)?),
                },
                Some('p') | Some('P') => {
                    let negate = self.src[self.pos - 1] == 'P';
                    if self.bump() != Some('{') {
                        return Err(self.err("p{..} expected"));
                    }
                    let mut name = String::new();
                    while let Some(c) = self.bump() {
                        if c == '}' {
                            break;
                        }
                        name.push(c);
                    }
                    let f = prop_predicate(&name).ok_or_else(|| self.err("unsupported \\p"))?;
                    ClassAtom::Item(ClassItem::Prop(f, negate))
                }
                Some(c) => ClassAtom::Cp(c as u32),
                None => return Err(self.err("dangling backslash in class")),
            }),
            Some(c) => Ok(ClassAtom::Cp(c as u32)),
            None => Err(self.err("unexpected end in class")),
        }
    }
}

fn seq_node_from_alts(alts: Vec<Vec<Node>>) -> Node {
    if alts.len() == 1 {
        if alts[0].len() == 1 {
            return alts.into_iter().next().unwrap().into_iter().next().unwrap();
        }
        return Node::Seq(alts.into_iter().next().unwrap());
    }
    Node::Alt(alts)
}

fn seq_to_node_vec(seq: Vec<Vec<Node>>) -> Node {
    seq_node_from_alts(seq)
}

fn class_digit(negate: bool) -> CharMatcher {
    CharMatcher::Class(Box::new(ClassSpec {
        negate: false,
        items: vec![ClassItem::Digit(negate)],
    }))
}

fn class_ws(negate: bool) -> CharMatcher {
    CharMatcher::Class(Box::new(ClassSpec {
        negate: false,
        items: vec![ClassItem::Ws(negate)],
    }))
}

fn class_word(negate: bool) -> CharMatcher {
    CharMatcher::Class(Box::new(ClassSpec {
        negate: false,
        items: vec![ClassItem::Word(negate)],
    }))
}

fn class_prop(f: fn(u32) -> bool, negate: bool) -> CharMatcher {
    CharMatcher::Class(Box::new(ClassSpec {
        negate: false,
        items: vec![ClassItem::Prop(f, negate)],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    fn t(source: &str, flags: &str, input: &str) -> Option<(usize, usize, Vec<Option<String>>)> {
        let p = Pattern::compile(source, flags).expect("compile");
        p.exec(&u(input), 0).map(|m| {
            (
                m.index,
                m.end,
                (1..=m.groups.len())
                    .map(|i| m.group_text(&u(input), i).map(|g| String::from_utf16(g).unwrap()))
                    .collect(),
            )
        })
    }

    #[test]
    fn anchors_and_literals() {
        assert_eq!(t("^abc", "", "xabc"), None);
        assert_eq!(t("^abc", "", "abcd"), Some((0, 3, vec![])));
        assert_eq!(t("abc$", "", "abc\n"), None);
        assert_eq!(t("abc$", "m", "abc\n"), Some((0, 3, vec![])));
        assert_eq!(t("^b", "m", "a\nb"), Some((2, 3, vec![])));
    }

    #[test]
    fn alternation_order_and_lazy() {
        assert_eq!(t("a|ab", "", "ab"), Some((0, 1, vec![])));
        assert_eq!(t("<.*>", "", "<a><b>"), Some((0, 6, vec![])));
        assert_eq!(t("<.*?>", "", "<a><b>"), Some((0, 3, vec![])));
        assert_eq!(t("a*?b", "", "aaab"), Some((0, 4, vec![])));
    }

    #[test]
    fn quantifier_bounds() {
        assert_eq!(t("a{2,3}", "", "aaaa"), Some((0, 3, vec![])));
        assert_eq!(t("^a{2,3}$", "", "a"), None);
        assert_eq!(t("^(?:ab){2}$", "", "ababab"), None);
        assert_eq!(t("a{,2}", "", "a{,2}"), Some((0, 5, vec![])));
    }

    #[test]
    fn backrefs() {
        // codespan marked: /^(`+)([^`]|[^`][\s\S]*?[^`])\1(?!`)/
        let src = "^(`+)([^`]|[^`][\\s\\S]*?[^`])\\1(?!`)";
        assert_eq!(
            t(src, "", "`hi`"),
            Some((0, 4, vec![Some("`".into()), Some("hi".into())]))
        );
        assert_eq!(
            t(src, "", "``a``x"),
            Some((0, 5, vec![Some("``".into()), Some("a".into())]))
        );
        assert_eq!(t(src, "", "`a``"), None);
        let f = "^ {0,3}(`{3,}(?=[^`\\n]*(?:\\n|$))|~{3,})([^\\n]*)(?:\\n|$)";
        assert_eq!(
            t(f, "", "```rust\ncode\n"),
            Some((0, 8, vec![Some("```".into()), Some("rust".into())]))
        );
    }

    #[test]
    fn lookarounds_and_named_groups() {
        assert_eq!(t("(?=a)a", "", "a"), Some((0, 1, vec![])));
        assert_eq!(t("a(?!b)", "", "ab"), None);
        assert_eq!(t("a(?!b)", "", "ac"), Some((0, 1, vec![])));
        // lookbehind ECMAScript
        assert_eq!(t("(?<=a)b", "", "ab"), Some((1, 2, vec![])));
        assert_eq!(t("(?<=a)b", "", "xb"), None);
        assert_eq!(t("(?<!a)b", "", "xb"), Some((1, 2, vec![])));
        // named group + \k<>
        assert_eq!(
            t("(?<x>a+)\\k<x>", "", "aaaa"),
            Some((0, 4, vec![Some("aa".into())]))
        );
    }

    #[test]
    fn classes_props_and_flags() {
        assert_eq!(t("[\\p{P}\\p{S}]+", "u", "a!!b"), Some((1, 3, vec![])));
        assert_eq!(t("[^\\s*]+", "", "ab*cd"), Some((0, 2, vec![])));
        assert_eq!(t("[\\w-]+", "", "a-b c"), Some((0, 3, vec![])));
        assert_eq!(t("^<a ", "i", "<A x>"), Some((0, 3, vec![])));
        assert_eq!(t("\\w+", "", "café"), Some((0, 3, vec![])));
        assert_eq!(t("^.$", "u", "😀"), Some((0, 2, vec![])));
        assert_eq!(t("^..$", "u", "😀"), None);
    }

    #[test]
    fn word_boundary() {
        assert_eq!(t("\\b_", "", "a_b"), None);
        assert_eq!(t("\\b_", "", "3_b"), None);
        assert_eq!(t("\\b_ ", "", "a _b"), None);
        assert_eq!(t("\\b_ ", "", "a _ c"), Some((2, 4, vec![])));
        assert_eq!(t("\\b_|\\bfoo", "", "x foo"), Some((2, 5, vec![])));
    }

    #[test]
    fn repeat_empty_body_semantics() {
        assert_eq!(t("^(a*){2}$", "", ""), Some((0, 0, vec![Some("".into())])));
        assert_eq!(t("^(?:a|)*b$", "", "aab"), Some((0, 3, vec![])));
        assert_eq!(t("^(?:a|)*$", "", ""), Some((0, 0, vec![])));
    }

    #[test]
    fn marked_rules_smoke() {
        use crate::generated::marked_rules;
        let (heading, flags) = marked_rules::BLOCK_GFM__HEADING;
        let p = Pattern::compile(heading, flags).unwrap();
        let input = u("### Title #\nnext");
        let m = p.exec(&input, 0).unwrap();
        let (g1s, g1e) = m.group(1).unwrap();
        assert_eq!(&input[g1s..g1e], &u("###"));
        assert_eq!(m.group_text(&input, 2).unwrap().len(), 8); // " Title #" (lookahead zero-width)
        let (para, flags) = marked_rules::BLOCK_GFM__PARAGRAPH;
        let p = Pattern::compile(para, flags).unwrap();
        let m = p.exec(&u("line1\nline2\n# Head\n"), 0).unwrap();
        assert_eq!(m.end, 11);
        let (inline_text, flags) = marked_rules::INLINE_GFM__TEXT;
        let p = Pattern::compile(inline_text, flags).unwrap();
        let m = p.exec(&u("plain text"), 0).unwrap();
        assert_eq!(m.end, 10);
    }
}

pub struct MatchOut {
    pub index: usize,
    pub end: usize,
    pub groups: Vec<Option<(usize, usize)>>,
}

impl MatchOut {
    pub fn group(&self, i: usize) -> Option<(usize, usize)> {
        if i == 0 {
            return None;
        }
        self.groups.get(i - 1).copied().flatten()
    }
    pub fn group_text<'a>(&self, input: &'a [u16], i: usize) -> Option<&'a [u16]> {
        self.group(i).map(|(s, e)| &input[s..e])
    }
}

pub struct Pattern {
    root: Node,
    n_groups: usize,
    unicode: bool,
    multiline: bool,
    fold: bool,
    pub source: String,
    pub flags: String,
}

const STEP_BUDGET: u64 = 200_000_000;
const COMPLEX_LOOP_LIMIT: u32 = 200_000;

struct Ctx<'i> {
    input: &'i [u16],
    unicode: bool,
    fold: bool,
    multiline: bool,
    steps: u64,
    aborted: bool,
}

type Caps = Vec<Option<(usize, usize)>>;

impl Pattern {
    pub fn compile(source: &str, flags: &str) -> Result<Pattern, String> {
        let unicode = flags.contains('u');
        let multiline = flags.contains('m');
        let fold = flags.contains('i');
        for f in flags.chars() {
            if !"ugmi".contains(f) {
                return Err(format!("jsregex: unsupported flag {f:?} in {source:?}"));
            }
        }
        let mut p = Parser {
            src: source.chars().collect(),
            pos: 0,
            fold,
            n_groups: 0,
            named: Vec::new(),
        };
        let root = p.parse_pattern()?;
        Ok(Pattern {
            root,
            n_groups: p.n_groups,
            unicode,
            multiline,
            fold,
            source: source.to_string(),
            flags: flags.to_string(),
        })
    }

    pub fn exec(&self, input: &[u16], start: usize) -> Option<MatchOut> {
        let mut caps: Caps = vec![None; self.n_groups + 1];
        let mut ctx = Ctx {
            input,
            unicode: self.unicode,
            fold: self.fold,
            multiline: self.multiline,
            steps: 0,
            aborted: false,
        };
        for s in start..=input.len() {
            for c in caps.iter_mut().skip(1) {
                *c = None;
            }
            if let Some(end) = match_seq(
                match &self.root {
                    Node::Seq(nodes) => nodes,
                    other => std::slice::from_ref(other),
                },
                s,
                &mut caps,
                &mut ctx,
                &|e, _, _| Some(e),
            ) {
                return Some(MatchOut {
                    index: s,
                    end,
                    groups: caps[1..].to_vec(),
                });
            }
            if ctx.aborted {
                return None;
            }
        }
        None
    }

    pub fn test(&self, input: &[u16]) -> bool {
        self.exec(input, 0).is_some()
    }
}

// ======================================================================
// Matcher backtracking
// ======================================================================

fn is_line_terminator_unit(u: u16) -> bool {
    u == 0x0A || u == 0x0D || u == 0x2028 || u == 0x2029
}

fn is_line_terminator_cp(cp: u32) -> bool {
    cp == 0x0A || cp == 0x0D || cp == 0x2028 || cp == 0x2029
}

fn is_word_unit_cp(cp: u32) -> bool {
    cp == 0x5F || (0x30..=0x39).contains(&cp) || (0x41..=0x5A).contains(&cp) || (0x61..=0x7A).contains(&cp)
}

fn decode_cp(input: &[u16], pos: usize) -> (u32, usize) {
    let u = input[pos] as u32;
    if (0xD800..=0xDBFF).contains(&u)
        && pos + 1 < input.len()
        && (0xDC00..=0xDFFF).contains(&(input[pos + 1] as u32))
    {
        let lo = input[pos + 1] as u32;
        (0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00), 2)
    } else {
        (u, 1)
    }
}

fn fold_ascii(cp: u32) -> u32 {
    if (0x61..=0x7A).contains(&cp) {
        cp - 32
    } else {
        cp
    }
}

fn class_matches(spec: &ClassSpec, cp: u32, fold: bool) -> bool {
    let hit = |item: &ClassItem| -> bool {
        match item {
            ClassItem::Char(c) => {
                cp == *c || (fold && (fold_ascii(cp) == fold_ascii(*c) || cp == fold_ascii(*c) || fold_ascii(cp) == *c))
            }
            ClassItem::Range(a, b) => {
                (*a..=*b).contains(&cp)
                    || (fold
                        && ((0x41..=0x5A).contains(&cp) && (*a..=*b).contains(&(cp + 32))
                            || (0x61..=0x7A).contains(&cp) && (*a..=*b).contains(&(cp - 32))))
            }
            ClassItem::Digit(neg) => (0x30..=0x39).contains(&cp) != *neg,
            ClassItem::Ws(neg) => is_js_ws_cp(cp) != *neg,
            ClassItem::Word(neg) => is_word_unit_cp(cp) != *neg,
            ClassItem::Prop(f, neg) => f(cp) != *neg,
        }
    };
    let any = spec.items.iter().any(hit);
    any != spec.negate
}

fn single_step(node: &Node, pos: usize, caps: &Caps, ctx: &Ctx) -> Option<usize> {
    let input = ctx.input;
    if pos >= input.len() {
        return None;
    }
    match node {
        Node::Any => {
            let (cp, w) = decode_cp(input, pos);
            if ctx.unicode {
                (!is_line_terminator_cp(cp)).then(|| pos + w)
            } else {
                (!is_line_terminator_unit(input[pos])).then_some(pos + 1)
            }
        }
        Node::Char(CharMatcher::Cp(c, fold)) => {
            let (cp, w) = decode_cp(input, pos);
            let ok = if ctx.unicode {
                cp == *c || (*fold && fold_ascii(cp) == fold_ascii(*c))
            } else {
                (input[pos] as u32) == *c
                    || (*fold && fold_ascii(input[pos] as u32) == fold_ascii(*c))
            };
            ok.then(|| pos + if ctx.unicode { w } else { 1 })
        }
        Node::Char(CharMatcher::Class(spec)) => {
            let (cp, w) = decode_cp(input, pos);
            let ok = if ctx.unicode {
                class_matches(spec, cp, ctx.fold)
            } else {
                class_matches(spec, input[pos] as u32, ctx.fold)
            };
            ok.then(|| pos + if ctx.unicode { w } else { 1 })
        }
        Node::Seq(nodes) if nodes.len() == 1 => single_step(&nodes[0], pos, caps, ctx),
        _ => None,
    }
}

fn is_simple_body(node: &Node) -> bool {
    matches!(node, Node::Char(_) | Node::Any)
        || matches!(node, Node::Seq(nodes) if nodes.len() == 1 && is_simple_body(&nodes[0]))
}

fn max_len(node: &Node) -> Option<usize> {
    match node {
        Node::Char(_) | Node::Any => Some(2), // astral = 2 unit
        Node::Backref(_) => None,
        Node::StartLine | Node::EndLine | Node::WordBoundary(_) => Some(0),
        Node::Look { .. } => Some(0),
        Node::Alt(alts) => {
            let mut m = 0;
            for a in alts {
                m = m.max(max_len(&Node::Seq(a.clone()))?);
            }
            Some(m)
        }
        Node::Seq(nodes) => {
            let mut total = 0;
            for n in nodes {
                total += max_len(n)?;
            }
            Some(total)
        }
        Node::Repeat { node, max, .. } => {
            let inner = max_len(node)?;
            Some(inner.saturating_mul(max.unwrap_or(1_000_000).min(1_000_000) as usize))
        }
        Node::Group { node, .. } => max_len(node),
    }
}

fn match_seq(
    nodes: &[Node],
    pos: usize,
    caps: &mut Caps,
    ctx: &mut Ctx,
    k: &dyn Fn(usize, &mut Caps, &mut Ctx) -> Option<usize>,
) -> Option<usize> {
    if ctx.aborted {
        return None;
    }
    ctx.steps += 1;
    if ctx.steps > STEP_BUDGET {
        ctx.aborted = true;
        return None;
    }
    match nodes.split_first() {
        None => k(pos, caps, ctx),
        Some((first, rest)) => match_node(first, pos, caps, ctx, &|p, c2, x2| {
            match_seq(rest, p, c2, x2, k)
        }),
    }
}

fn match_node(
    node: &Node,
    pos: usize,
    caps: &mut Caps,
    ctx: &mut Ctx,
    k: &dyn Fn(usize, &mut Caps, &mut Ctx) -> Option<usize>,
) -> Option<usize> {
    if ctx.aborted {
        return None;
    }
    ctx.steps += 1;
    if ctx.steps > STEP_BUDGET {
        ctx.aborted = true;
        return None;
    }
    match node {
        Node::Seq(nodes) => match_seq(nodes, pos, caps, ctx, k),
        Node::Alt(alts) => {
            for alt in alts {
                if let Some(e) = match_seq(alt, pos, caps, ctx, k) {
                    return Some(e);
                }
                if ctx.aborted {
                    return None;
                }
            }
            None
        }
        Node::Char(_) | Node::Any => {
            let next = single_step(node, pos, caps, ctx)?;
            k(next, caps, ctx)
        }
        Node::Group { index, node } => {
            let saved = caps[*index];
            let r = match_node(node, pos, caps, ctx, &|p, c2, x2| {
                let old = c2[*index];
                c2[*index] = Some((pos, p));
                match k(p, c2, x2) {
                    Some(e) => Some(e),
                    None => {
                        c2[*index] = old;
                        None
                    }
                }
            });
            if r.is_none() {
                caps[*index] = saved;
            }
            r
        }
        Node::Backref(n) => {
            match caps.get(*n).copied().flatten() {
                None => k(pos, caps, ctx),
                Some((s, e)) => {
                    let len = e - s;
                    if pos + len <= ctx.input.len() && ctx.input[pos..pos + len] == ctx.input[s..e] {
                        k(pos + len, caps, ctx)
                    } else {
                        None
                    }
                }
            }
        }
        Node::StartLine => {
            let at = pos == 0 || (ctx.multiline && ctx.input[pos - 1] == 0x0A);
            at.then(|| k(pos, caps, ctx)).flatten()
        }
        Node::EndLine => {
            let at = pos == ctx.input.len() || (ctx.multiline && ctx.input[pos] == 0x0A);
            at.then(|| k(pos, caps, ctx)).flatten()
        }
        Node::WordBoundary(want) => {
            let before = pos > 0 && is_word_unit_cp(ctx.input[pos - 1] as u32);
            let after = pos < ctx.input.len() && is_word_unit_cp(ctx.input[pos] as u32);
            ((before != after) == *want)
                .then(|| k(pos, caps, ctx))
                .flatten()
        }
        Node::Look { behind, negate, node } => {
            if !*behind {
                let found = std::cell::Cell::new(false);
                match_node(node, pos, caps, ctx, &|p, _c, _x| {
                    found.set(true);
                    Some(p)
                });
                if found.get() != *negate {
                    k(pos, caps, ctx)
                } else {
                    None
                }
            } else {
                let (lo, hi) = match max_len(node) {
                    Some(mlen) => (pos.saturating_sub(mlen), pos),
                    None => (0, pos),
                };
                let found = std::cell::Cell::new(false);
                for s in (lo..=hi).rev() {
                    match_node(node, s, caps, ctx, &|e, _c, _x| {
                        if e == pos {
                            found.set(true);
                            Some(e)
                        } else {
                            None
                        }
                    });
                    if found.get() {
                        break;
                    }
                }
                if found.get() != *negate {
                    k(pos, caps, ctx)
                } else {
                    None
                }
            }
        }
        Node::Repeat {
            node: body,
            min,
            max,
            lazy,
        } => {
            if is_simple_body(body) {
                let mut ends: Vec<usize> = vec![pos];
                let mut cur = pos;
                while max.map_or(true, |m| (ends.len() as u32 - 1) < m) {
                    match single_step(body, cur, caps, ctx) {
                        Some(p) if p > cur => {
                            ends.push(p);
                            cur = p;
                        }
                        _ => break,
                    }
                    if ctx.aborted {
                        return None;
                    }
                }
                if (ends.len() as u32 - 1) < *min {
                    return None;
                }
                if *lazy {
                    for i in *min as usize..ends.len() {
                        if let Some(e) = k(ends[i], caps, ctx) {
                            return Some(e);
                        }
                    }
                } else {
                    for i in (*min as usize..ends.len()).rev() {
                        if let Some(e) = k(ends[i], caps, ctx) {
                            return Some(e);
                        }
                    }
                }
                None
            } else {
                rep_complex(body, *min, *max, *lazy, 0, pos, caps, ctx, k)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rep_complex(
    body: &Node,
    min_left: u32,
    max_left: Option<u32>,
    lazy: bool,
    count: u32,
    pos: usize,
    caps: &mut Caps,
    ctx: &mut Ctx,
    k: &dyn Fn(usize, &mut Caps, &mut Ctx) -> Option<usize>,
) -> Option<usize> {
    if ctx.aborted {
        return None;
    }
    if max_left == Some(0) {
        return k(pos, caps, ctx);
    }
    let iter = |y: usize, c2: &mut Caps, x2: &mut Ctx| -> Option<usize> {
        if min_left == 0 && y == pos {
            return None;
        }
        if count >= COMPLEX_LOOP_LIMIT {
            x2.aborted = true;
            return None;
        }
        let min2 = min_left.saturating_sub(1);
        let max2 = max_left.map(|m| m - 1);
        rep_complex(body, min2, max2, lazy, count + 1, y, c2, x2, k)
    };
    if min_left > 0 {
        return match_node(body, pos, caps, ctx, &iter);
    }
    if lazy {
        if let Some(e) = k(pos, caps, ctx) {
            return Some(e);
        }
        match_node(body, pos, caps, ctx, &iter)
    } else {
        if let Some(e) = match_node(body, pos, caps, ctx, &iter) {
            return Some(e);
        }
        if ctx.aborted {
            return None;
        }
        k(pos, caps, ctx)
    }
}
