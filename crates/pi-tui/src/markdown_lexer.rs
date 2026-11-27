use std::collections::HashMap;

use crate::generated::marked_rules;
use crate::jsregex::{is_cjk_friendly_cp, is_js_ws_cp, MatchOut, Pattern};
use js_semantics::{utf16_to_string, utf16_units};

macro_rules! rule {
    ($k:ident) => {
        Pattern::compile(marked_rules::$k.0, marked_rules::$k.1)
            .expect("marked rule must compile")
    };
}

fn dyn_indent(name: &str, level: usize) -> Pattern {
    let table: &[(&str, (&str, &str))] = match name {
        "nextBullet" => marked_rules::DYN_LEVEL__NEXTBULLET,
        "hr" => marked_rules::DYN_LEVEL__HR,
        "fencesBegin" => marked_rules::DYN_LEVEL__FENCESBEGIN,
        "headingBegin" => marked_rules::DYN_LEVEL__HEADINGBEGIN,
        "htmlBegin" => marked_rules::DYN_LEVEL__HTMLBEGIN,
        "blockquoteBegin" => marked_rules::DYN_LEVEL__BLOCKQUOTEBEGIN,
        "listItem" => marked_rules::DYN_LEVEL__LISTITEM,
        _ => unreachable!("unknown dynamic regex name"),
    };
    let entry = table
        .iter()
        .find(|(t, _)| *t == level.to_string())
        .unwrap_or_else(|| table.last().expect("empty dyn table"));
    Pattern::compile(entry.1 .0, entry.1 .1).expect("dyn rule compiled")
}

pub struct Rules {
    // block
    pub block_newline: Pattern,
    pub block_code: Pattern,
    pub block_fences: Pattern,
    pub block_heading: Pattern,
    pub block_hr: Pattern,
    pub block_blockquote: Pattern,
    pub block_list: Pattern,
    pub block_html: Pattern,
    pub block_def: Pattern,
    pub block_table: Pattern,
    pub block_lheading: Pattern,
    pub block_paragraph: Pattern,
    pub block_text: Pattern,
    // inline
    pub inline_escape: Pattern,
    pub inline_tag: Pattern,
    pub inline_link: Pattern,
    pub inline_refl: Pattern,
    pub inline_nolink: Pattern,
    pub inline_em_strong_ldelim: Pattern,
    pub inline_em_strong_rdelim_ast: Pattern,
    pub inline_em_strong_rdelim_und: Pattern,
    pub inline_punctuation: Pattern,
    pub inline_codespan: Pattern,
    pub inline_br: Pattern,
    pub inline_autolink: Pattern,
    pub inline_url: Pattern,
    pub inline_backpedal: Pattern,
    pub inline_text: Pattern,
    pub inline_any_punctuation: Pattern,
    pub inline_block_skip: Pattern,
    pub inline_refl_search: Pattern,
    pub other_code_remove_indent: Pattern,
    pub other_beginning_space: Pattern,
    pub other_ending_hash: Pattern,
    pub other_ending_space_char: Pattern,
    pub other_starting_space_char: Pattern,
    pub other_non_space_char: Pattern,
    pub other_new_line_char_global: Pattern,
    pub other_tab_char_global: Pattern,
    pub other_multiple_space_global: Pattern,
    pub other_blank_line: Pattern,
    pub other_double_blank_line: Pattern,
    pub other_blockquote_start: Pattern,
    pub other_blockquote_setext_replace: Pattern,
    pub other_blockquote_setext_replace2: Pattern,
    pub other_list_is_task: Pattern,
    pub other_list_replace_task: Pattern,
    pub other_list_task_checkbox: Pattern,
    pub other_any_line: Pattern,
    pub other_start_a_tag: Pattern,
    pub other_end_a_tag: Pattern,
    pub other_start_pre_script_tag: Pattern,
    pub other_end_pre_script_tag: Pattern,
    pub other_start_angle_bracket: Pattern,
    pub other_end_angle_bracket: Pattern,
    pub other_unicode_alpha_numeric: Pattern,
    pub other_indent_code_compensation: Pattern,
    pub other_output_link_replace: Pattern,
    pub other_href_brackets: Pattern,
    pub other_table_delimiter: Pattern,
    pub other_table_align_chars: Pattern,
    pub other_table_row_blank_line: Pattern,
    pub other_table_align_right: Pattern,
    pub other_table_align_center: Pattern,
    pub other_table_align_left: Pattern,
    pub other_find_pipe: Pattern,
    pub other_split_pipe: Pattern,
    pub other_slash_pipe: Pattern,
    pub other_carriage_return: Pattern,
}

impl Rules {
    fn build() -> Rules {
        Rules {
            block_newline: rule!(BLOCK_GFM__NEWLINE),
            block_code: rule!(BLOCK_GFM__CODE),
            block_fences: rule!(BLOCK_GFM__FENCES),
            block_heading: rule!(BLOCK_GFM__HEADING),
            block_hr: rule!(BLOCK_GFM__HR),
            block_blockquote: rule!(BLOCK_GFM__BLOCKQUOTE),
            block_list: rule!(BLOCK_GFM__LIST),
            block_html: rule!(BLOCK_GFM__HTML),
            block_def: rule!(BLOCK_GFM__DEF),
            block_table: rule!(BLOCK_GFM__TABLE),
            block_lheading: rule!(BLOCK_GFM__LHEADING),
            block_paragraph: rule!(BLOCK_GFM__PARAGRAPH),
            block_text: rule!(BLOCK_GFM__TEXT),
            inline_escape: rule!(INLINE_GFM__ESCAPE),
            inline_tag: rule!(INLINE_GFM__TAG),
            inline_link: rule!(INLINE_GFM__LINK),
            inline_refl: rule!(INLINE_GFM__REFLINK),
            inline_nolink: rule!(INLINE_GFM__NOLINK),
            inline_em_strong_ldelim: rule!(INLINE_GFM__EMSTRONGLDELIM),
            inline_em_strong_rdelim_ast: rule!(INLINE_GFM__EMSTRONGRDELIMAST),
            inline_em_strong_rdelim_und: rule!(INLINE_GFM__EMSTRONGRDELIMUND),
            inline_punctuation: rule!(INLINE_GFM__PUNCTUATION),
            inline_codespan: rule!(INLINE_GFM__CODE),
            inline_br: rule!(INLINE_GFM__BR),
            inline_autolink: rule!(INLINE_GFM__AUTOLINK),
            inline_url: rule!(INLINE_GFM__URL),
            inline_backpedal: rule!(INLINE_GFM___BACKPEDAL),
            inline_text: rule!(INLINE_GFM__TEXT),
            inline_any_punctuation: rule!(INLINE_GFM__ANYPUNCTUATION),
            inline_block_skip: rule!(INLINE_GFM__BLOCKSKIP),
            inline_refl_search: rule!(INLINE_GFM__REFLINKSEARCH),
            other_code_remove_indent: rule!(OTHER__CODEREMOVEINDENT),
            other_beginning_space: rule!(OTHER__BEGINNINGSPACE),
            other_ending_hash: rule!(OTHER__ENDINGHASH),
            other_ending_space_char: rule!(OTHER__ENDINGSPACECHAR),
            other_starting_space_char: rule!(OTHER__STARTINGSPACECHAR),
            other_non_space_char: rule!(OTHER__NONSPACECHAR),
            other_new_line_char_global: rule!(OTHER__NEWLINECHARGLOBAL),
            other_tab_char_global: rule!(OTHER__TABCHARGLOBAL),
            other_multiple_space_global: rule!(OTHER__MULTIPLESPACEGLOBAL),
            other_blank_line: rule!(OTHER__BLANKLINE),
            other_double_blank_line: rule!(OTHER__DOUBLEBLANKLINE),
            other_blockquote_start: rule!(OTHER__BLOCKQUOTESTART),
            other_blockquote_setext_replace: rule!(OTHER__BLOCKQUOTESETEXTREPLACE),
            other_blockquote_setext_replace2: rule!(OTHER__BLOCKQUOTESETEXTREPLACE2),
            other_list_is_task: rule!(OTHER__LISTISTASK),
            other_list_replace_task: rule!(OTHER__LISTREPLACETASK),
            other_list_task_checkbox: rule!(OTHER__LISTTASKCHECKBOX),
            other_any_line: rule!(OTHER__ANYLINE),
            other_start_a_tag: rule!(OTHER__STARTATAG),
            other_end_a_tag: rule!(OTHER__ENDATAG),
            other_start_pre_script_tag: rule!(OTHER__STARTPRESCRIPTTAG),
            other_end_pre_script_tag: rule!(OTHER__ENDPRESCRIPTTAG),
            other_start_angle_bracket: rule!(OTHER__STARTANGLEBRACKET),
            other_end_angle_bracket: rule!(OTHER__ENDANGLEBRACKET),
            other_unicode_alpha_numeric: rule!(OTHER__UNICODEALPHANUMERIC),
            other_indent_code_compensation: rule!(OTHER__INDENTCODECOMPENSATION),
            other_output_link_replace: rule!(OTHER__OUTPUTLINKREPLACE),
            other_href_brackets: rule!(OTHER__HREFBRACKETS),
            other_table_delimiter: rule!(OTHER__TABLEDELIMITER),
            other_table_align_chars: rule!(OTHER__TABLEALIGNCHARS),
            other_table_row_blank_line: rule!(OTHER__TABLEROWBLANKLINE),
            other_table_align_right: rule!(OTHER__TABLEALIGNRIGHT),
            other_table_align_center: rule!(OTHER__TABLEALIGNCENTER),
            other_table_align_left: rule!(OTHER__TABLEALIGNLEFT),
            other_find_pipe: rule!(OTHER__FINDPIPE),
            other_split_pipe: rule!(OTHER__SPLITPIPE),
            other_slash_pipe: rule!(OTHER__SLASHPIPE),
            other_carriage_return: rule!(OTHER__CARRIAGERETURN),
        }
    }
}

pub fn rules() -> &'static Rules {
    static RULES: std::sync::OnceLock<Rules> = std::sync::OnceLock::new();
    RULES.get_or_init(Rules::build)
}

pub(crate) struct MarkdownRegex {
    pub strict_strikethrough: Pattern,
    pub looks_like_pending_dollar: Pattern,
    pub dollar_ws: Pattern,          // /^\$\s/
    pub digit_start: Pattern,        // /^\d/
    pub uppercase_ident: Pattern,    // /^[A-Z_][A-Z0-9_]*(?:[^A-Za-z0-9_\s])?$/
    pub ident_start: Pattern,        // /^[A-Za-z_][A-Za-z0-9_]*/
    pub ws_end: Pattern,             // /\s$/
    pub table_delimiter_row: Pattern, // TABLE_DELIMITER_ROW_REGEX
    pub block_dollar: Pattern,       // /^ {0,3}\$\$[ \t]*(?:\n)?([\s\S]*?)\$\$[ \t]*(?:\n|$)/
    pub block_bracket: Pattern,      // /^ {0,3}\\\[[ \t]*(?:\n)?([\s\S]*?)\\\][ \t]*(?:\n|$)/
    pub pending_bracket: Pattern,    // /^ {0,3}\\\[[ \t]*(?:\n)?([\s\S]*)$/
    pub pending_dollar: Pattern,     // /^ {0,3}\$\$[ \t]*(?:\n)?([\s\S]*)$/
    pub block_start: Pattern,        // /(?:^|\n) {0,3}(?:\$\$|\\\[)/
    pub fence_marker: Pattern,       // /^(`{3,}|~{3,})/
}

pub(crate) fn markdown_regex() -> &'static MarkdownRegex {
    use std::sync::OnceLock;
    static RE: OnceLock<MarkdownRegex> = OnceLock::new();
    RE.get_or_init(|| MarkdownRegex {
        strict_strikethrough: Pattern::compile(
            "^(~~)(?=[^\\s~])((?:\\\\.|[^\\\\])*?(?:\\\\.|[^\\s~\\\\]))\\1(?=[^~]|$)",
            "",
        )
        .expect("strict strikethrough"),
        looks_like_pending_dollar: Pattern::compile(
            "\\\\[A-Za-z]+|[_^=+*/<>()[\\]|±≤≥≠≈∈→⇒∞∫∑√-]",
            "",
        )
        .expect("pending dollar"),
        dollar_ws: Pattern::compile("^\\$\\s", "").expect("$ ws"),
        digit_start: Pattern::compile("^\\d", "").expect("digit"),
        uppercase_ident: Pattern::compile("^[A-Z_][A-Z0-9_]*(?:[^A-Za-z0-9_\\s])?$", "")
            .expect("uppercase ident"),
        ident_start: Pattern::compile("^[A-Za-z_][A-Za-z0-9_]*", "").expect("ident"),
        ws_end: Pattern::compile("\\s$", "").expect("ws end"),
        table_delimiter_row: Pattern::compile(
            "^ {0,3}\\|?[ \\t]*:?-+:?[ \\t]*(?:\\|[ \\t]*:?-+:?[ \\t]*)*\\|?[ \\t]*$",
            "",
        )
        .expect("table delimiter row"),
        block_dollar: Pattern::compile("^ {0,3}\\$\\$[ \\t]*(?:\\n)?([\\s\\S]*?)\\$\\$[ \\t]*(?:\\n|$)", "")
            .expect("block $$"),
        block_bracket: Pattern::compile("^ {0,3}\\\\\\[[ \\t]*(?:\\n)?([\\s\\S]*?)\\\\\\][ \\t]*(?:\\n|$)", "")
            .expect("block \\["),
        pending_bracket: Pattern::compile("^ {0,3}\\\\\\[[ \\t]*(?:\\n)?([\\s\\S]*)$", "").expect("pending \\["),
        pending_dollar: Pattern::compile("^ {0,3}\\$\\$[ \\t]*(?:\\n)?([\\s\\S]*)$", "").expect("pending $$"),
        block_start: Pattern::compile("(?:^|\\n) {0,3}(?:\\$\\$|\\\\\\[)", "").expect("block start"),
        fence_marker: Pattern::compile("^(`{3,}|~{3,})", "").expect("fence marker"),
    })
}

// ======================================================================
// Token model
// ======================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ListStart {
    Empty,
    Num(f64),
}

#[derive(Debug, Clone)]
pub struct TableCell {
    pub text: String,
    pub tokens: Vec<Token>,
    pub header: bool,
    pub align: Option<String>, // "right"|"center"|"left"|null
    pub inline_job: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct Token {
    pub kind: String,
    pub raw: String,
    pub text: Option<String>,
    pub tokens: Option<Vec<Token>>,
    // heading
    pub depth: Option<f64>,
    // code
    pub lang: Option<String>,
    pub code_block_style: Option<String>,
    // html
    pub pre: Option<bool>,
    pub block: Option<bool>,
    pub in_link: Option<bool>,
    pub in_raw_block: Option<bool>,
    // list / list_item
    pub ordered: Option<bool>,
    pub start: Option<ListStart>,
    pub loose: Option<bool>,
    pub items: Option<Vec<Token>>,
    pub task: Option<bool>,
    pub checked: Option<bool>,
    // def / link
    pub tag: Option<String>,
    pub href: Option<String>,
    pub title: Option<Option<String>>,
    // table
    pub header: Option<Vec<TableCell>>,
    pub rows: Option<Vec<Vec<TableCell>>>,
    pub align: Option<Vec<Option<String>>>,
    // inline text
    pub escaped: Option<bool>,
    // latex (extension markdown.ts)
    pub pending: Option<bool>,
    pub inline_job: Option<usize>,
}

impl Token {
    fn new(kind: &str, raw: String) -> Token {
        Token {
            kind: kind.to_string(),
            raw,
            ..Default::default()
        }
    }
}

// ======================================================================
// Helper string JS (unit UTF-16)
// ======================================================================

fn replace_global<F>(input: &[u16], p: &Pattern, mut f: F) -> Vec<u16>
where
    F: FnMut(&MatchOut, &[u16]) -> Vec<u16>,
{
    let mut out: Vec<u16> = Vec::with_capacity(input.len());
    let mut last = 0usize;
    let mut start = 0usize;
    while start <= input.len() {
        let Some(m) = p.exec(input, start) else { break };
        out.extend_from_slice(&input[last..m.index]);
        let matched = &input[m.index..m.end];
        out.extend_from_slice(&f(&m, matched));
        last = m.end;
        start = if m.end == m.index { m.end + 1 } else { m.end };
    }
    out.extend_from_slice(&input[last..]);
    out
}

fn replace_global_str(input: &[u16], p: &Pattern, with: &[u16]) -> Vec<u16> {
    replace_global(input, p, |_m, _s| with.to_vec())
}

fn exec_global(p: &Pattern, input: &[u16]) -> Vec<MatchOut> {
    let mut out = Vec::new();
    let mut start = 0usize;
    while start <= input.len() {
        let Some(m) = p.exec(input, start) else { break };
        start = if m.end == m.index { m.end + 1 } else { m.end };
        out.push(m);
    }
    out
}

fn rstrip_char(l: &[u16], e: u16) -> Vec<u16> {
    let mut n = l.len();
    while n > 0 && l[n - 1] == e {
        n -= 1;
    }
    l[..n].to_vec()
}

fn rtrim_blank_lines(l: &[u16]) -> Vec<u16> {
    let lines = split_units(l, b'\n' as u16);
    let mut t = lines.len() as i64 - 1;
    while t >= 0 {
        let blank = lines[t as usize].iter().all(|&u| u == b' ' as u16 || u == b'\t' as u16);
        if !blank {
            break;
        }
        t -= 1;
    }
    if (lines.len() as i64 - t) <= 2 {
        return l.to_vec();
    }
    join_units(&lines[..(t + 1) as usize])
}

fn split_units(l: &[u16], sep: u16) -> Vec<Vec<u16>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for &u in l {
        if u == sep {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(u);
        }
    }
    out.push(cur);
    out
}

fn join_units(parts: &[Vec<u16>]) -> Vec<u16> {
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push(b'\n' as u16);
        }
        out.extend_from_slice(p);
    }
    out
}

pub(crate) fn js_trim_units(l: &[u16]) -> Vec<u16> {
    let s = utf16_to_string(l);
    js_semantics::js_trim(&s).encode_utf16().collect()
}

pub(crate) fn js_trim_end_units(l: &[u16]) -> Vec<u16> {
    let s = utf16_to_string(l);
    crate::utils::js_trim_end(&s).encode_utf16().collect()
}

fn to_string_u(units: &[u16]) -> String {
    utf16_to_string(units)
}

// ======================================================================
// Lexer
// ======================================================================

struct InlineJob {
    src: Vec<u16>,
    out: Vec<Token>,
}

pub struct Lexer {
    pub tokens: Vec<Token>,
    links: HashMap<String, (String, Option<String>)>,
    state_in_link: bool,
    state_in_raw_block: bool,
    state_link_emitted: bool,
    state_top: bool,
    inline_queue: Vec<InlineJob>,
    inline_depth: usize,
}

const INLINE_DEPTH_LIMIT: usize = 5_900;

const INLINE_DEPTH_ERR: &str = "Maximum call stack size exceeded.";

pub fn lex(src: &str) -> Result<Vec<Token>, String> {
    let mut lx = Lexer {
        tokens: Vec::new(),
        links: HashMap::new(),
        state_in_link: false,
        state_in_raw_block: false,
        state_link_emitted: false,
        state_top: true,
        inline_queue: Vec::new(),
        inline_depth: 0,
    };
    let mut units = utf16_units(src);
    // lex(): e = e.replace(carriageReturn, "\n") — global.
    units = replace_global_str(&units, &rules().other_carriage_return, &[b'\n' as u16]);
    let mut tokens = std::mem::take(&mut lx.tokens);
    lx.block_tokens(&units, &mut tokens, false)?;
    let mut jobs = std::mem::take(&mut lx.inline_queue);
    for job in jobs.iter_mut() {
        let mut out = std::mem::take(&mut job.out);
        lx.inline_tokens(&job.src, &mut out)?;
        job.out = out;
    }
    lx.inline_queue = jobs;
    let jobs = std::mem::take(&mut lx.inline_queue);
    if !jobs.is_empty() {
        attach_jobs(&mut tokens, &jobs);
    }
    lx.tokens = tokens;
    Ok(std::mem::take(&mut lx.tokens))
}

fn attach_jobs(tokens: &mut [Token], jobs: &[InlineJob]) {
    for t in tokens.iter_mut() {
        if let Some(id) = t.inline_job {
            if let Some(job) = jobs.get(id) {
                t.tokens = Some(job.out.clone());
            }
        }
        if let Some(inner) = t.tokens.as_mut() {
            attach_jobs(inner, jobs);
        }
        if let Some(items) = t.items.as_mut() {
            attach_jobs(items, jobs);
        }
        if let Some(h) = t.header.as_mut() {
            for cell in h.iter_mut() {
                if let Some(id) = cell.inline_job {
                    if let Some(job) = jobs.get(id) {
                        cell.tokens = job.out.clone();
                    }
                }
                attach_jobs(&mut cell.tokens, jobs);
            }
        }
        if let Some(rows) = t.rows.as_mut() {
            for row in rows.iter_mut() {
                for cell in row.iter_mut() {
                    if let Some(id) = cell.inline_job {
                        if let Some(job) = jobs.get(id) {
                            cell.tokens = job.out.clone();
                        }
                    }
                    attach_jobs(&mut cell.tokens, jobs);
                }
            }
        }
    }
}

fn infinite_loop_error(code_unit: u16) -> String {
    format!("Infinite loop on byte: {code_unit}")
}

impl Lexer {
    fn inline(&mut self, src: &[u16], owner: &mut Token) {
        owner.inline_job = Some(self.inline_queue.len());
        self.inline_queue.push(InlineJob {
            src: src.to_vec(),
            out: Vec::new(),
        });
    }

    // ==================================================================
    // blockTokens
    // ==================================================================

    fn block_tokens(&mut self, src: &[u16], out: &mut Vec<Token>, top: bool) -> Result<(), String> {
        let mut e: Vec<u16> = src.to_vec();
        let mut s_prev = usize::MAX;
        let mut top_flag = top;
        while !e.is_empty() {
            if e.len() < s_prev {
                s_prev = e.len();
            } else {
                return Err(infinite_loop_error(e[0]));
            }
            // 1) extensions block (latexBlock) — markdown.ts
            if let Some(tok) = self.ext_block_latex(&e)? {
                let consumed = utf16_units(&tok.raw).len();
                e = e[consumed..].to_vec();
                out.push(tok);
                continue;
            }
            // 2) space
            if let Some(tok) = self.t_space(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                let merge_newline = n == 1 && !out.is_empty();
                if merge_newline {
                    out.last_mut().expect("exists").raw.push('\n');
                } else {
                    out.push(tok);
                }
                continue;
            }
            // 3) code (indented)
            if let Some(tok) = self.t_code(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                let merged = matches!(out.last().map(|t| t.kind.as_str()), Some("paragraph") | Some("text"));
                if merged {
                    let o = out.last_mut().expect("exists");
                    if !o.raw.ends_with('\n') {
                        o.raw.push('\n');
                    }
                    o.raw.push_str(&tok.raw);
                    let code_text = tok.text.clone().unwrap_or_default();
                    let prev = o.text.clone().unwrap_or_default();
                    o.text = Some(format!("{prev}\n{code_text}"));
                    let units = utf16_units(o.text.as_ref().expect("text"));
                    if let Some(job) = self.inline_queue.last_mut() {
                        job.src = units;
                    }
                } else {
                    out.push(tok);
                }
                continue;
            }
            // 4) fences
            if let Some(tok) = self.t_fences(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 5) heading
            if let Some(tok) = self.t_heading(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 6) hr
            if let Some(tok) = self.t_hr(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 7) blockquote
            if let Some(tok) = self.t_blockquote(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 8) list
            if let Some(tok) = self.t_list(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 9) html block
            if let Some(tok) = self.t_html(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 10) def
            if let Some(tok) = self.t_def(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                let merged = matches!(out.last().map(|t| t.kind.as_str()), Some("paragraph") | Some("text"));
                if merged {
                    let o = out.last_mut().expect("exists");
                    if !o.raw.ends_with('\n') {
                        o.raw.push('\n');
                    }
                    o.raw.push_str(&tok.raw);
                    let def_raw = tok.raw.clone();
                    let prev = o.text.clone().unwrap_or_default();
                    o.text = Some(format!("{prev}\n{def_raw}"));
                    let units = utf16_units(o.text.as_ref().expect("text"));
                    if let Some(job) = self.inline_queue.last_mut() {
                        job.src = units;
                    }
                } else {
                    let tag = tok.tag.clone().unwrap_or_default();
                    let href = tok.href.clone().unwrap_or_default();
                    // tok.title: Option<Option<String>> — None = undefined
                    let title = tok.title.clone().unwrap_or(None);
                    if !self.links.contains_key(&tag) {
                        self.links.insert(tag, (href, title));
                        out.push(tok);
                    }
                }
                continue;
            }
            // 11) table
            if let Some(tok) = self.t_table(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 12) lheading
            if let Some(tok) = self.t_lheading(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            let mut i_slice: &[u16] = &e;
            {
                let start_pat = &markdown_regex().block_start;
                if e.len() > 0 {
                    let u1 = e[1..].to_vec();
                    if let Some(m) = start_pat.exec(&u1, 0) {
                        let o = m.index; // >= 0
                        i_slice = &e[..(o + 1).min(e.len())];
                    }
                }
            }
            let tok = if self.state_top { self.t_paragraph(i_slice)? } else { None };
            if let Some(tok) = tok {
                let n = utf16_units(&tok.raw).len();
                let merged = top_flag
                    && matches!(out.last().map(|t| t.kind.as_str()), Some("paragraph"));
                if merged {
                    let o = out.last_mut().expect("exists");
                    if !o.raw.ends_with('\n') {
                        o.raw.push('\n');
                    }
                    o.raw.push_str(&tok.raw);
                    let para_text = tok.text.clone().unwrap_or_default();
                    let prev = o.text.clone().unwrap_or_default();
                    o.text = Some(format!("{prev}\n{para_text}"));
                    self.inline_queue.pop();
                    let units = utf16_units(o.text.as_ref().expect("text"));
                    if let Some(job) = self.inline_queue.last_mut() {
                        job.src = units;
                    }
                } else {
                    out.push(tok);
                }
                top_flag = i_slice.len() != e.len();
                e = e[n..].to_vec();
                continue;
            }
            // 14) text
            let mut tok = self.t_text(&e)?;
            if let Some(tok) = tok.take() {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                let merged = matches!(out.last().map(|t| t.kind.as_str()), Some("text"));
                if merged {
                    let o = out.last_mut().expect("exists");
                    if !o.raw.ends_with('\n') {
                        o.raw.push('\n');
                    }
                    o.raw.push_str(&tok.raw);
                    let tok_text = tok.text.clone().unwrap_or_default();
                    let prev = o.text.clone().unwrap_or_default();
                    o.text = Some(format!("{prev}\n{tok_text}"));
                    self.inline_queue.pop();
                    let units = utf16_units(o.text.as_ref().expect("text"));
                    if let Some(job) = self.inline_queue.last_mut() {
                        job.src = units;
                    }
                } else {
                    out.push(tok);
                }
                continue;
            }
            return Err(infinite_loop_error(e[0]));
        }
        self.state_top = true;
        Ok(())
    }

    // ==================================================================
    // Block tokenizers (Tokenizer methods marked)
    // ==================================================================

    fn t_space(&self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_newline.exec(src, 0) else {
            return Ok(None);
        };
        if m.end == 0 {
            return Ok(None); // m[0].length > 0
        }
        Ok(Some(Token::new("space", to_string_u(&src[..m.end]))))
    }

    fn t_code(&self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_code.exec(src, 0) else {
            return Ok(None);
        };
        let raw_units = rtrim_blank_lines(&src[..m.end]);
        let raw = to_string_u(&raw_units);
        // text = raw.replace(codeRemoveIndent gm, "")
        let text_units = replace_global_str(
            &utf16_units(&raw),
            &r.other_code_remove_indent,
            &[],
        );
        let mut tok = Token::new("code", raw);
        tok.code_block_style = Some("indented".to_string());
        tok.text = Some(to_string_u(&text_units));
        Ok(Some(tok))
    }

    fn t_fences(&self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_fences.exec(src, 0) else {
            return Ok(None);
        };
        let n = m.end;
        // kt(n, t[3] || "", rules) — indent compensation
        let fence_line = &src[..n];
        let lang_group = m.group_text(src, 2);
        let body_group = m.group_text(src, 3);
        let mut text_units: Vec<u16> = body_group.unwrap_or(&[]).to_vec();
        if let Some(cm) = r.other_indent_code_compensation.exec(fence_line, 0) {
            let s = cm.group_text(fence_line, 1).unwrap_or(&[]); // (\s+)
            let body_lines = split_units(&text_units, b'\n' as u16);
            let mut out_lines = Vec::with_capacity(body_lines.len());
            for line in body_lines {
                match r.other_beginning_space.exec(&line, 0) {
                    Some(bm) => {
                        let o = bm.end; // ^\s+ match length (= o.length)
                        if o >= s.len() {
                            out_lines.push(line[s.len()..].to_vec());
                        } else {
                            out_lines.push(line);
                        }
                    }
                    None => out_lines.push(line),
                }
            }
            text_units = join_units(&out_lines);
        }
        let mut tok = Token::new("code", to_string_u(&src[..n]));
        // lang = t[2] ? t[2].trim().replace(anyPunctuation, "$1") : t[2]
        let lang = match lang_group {
            Some(g) if !g.is_empty() => {
                let trimmed = js_trim_units(g);
                let cleaned = replace_global(&trimmed, &r.inline_any_punctuation, |mm, _s| {
                    mm.group_text(&trimmed, 1).unwrap_or(&[]).to_vec()
                });
                Some(to_string_u(&cleaned))
            }
            Some(g) => Some(to_string_u(g)), // "" (falsy) → lang = t[2] = ""
            None => None,
        };
        tok.lang = lang;
        tok.text = Some(to_string_u(&text_units));
        Ok(Some(tok))
    }

    fn t_heading(&mut self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_heading.exec(src, 0) else {
            return Ok(None);
        };
        let raw = to_string_u(&rstrip_char(&src[..m.end], b'\n' as u16));
        let g2 = m.group_text(src, 2).unwrap_or(&[]);
        let mut n = js_trim_units(g2);
        if r.other_ending_hash.test(&n) {
            let s = rstrip_char(&n, b'#' as u16);
            // (pedantic || !s || endingSpaceChar.test(s)) → n = s.trim()
            if s.is_empty() || r.other_ending_space_char.test(&s) {
                n = js_trim_units(&s);
            }
        }
        let mut tok = Token::new("heading", raw);
        tok.depth = Some(m.group_text(src, 1).map(|g| g.len() as f64).unwrap_or(0.0));
        let n_str = to_string_u(&n);
        let n_units = utf16_units(&n_str);
        tok.text = Some(n_str.clone());
        self.inline(&n_units, &mut tok);
        Ok(Some(tok))
    }

    fn t_hr(&self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_hr.exec(src, 0) else {
            return Ok(None);
        };
        Ok(Some(Token::new(
            "hr",
            to_string_u(&rstrip_char(&src[..m.end], b'\n' as u16)),
        )))
    }

    fn t_blockquote(&mut self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_blockquote.exec(src, 0) else {
            return Ok(None);
        };
        let n_all = split_units(&rstrip_char(&src[..m.end], b'\n' as u16), b'\n' as u16);
        let mut n = n_all;
        let mut s_raw: Vec<u16> = Vec::new();
        let mut r_text: Vec<u16> = Vec::new();
        let mut i_tokens: Vec<Token> = Vec::new();
        while !n.is_empty() {
            let mut u: Vec<Vec<u16>> = Vec::new();
            let mut o_top = false;
            let mut a = 0usize;
            while a < n.len() {
                if r.other_blockquote_start.test(&n[a]) {
                    u.push(n[a].clone());
                    o_top = true;
                } else if !o_top {
                    u.push(n[a].clone());
                } else {
                    break;
                }
                a += 1;
            }
            n = n[a.min(n.len())..].to_vec();
            let p = join_units(&u);
            // c = p.replace(setextReplace, "\n    $1").replace(setextReplace2 gm, "")
            let nl_pad = utf16_units("\n    ");
            let c1 = replace_global(&p, &r.other_blockquote_setext_replace, |mm, seg| {
                let mut v = nl_pad.clone();
                v.extend_from_slice(mm.group_text(seg, 1).unwrap_or(&[]));
                v
            });
            let c = replace_global_str(&c1, &r.other_blockquote_setext_replace2, &[]);
            if s_raw.is_empty() {
                s_raw = p.clone();
            } else {
                s_raw.push(b'\n' as u16);
                s_raw.extend_from_slice(&p);
            }
            if r_text.is_empty() {
                r_text = c.clone();
            } else {
                r_text.push(b'\n' as u16);
                r_text.extend_from_slice(&c);
            }
            let saved_top = self.state_top;
            self.state_top = true;
            self.block_tokens(&c, &mut i_tokens, true)?;
            self.state_top = saved_top;
            if n.is_empty() {
                break;
            }
            let d_kind = i_tokens.last().map(|t| t.kind.clone());
            if d_kind.as_deref() == Some("code") {
                break;
            }
            if d_kind.as_deref() == Some("blockquote") {
                let o = i_tokens.last().expect("exists");
                let o_text_units = utf16_units(o.text.as_ref().expect("blockquote text"));
                let g = join_units(&n);
                let mut w = utf16_units(o.raw.as_str());
                w.push(b'\n' as u16);
                w.extend_from_slice(&replace_global_str(&g, &r.other_blockquote_setext_replace2, &[]));
                let e_tok = self.t_blockquote(&w)?.expect("recursive blockquote");
                let e_text_units = utf16_units(e_tok.text.as_ref().expect("text"));
                *i_tokens.last_mut().expect("exists") = e_tok;
                s_raw.push(b'\n' as u16);
                s_raw.extend_from_slice(&g);
                // r = r.substring(0, r.length - O.text.length) + E.text
                let keep = r_text.len().saturating_sub(o_text_units.len());
                let mut nr = r_text[..keep].to_vec();
                nr.extend_from_slice(&e_text_units);
                r_text = nr;
            } else if d_kind.as_deref() == Some("list") {
                let o = i_tokens.last().expect("exists");
                let o_raw_units = utf16_units(o.raw.as_str());
                let g_tail = join_units(&n);
                let mut g = o_raw_units.clone();
                g.push(b'\n' as u16);
                g.extend_from_slice(&g_tail);
                let w = self.t_list(&g)?.expect("recursive list");
                let w_raw_units = utf16_units(w.raw.as_str());
                *i_tokens.last_mut().expect("exists") = w;
                // s = s.substring(0, s.length - d.raw.length) + w.raw
                let keep_s = s_raw.len().saturating_sub(o_raw_units.len());
                let mut ns = s_raw[..keep_s].to_vec();
                ns.extend_from_slice(&w_raw_units);
                s_raw = ns;
                // r = r.substring(0, r.length - O.raw.length) + w.raw
                let keep_r = r_text.len().saturating_sub(o_raw_units.len());
                let mut nr = r_text[..keep_r].to_vec();
                nr.extend_from_slice(&w_raw_units);
                r_text = nr;
                // n = g.substring(i.at(-1).raw.length).split("\n")
                let w_len = w_raw_units.len();
                let rest = if w_len <= g.len() { g[w_len..].to_vec() } else { Vec::new() };
                n = split_units(&rest, b'\n' as u16);
                continue;
            }
        }
        let mut tok = Token::new("blockquote", to_string_u(&s_raw));
        tok.tokens = Some(i_tokens);
        tok.text = Some(to_string_u(&r_text));
        Ok(Some(tok))
    }
}

impl Lexer {
    fn t_list(&mut self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_list.exec(src, 0) else {
            return Ok(None);
        };
        // n = t[1].trim(); s = n.length > 1 (ordered)
        let g1 = m.group_text(src, 1).unwrap_or(&[]).to_vec();
        let n_trim = js_trim_units(&g1);
        let ordered = n_trim.len() > 1;
        let mut list = Token::new("list", String::new());
        list.ordered = Some(ordered);
        list.start = Some(if ordered {
            // start = +n.slice(0,-1) — digit string ≤9; ToNumber
            let head = &n_trim[..n_trim.len() - 1];
            let head_str = to_string_u(head);
            ListStart::Num(js_semantics::js_string_to_number(&head_str))
        } else {
            ListStart::Empty
        });
        list.loose = Some(false);
        list.items = Some(Vec::new());
        let bullet_src = if ordered {
            let mut v: Vec<u16> = utf16_units("\\d{1,9}\\");
            v.push(n_trim[n_trim.len() - 1]);
            v
        } else {
            let mut v: Vec<u16> = vec![b'\\' as u16];
            v.extend_from_slice(&n_trim);
            v
        };
        // i = listItemRegex(n) = ^( {0,3}<n>)((?:[\t ][^\n]*)?(?:\n|$))
        let item_re_src = {
            let mut v: Vec<u16> = utf16_units("^( {0,3}");
            v.extend_from_slice(&bullet_src);
            v.extend_from_slice(&utf16_units(")((?:[\t ][^\n]*)?(?:\n|$))"));
            to_string_u(&v)
        };
        let item_re = Pattern::compile(&item_re_src, "").map_err(|e| e)?;
        let mut e: Vec<u16> = src.to_vec();
        let mut o_loose_seen = false;
        let mut list_raw_units: Vec<u16> = Vec::new();
        while !e.is_empty() {
            let mut a_blank = false;
            let mut p_item: Vec<u16> = Vec::new();
            let mut c_text: Vec<u16>;
            let Some(im) = item_re.exec(&e, 0) else { break };
            if r.block_hr.test(&e) {
                break;
            }
            let t0 = im.end; // p = t[0]
            p_item.extend_from_slice(&e[..t0]);
            let bullet_units = im.group_text(&e, 1).unwrap_or(&[]).to_vec();
            let h = {
                let full = im.group_text(&e, 2).unwrap_or(&[]).to_vec();
                let mut line = Vec::new();
                for &u in &full {
                    if u == b'\n' as u16 {
                        break;
                    }
                    line.push(u);
                }
                line
            };
            e = e[t0..].to_vec();
            let d = {
                let mut line = Vec::new();
                for &u in &e {
                    if u == b'\n' as u16 {
                        break;
                    }
                    line.push(u);
                }
                line
            };
            let mut o_blank = js_trim_units(&h).is_empty();
            let g_indent: usize;
            let c_text2: Vec<u16>;
            if o_blank {
                g_indent = bullet_units.len() + 1;
                c_text2 = Vec::new();
            } else {
                let found = h.iter().position(|&u| u != b' ' as u16);
                let g0: i64 = match found {
                    Some(idx) => idx as i64,
                    None => -1,
                };
                let g0 = if g0 > 4 { 1 } else { g0 };
                c_text2 = js_slice(&h, g0, i64::MAX);
                g_indent = (g0 + bullet_units.len() as i64) as usize;
            }
            c_text = c_text2;
            if o_blank && r.other_blank_line.test(&d) {
                p_item.extend_from_slice(&d);
                p_item.push(b'\n' as u16);
                e = e[(d.len() + 1).min(e.len())..].to_vec();
                a_blank = true;
            }
            if !a_blank {
                let level = memo_level(g_indent);
                let w_next = dyn_indent("nextBullet", level);
                let e_hr = dyn_indent("hr", level);
                let ne_fences = dyn_indent("fencesBegin", level);
                let re_heading = dyn_indent("headingBegin", level);
                let be_html = dyn_indent("htmlBegin", level);
                let re_blockquote = dyn_indent("blockquoteBegin", level);
                let mut h_running = h.clone();
                loop {
                    if e.is_empty() {
                        break;
                    }
                    let n_line: Vec<u16> = {
                        let mut line = Vec::new();
                        for &u in &e {
                            if u == b'\n' as u16 {
                                break;
                            }
                            line.push(u);
                        }
                        line
                    };
                    let mut d2 = n_line.clone();
                    // D = d.replace(tabCharGlobal, "    ")
                    d2 = replace_global_str(&d2, &r.other_tab_char_global, utf16_units("    ").as_slice());
                    if ne_fences.test(&d2)
                        || re_heading.test(&d2)
                        || be_html.test(&d2)
                        || re_blockquote.test(&d2)
                        || w_next.test(&d2)
                        || e_hr.test(&d2)
                    {
                        break;
                    }
                    let d_first_nonspace = d2.iter().position(|&u| u != b' ' as u16);
                    let d_ge_g = match d_first_nonspace {
                        Some(idx) => idx >= g_indent,
                        None => false,
                    };
                    if d_ge_g || js_trim_units(&n_line).is_empty() {
                        c_text.push(b'\n' as u16);
                        c_text.extend_from_slice(&d2[g_indent.min(d2.len())..]);
                    } else {
                        let h4 = replace_global_str(
                            &h_running,
                            &r.other_tab_char_global,
                            utf16_units("    ").as_slice(),
                        );
                        let h_first_nonspace = h4.iter().position(|&u| u != b' ' as u16);
                        let h_ge_4 = match h_first_nonspace {
                            Some(idx) => idx >= 4,
                            None => false,
                        };
                        if o_blank
                            || h_ge_4
                            || ne_fences.test(&h_running)
                            || re_heading.test(&h_running)
                            || e_hr.test(&h_running)
                        {
                            break;
                        }
                        c_text.push(b'\n' as u16);
                        c_text.extend_from_slice(&n_line);
                    }
                    o_blank = js_trim_units(&n_line).is_empty();
                    p_item.extend_from_slice(&n_line);
                    p_item.push(b'\n' as u16);
                    e = if n_line.len() + 1 <= e.len() {
                        e[n_line.len() + 1..].to_vec()
                    } else {
                        Vec::new()
                    };
                    h_running = d2[g_indent.min(d2.len())..].to_vec();
                }
            }
            // loose: r.loose || (o ? r.loose = true : doubleBlankLine.test(p) && (o = true))
            let cur_loose = list.loose.unwrap_or(false);
            if !cur_loose {
                if o_loose_seen {
                    list.loose = Some(true);
                } else if r.other_double_blank_line.test(&p_item) {
                    o_loose_seen = true;
                }
            }
            let task = r.other_list_is_task.test(&c_text);
            let mut item = Token::new("list_item", to_string_u(&p_item));
            item.task = Some(task);
            item.loose = Some(false);
            item.text = Some(to_string_u(&c_text));
            item.tokens = Some(Vec::new());
            list.items.as_mut().expect("items").push(item);
            list_raw_units.extend_from_slice(&p_item);
        }
        let items = list.items.as_mut().expect("items");
        if let Some(u_last) = items.last_mut() {
            let raw_units = utf16_units(u_last.raw.as_str());
            u_last.raw = to_string_u(&js_trim_end_units(&raw_units));
            let text_units = utf16_units(u_last.text.as_ref().expect("text").as_str());
            u_last.text = Some(to_string_u(&js_trim_end_units(&text_units)));
        } else {
            return Ok(None);
        }
        list.raw = to_string_u(&js_trim_end_units(&list_raw_units));
        let items_snapshot: Vec<Vec<u16>> = items
            .iter()
            .map(|it| utf16_units(it.text.as_ref().expect("text").as_str()))
            .collect();
        for (idx, it) in items.iter_mut().enumerate() {
            self.state_top = false;
            let mut item_tokens: Vec<Token> = Vec::new();
            self.block_tokens(&items_snapshot[idx], &mut item_tokens, false)?;
            it.tokens = Some(item_tokens);
            if !list.loose.unwrap_or(false) {
                let space_raws: Vec<&Token> = it
                    .tokens
                    .as_ref()
                    .expect("tokens")
                    .iter()
                    .filter(|t| t.kind == "space")
                    .collect();
                let c = !space_raws.is_empty()
                    && space_raws
                        .iter()
                        .any(|h| r.other_any_line.test(&utf16_units(h.raw.as_str())));
                list.loose = Some(c);
            }
        }
        // task checkbox + inlineQueue src replace
        let items_len = items.len();
        for idx in 0..items_len {
            let (task_flag, _checked, first_kind, _first_has_tokens, _first_job, raw_units) = {
                let it = &items[idx];
                let first = it.tokens.as_ref().expect("tokens").first();
                (
                    it.task.unwrap_or(false),
                    it.checked,
                    first.map(|t| t.kind.clone()),
                    first.map(|t| t.inline_job.is_some()).unwrap_or(false),
                    first.and_then(|t| t.inline_job),
                    utf16_units(it.raw.as_str()),
                )
            };
            if task_flag && matches!(first_kind.as_deref(), Some("text") | Some("paragraph")) {
                let it = &mut items[idx];
                it.text = Some(to_string_u(&replace_global_str(
                    &utf16_units(it.text.as_ref().expect("text").as_str()),
                    &r.other_list_replace_task,
                    &[],
                )));
                let first = it.tokens.as_mut().expect("tokens").first_mut().expect("exists");
                first.raw = to_string_u(&replace_global_str(
                    &utf16_units(first.raw.as_str()),
                    &r.other_list_replace_task,
                    &[],
                ));
                first.text = Some(to_string_u(&replace_global_str(
                    &utf16_units(first.text.as_ref().expect("text").as_str()),
                    &r.other_list_replace_task,
                    &[],
                )));
                for job in self.inline_queue.iter_mut().rev() {
                    if r.other_list_is_task.test(&job.src) {
                        job.src =
                            replace_global_str(&job.src, &r.other_list_replace_task, &[]);
                        break;
                    }
                }
                // c = listTaskCheckbox.exec(a.raw)
                if let Some(cm) = r.other_list_task_checkbox.exec(&raw_units, 0) {
                    let cb_raw0 = raw_units[cm.index..cm.end].to_vec();
                    let mut cb_raw = cb_raw0.clone();
                    cb_raw.push(b' ' as u16);
                    let checked_val = cb_raw0 != utf16_units("[ ]");
                    items[idx].checked = Some(checked_val);
                    let checkbox = Token {
                        kind: "checkbox".to_string(),
                        raw: to_string_u(&cb_raw),
                        checked: Some(checked_val),
                        ..Default::default()
                    };
                    let loose = list.loose.unwrap_or(false);
                    if loose {
                        let first = items[idx].tokens.as_mut().expect("tokens").first_mut();
                        if let Some(f) = first {
                            if matches!(f.kind.as_str(), "paragraph" | "text") && f.inline_job.is_some()
                            {
                                f.raw = format!("{}{}", to_string_u(&cb_raw), f.raw);
                                f.text = Some(format!(
                                    "{}{}",
                                    to_string_u(&cb_raw),
                                    f.text.as_ref().expect("text")
                                ));
                                let job_id = f.inline_job.expect("job");
                                self.inline_queue[job_id].out.insert(0, checkbox);
                            } else {
                                let mut para = Token::new("paragraph", to_string_u(&cb_raw));
                                para.text = Some(to_string_u(&cb_raw));
                                para.tokens = Some(vec![checkbox]);
                                items[idx].tokens.as_mut().expect("tokens").insert(0, para);
                            }
                        } else {
                            let mut para = Token::new("paragraph", to_string_u(&cb_raw));
                            para.text = Some(to_string_u(&cb_raw));
                            para.tokens = Some(vec![checkbox]);
                            items[idx].tokens.as_mut().expect("tokens").insert(0, para);
                        }
                    } else {
                        items[idx]
                            .tokens
                            .as_mut()
                            .expect("tokens")
                            .insert(0, checkbox);
                    }
                }
            } else if task_flag {
                items[idx].task = Some(false);
            }
        }
        if list.loose.unwrap_or(false) {
            for it in items.iter_mut() {
                it.loose = Some(true);
                for t in it.tokens.as_mut().expect("tokens").iter_mut() {
                    if t.kind == "text" {
                        t.kind = "paragraph".to_string();
                    }
                }
            }
        }
        Ok(Some(list))
    }

    fn t_html(&self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_html.exec(src, 0) else {
            return Ok(None);
        };
        let n_units = rtrim_blank_lines(&src[..m.end]);
        let n = to_string_u(&n_units);
        let pre = matches!(
            m.group_text(src, 1).map(to_string_u).as_deref(),
            Some("pre") | Some("script") | Some("style")
        );
        let mut tok = Token::new("html", n.clone());
        tok.block = Some(true);
        tok.pre = Some(pre);
        tok.text = Some(n);
        Ok(Some(tok))
    }

    fn t_def(&self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_def.exec(src, 0) else {
            return Ok(None);
        };
        // tag = t[1].toLowerCase().replace(multipleSpaceGlobal, " ")
        let tag_units = m.group_text(src, 1).unwrap_or(&[]).to_vec();
        let tag_lower: Vec<u16> = to_string_u(&tag_units).to_lowercase().encode_utf16().collect();
        let tag = to_string_u(&replace_global_str(
            &tag_lower,
            &r.other_multiple_space_global,
            utf16_units(" ").as_slice(),
        ));
        // href = t[2].replace(hrefBrackets, "$1").replace(anyPunctuation, "$1")
        let href_raw = m.group_text(src, 2).unwrap_or(&[]).to_vec();
        let href1 = replace_global(&href_raw, &r.other_href_brackets, |mm, seg| {
            mm.group_text(seg, 1).unwrap_or(seg).to_vec()
        });
        let href = to_string_u(&replace_global(&href1, &r.inline_any_punctuation, |mm, seg| {
            mm.group_text(seg, 1).unwrap_or(seg).to_vec()
        }));
        // title = t[3] ? t[3].substring(1, len-1).replace(anyPunctuation, "$1") : t[3]
        let title = match m.group_text(src, 3) {
            Some(g) => {
                let inner = &g[1..g.len().saturating_sub(1)];
                let cleaned = replace_global(inner, &r.inline_any_punctuation, |mm, seg| {
                    mm.group_text(seg, 1).unwrap_or(seg).to_vec()
                });
                Some(Some(to_string_u(&cleaned)))
            }
            None => Some(None),
        };
        let mut tok = Token::new(
            "def",
            to_string_u(&rstrip_char(&src[..m.end], b'\n' as u16)),
        );
        tok.tag = Some(tag);
        tok.href = Some(href);
        tok.title = title;
        Ok(Some(tok))
    }

    fn t_table(&mut self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_table.exec(src, 0) else {
            return Ok(None);
        };
        let delim_units = m.group_text(src, 2).unwrap_or(&[]).to_vec();
        if !r.other_table_delimiter.test(&delim_units) {
            return Ok(None);
        }
        let head_units = m.group_text(src, 1).unwrap_or(&[]).to_vec();
        let n_cells = split_cells(&head_units, None, &r);
        // align = t[2].replace(tableAlignChars, "").split("|")
        let align_parts: Vec<String> = {
            let cleaned = replace_global_str(&delim_units, &r.other_table_align_chars, &[]);
            split_units(&cleaned, b'|' as u16)
                .into_iter()
                .map(|p| to_string_u(&p))
                .collect()
        };
        let rows_src: Vec<Vec<u16>> = match m.group_text(src, 3) {
            Some(g) if !js_trim_units(g).is_empty() => {
                let no_blank = replace_global_str(g, &r.other_table_row_blank_line, &[]);
                split_units(&no_blank, b'\n' as u16)
            }
            _ => Vec::new(),
        };
        if n_cells.len() != align_parts.len() {
            return Ok(None);
        }
        let mut align: Vec<Option<String>> = Vec::new();
        for cell in &align_parts {
            let cu = utf16_units(cell);
            if r.other_table_align_right.test(&cu) {
                align.push(Some("right".to_string()));
            } else if r.other_table_align_center.test(&cu) {
                align.push(Some("center".to_string()));
            } else if r.other_table_align_left.test(&cu) {
                align.push(Some("left".to_string()));
            } else {
                align.push(None);
            }
        }
        let mut tok = Token::new(
            "table",
            to_string_u(&rstrip_char(&src[..m.end], b'\n' as u16)),
        );
        let mut header: Vec<TableCell> = Vec::new();
        for (o, cell) in n_cells.iter().enumerate() {
            let mut cell_tok = TableCell {
                text: cell.clone(),
                tokens: Vec::new(),
                header: true,
                align: align.get(o).cloned().flatten(),
                inline_job: None,
            };
            let units = utf16_units(cell);
            let mut dummy = Token::default();
            self.inline(&units, &mut dummy);
            cell_tok.inline_job = dummy.inline_job;
            header.push(cell_tok);
        }
        let mut rows: Vec<Vec<TableCell>> = Vec::new();
        for row in &rows_src {
            let cells = split_cells(row, Some(header.len()), &r);
            let mut out_row: Vec<TableCell> = Vec::new();
            for (a, cell) in cells.iter().enumerate() {
                let mut cell_tok = TableCell {
                    text: cell.clone(),
                    tokens: Vec::new(),
                    header: false,
                    align: align.get(a).cloned().flatten(),
                    inline_job: None,
                };
                let units = utf16_units(cell);
                let mut dummy = Token::default();
                self.inline(&units, &mut dummy);
                cell_tok.inline_job = dummy.inline_job;
                out_row.push(cell_tok);
            }
            rows.push(out_row);
        }
        tok.header = Some(header);
        tok.rows = Some(rows);
        tok.align = Some(align);
        Ok(Some(tok))
    }

    fn t_lheading(&mut self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_lheading.exec(src, 0) else {
            return Ok(None);
        };
        let g1 = m.group_text(src, 1).unwrap_or(&[]);
        let g2 = m.group_text(src, 2).unwrap_or(&[]);
        let n = js_trim_units(g1);
        let depth = if g2.first() == Some(&(b'=' as u16)) { 1.0 } else { 2.0 };
        let mut tok = Token::new(
            "heading",
            to_string_u(&rstrip_char(&src[..m.end], b'\n' as u16)),
        );
        tok.depth = Some(depth);
        let n_str = to_string_u(&n);
        tok.text = Some(n_str.clone());
        let n_units = utf16_units(&n_str);
        self.inline(&n_units, &mut tok);
        Ok(Some(tok))
    }

    fn t_paragraph(&mut self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_paragraph.exec(src, 0) else {
            return Ok(None);
        };
        let g1 = m.group_text(src, 1).unwrap_or(&[]).to_vec();
        // n = t[1].charAt(len-1) === "\n" ? t[1].slice(0,-1) : t[1]
        let n: Vec<u16> = if g1.last() == Some(&(b'\n' as u16)) {
            g1[..g1.len() - 1].to_vec()
        } else {
            g1
        };
        let mut tok = Token::new("paragraph", to_string_u(&src[..m.end]));
        let n_str = to_string_u(&n);
        tok.text = Some(n_str.clone());
        let n_units = utf16_units(&n_str);
        self.inline(&n_units, &mut tok);
        Ok(Some(tok))
    }

    fn t_text(&mut self, src: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.block_text.exec(src, 0) else {
            return Ok(None);
        };
        let raw = to_string_u(&src[..m.end]);
        let mut tok = Token::new("text", raw.clone());
        tok.text = Some(raw.clone());
        let units = utf16_units(&raw);
        self.inline(&units, &mut tok);
        Ok(Some(tok))
    }

}

fn memo_level(level: usize) -> usize {
    level.saturating_sub(1).min(3)
}

pub(crate) fn js_slice(units: &[u16], start: i64, end: i64) -> Vec<u16> {
    let len = units.len() as i64;
    let norm = |v: i64| -> i64 {
        if v < 0 {
            (len + v).max(0)
        } else {
            v.min(len)
        }
    };
    let s = norm(start);
    let e = norm(end);
    if s >= e {
        return Vec::new();
    }
    units[s as usize..e as usize].to_vec()
}

fn split_cells(row: &[u16], count: Option<usize>, r: &Rules) -> Vec<String> {
    // t = l.replace(findPipe, (m, i, o) => escaped ? "|" : " |")
    let mut t: Vec<u16> = Vec::with_capacity(row.len() + 8);
    for (i, &u) in row.iter().enumerate() {
        if u == b'|' as u16 {
            let mut a = i as i64 - 1;
            let mut esc = false;
            while a >= 0 && row[a as usize] == b'\\' as u16 {
                esc = !esc;
                a -= 1;
            }
            if esc {
                t.push(u);
            } else {
                t.push(b' ' as u16);
                t.push(u);
            }
        } else {
            t.push(u);
        }
    }
    let mut cells: Vec<Vec<u16>> = Vec::new();
    let mut cur: Vec<u16> = Vec::new();
    let mut i = 0usize;
    while i < t.len() {
        if t[i] == b' ' as u16 && t.get(i + 1) == Some(&(b'|' as u16)) {
            cells.push(std::mem::take(&mut cur));
            i += 2;
        } else {
            cur.push(t[i]);
            i += 1;
        }
    }
    cells.push(cur);
    // if(n[0].trim() || n.shift(), n.length>0 && !n.at(-1)?.trim() && n.pop(), e) ...
    if js_trim_units(&cells[0]).is_empty() && !cells.is_empty() {
        cells.remove(0);
    }
    if !cells.is_empty() && js_trim_units(cells.last().expect("exists")).is_empty() {
        cells.pop();
    }
    if let Some(cnt) = count {
        if cells.len() > cnt {
            cells.truncate(cnt);
        } else {
            while cells.len() < cnt {
                cells.push(Vec::new());
            }
        }
    }
    cells
        .into_iter()
        .map(|c| {
            // n[s] = n[s].trim().replace(slashPipe, "|")
            let trimmed = js_trim_units(&c);
            let unescaped = replace_global_str(&trimmed, &r.other_slash_pipe, &[b'|' as u16]);
            to_string_u(&unescaped)
        })
        .collect()
}

// ======================================================================
// Inline machinery
// ======================================================================

enum ImplResult {
    Tok(Token),
    False,
    Undefined,
}

impl Lexer {
    fn inline_tokens(&mut self, src: &[u16], out: &mut Vec<Token>) -> Result<(), String> {
        if self.inline_depth >= INLINE_DEPTH_LIMIT {
            return Err(INLINE_DEPTH_ERR.to_string());
        }
        self.inline_depth += 1;
        let r = self.inline_tokens_impl(src, out);
        self.inline_depth -= 1;
        r
    }

    fn inline_tokens_impl(&mut self, src: &[u16], out: &mut Vec<Token>) -> Result<(), String> {
        let r = rules();
        let mut masked: Vec<u16> = src.to_vec();
        if !self.links.is_empty() && src.contains(&(b'[' as u16)) {
            masked = self.mask_reflink(src)?;
        }
        masked = replace_global(&masked, &r.inline_any_punctuation, |m, _seg| {
            vec![b'+' as u16; m.end - m.index]
        });
        masked = replace_global(&masked, &r.inline_block_skip, |m, _seg| {
            let len = m.end - m.index;
            let mut v = vec![b'[' as u16];
            v.extend(std::iter::repeat(b'a' as u16).take(len.saturating_sub(2)));
            v.push(b']' as u16);
            v
        });
        let mut e: Vec<u16> = src.to_vec();
        let mut s_prev = false;
        let mut r_prev: Vec<u16> = Vec::new();
        let mut i_prev = usize::MAX;
        while !e.is_empty() {
            if e.len() < i_prev {
                i_prev = e.len();
            } else {
                return Err(infinite_loop_error(e[0]));
            }
            if !s_prev {
                r_prev = Vec::new();
            }
            s_prev = false;
            // 1) extensions inline (latex)
            if let Some(tok) = self.ext_inline_latex(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 2) escape
            if let Some(tok) = self.i_escape(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 3) tag (inline html)
            if let Some(tok) = self.i_tag(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 4) link
            if let Some(tok) = self.i_link(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            if let Some(tok) = self.i_reflink(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                let merged = tok.kind == "text"
                    && out
                        .last()
                        .map(|t| t.kind == "text")
                        .unwrap_or(false);
                if merged {
                    let o_raw = tok.raw.clone();
                    let o_text = tok.text.clone().unwrap_or_default();
                    let last = out.last_mut().expect("exists");
                    last.raw.push_str(&o_raw);
                    let prev = last.text.clone().unwrap_or_default();
                    last.text = Some(format!("{prev}{o_text}"));
                } else {
                    out.push(tok);
                }
                continue;
            }
            match self.i_em_strong(&e, &masked, &r_prev)? {
                ImplResult::Tok(tok) => {
                    let n = utf16_units(&tok.raw).len();
                    e = e[n..].to_vec();
                    out.push(tok);
                    continue;
                }
                ImplResult::False => {
                    // wrapper use() marked: c === false → base emStrong
                    if let ImplResult::Tok(tok) = self.base_em_strong(&e, &masked, &r_prev)? {
                        let n = utf16_units(&tok.raw).len();
                        e = e[n..].to_vec();
                        out.push(tok);
                        continue;
                    }
                }
                ImplResult::Undefined => {}
            }
            // 7) codespan
            if let Some(tok) = self.i_codespan(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 8) br
            if let Some(tok) = self.i_br(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 9) del (strict strikethrough — markdown.ts)
            if let Some(tok) = self.i_del_strict(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            // 10) autolink
            if let Some(tok) = self.i_autolink(&e)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                out.push(tok);
                continue;
            }
            if !self.state_in_link {
                if let Some(tok) = self.i_url(&e)? {
                    let n = utf16_units(&tok.raw).len();
                    e = e[n..].to_vec();
                    out.push(tok);
                    continue;
                }
            }
            let mut u_slice: &[u16] = &e;
            if e.len() > 0 {
                let u1 = &e[1..];
                let mut a_min = usize::MAX;
                for needle in [
                    &[0x24u16][..],        // "$"
                    &[0x5Cu16, 0x28u16],   // "\("
                    &[0x5Cu16, 0x5Bu16],   // "\["
                ] {
                    let idx = find_sub(u1, needle, 0);
                    if idx >= 0 {
                        a_min = a_min.min(idx as usize);
                    }
                }
                if a_min != usize::MAX {
                    // u = e.substring(0, a+1) — substring JS clamp.
                    u_slice = &e[..(a_min + 1).min(e.len())];
                }
            }
            if let Some(tok) = self.i_inline_text(u_slice)? {
                let n = utf16_units(&tok.raw).len();
                e = e[n..].to_vec();
                // o.raw.slice(-1) !== "_" && (r = o.raw.slice(-1))
                let raw_units = utf16_units(tok.raw.as_str());
                let last_unit = raw_units[raw_units.len() - 1];
                if last_unit != b'_' as u16 {
                    r_prev = vec![last_unit];
                }
                s_prev = true;
                let merged = out.last().map(|t| t.kind == "text").unwrap_or(false);
                if merged {
                    let o_raw = tok.raw.clone();
                    let o_text = tok.text.clone().unwrap_or_default();
                    let last = out.last_mut().expect("exists");
                    last.raw.push_str(&o_raw);
                    let prev = last.text.clone().unwrap_or_default();
                    last.text = Some(format!("{prev}{o_text}"));
                } else {
                    out.push(tok);
                }
                continue;
            }
            return Err(infinite_loop_error(e[0]));
        }
        Ok(())
    }

    fn mask_reflink(&self, src: &[u16]) -> Result<Vec<u16>, String> {
        let r = rules();
        let matches = exec_global(&r.inline_refl_search, src);
        if matches.is_empty() {
            return Ok(src.to_vec());
        }
        let mut out: Vec<u16> = Vec::with_capacity(src.len());
        let mut last = 0usize;
        for m in matches {
            out.extend_from_slice(&src[last..m.index]);
            let seg = &src[m.index..m.end];
            out.extend_from_slice(&self.reflink_mask_cb(seg, src)?);
            last = m.end;
        }
        out.extend_from_slice(&src[last..]);
        Ok(out)
    }

    fn reflink_mask_cb(&self, a: &[u16], _full: &[u16]) -> Result<Vec<u16>, String> {
        // p = a.lastIndexOf("[")
        let p = a.iter().rposition(|&u| u == b'[' as u16).unwrap_or(a.len());
        let key = &a[(p + 1).min(a.len())..a.len().saturating_sub(1)];
        let key_str = to_string_u(key);
        if !self.links.contains_key(&key_str) {
            return Ok(a.to_vec());
        }
        if p > 1 && a[0] != b'!' as u16 {
            let label = &a[1..p - 1];
            if self.link_in_text(label)? {
                let mut v: Vec<u16> = vec![b'[' as u16];
                v.extend_from_slice(&self.mask_reflink(label)?);
                v.push(b']' as u16);
                v.push(b'[' as u16);
                v.extend(std::iter::repeat(b'a' as u16).take(a.len().saturating_sub(p + 2)));
                v.push(b']' as u16);
                return Ok(v);
            }
        }
        let mut v: Vec<u16> = vec![b'[' as u16];
        v.extend(std::iter::repeat(b'a' as u16).take(a.len().saturating_sub(2)));
        v.push(b']' as u16);
        Ok(v)
    }

    /// `linkInText(e)` marked.
    fn link_in_text(&self, e: &[u16]) -> Result<bool, String> {
        let r = rules();
        if !e.contains(&(b'[' as u16)) {
            return Ok(false);
        }
        for m in exec_global(&r.inline_block_skip, e) {
            let seg = &e[m.index..m.end];
            if r.inline_link.test(seg) {
                let prev_is_bang = m.index > 0 && e[m.index - 1] == b'!' as u16;
                if !prev_is_bang {
                    return Ok(true);
                }
            }
        }
        for m in exec_global(&r.inline_refl_search, e) {
            let seg = &e[m.index..m.end];
            let p = seg.iter().rposition(|&u| u == b'[' as u16).unwrap_or(seg.len());
            let first_is_bang = seg[0] == b'!' as u16;
            let key = &seg[(p + 1).min(seg.len())..seg.len().saturating_sub(1)];
            let known = self.links.contains_key(&to_string_u(key));
            if !(first_is_bang || !known) {
                let deeper = p > 1 && self.link_in_text(&seg[1..p - 1])?;
                if !deeper {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

// ======================================================================
// Inline tokenizers
// ======================================================================

impl Lexer {
    fn i_escape(&self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.inline_escape.exec(e, 0) else {
            return Ok(None);
        };
        let mut tok = Token::new("escape", to_string_u(&e[..m.end]));
        tok.text = Some(to_string_u(m.group_text(e, 1).unwrap_or(&[])));
        Ok(Some(tok))
    }

    fn i_tag(&mut self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.inline_tag.exec(e, 0) else {
            return Ok(None);
        };
        let raw_units = e[..m.end].to_vec();
        if !self.state_in_link && r.other_start_a_tag.test(&raw_units) {
            self.state_in_link = true;
        } else if self.state_in_link && r.other_end_a_tag.test(&raw_units) {
            self.state_in_link = false;
        }
        if !self.state_in_raw_block && r.other_start_pre_script_tag.test(&raw_units) {
            self.state_in_raw_block = true;
        } else if self.state_in_raw_block && r.other_end_pre_script_tag.test(&raw_units) {
            self.state_in_raw_block = false;
        }
        let mut tok = Token::new("html", to_string_u(&raw_units));
        tok.in_link = Some(self.state_in_link);
        tok.in_raw_block = Some(self.state_in_raw_block);
        tok.block = Some(false);
        tok.text = Some(to_string_u(&raw_units));
        Ok(Some(tok))
    }

    /// `balanceParens` marked (fe) — `(l, "(", ")")`.
    fn balance_parens(l: &[u16]) -> i64 {
        if !l.contains(&(b')' as u16)) {
            return -1;
        }
        let mut depth: i64 = 0;
        let mut i = 0usize;
        while i < l.len() {
            let c = l[i];
            if c == b'\\' as u16 {
                i += 1;
            } else if c == b'(' as u16 {
                depth += 1;
            } else if c == b')' as u16 {
                depth -= 1;
                if depth < 0 {
                    return i as i64;
                }
            }
            i += 1;
        }
        if depth > 0 {
            -2
        } else {
            -1
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn output_link(
        &mut self,
        label: &[u16],
        href: String,
        title: Option<String>,
        raw: &[u16],
        starts_with_bang: bool,
    ) -> Result<Option<Token>, String> {
        let r = rules();
        // o = l[1].replace(outputLinkReplace, "$1")
        let o_units = replace_global(label, &r.other_output_link_replace, |m, seg| {
            m.group_text(seg, 1).unwrap_or(seg).to_vec()
        });
        self.state_in_link = true;
        let a_prev = self.state_link_emitted;
        let p_raw_block = self.state_in_raw_block;
        self.state_link_emitted = false;
        let mut c_tokens: Vec<Token> = Vec::new();
        self.inline_tokens(&o_units, &mut c_tokens)?;
        let h_emitted = self.state_link_emitted;
        self.state_link_emitted = a_prev;
        self.state_in_link = false;
        if !starts_with_bang {
            if h_emitted {
                self.state_in_raw_block = p_raw_block;
                return Ok(None);
            }
            self.state_link_emitted = true;
        }
        let mut tok = Token::new(
            if starts_with_bang { "image" } else { "link" },
            to_string_u(raw),
        );
        tok.href = Some(href);
        tok.title = Some(title);
        tok.text = Some(to_string_u(&o_units));
        tok.tokens = Some(c_tokens);
        Ok(Some(tok))
    }

    fn i_link(&mut self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.inline_link.exec(e, 0) else {
            return Ok(None);
        };
        let g1 = m.group_text(e, 1).unwrap_or(&[]).to_vec();
        let mut g2 = m.group_text(e, 2).unwrap_or(&[]).to_vec();
        let mut g0 = e[..m.end].to_vec();
        let mut g3: Vec<u16> = m.group_text(e, 3).unwrap_or(&[]).to_vec();
        let n_units = js_trim_units(&g2);
        if r.other_start_angle_bracket.test(&n_units) {
            if !r.other_end_angle_bracket.test(&n_units) {
                return Ok(None);
            }
            // i = $(n.slice(0,-1), "\\") — rtrim backslash
            let i_units = rstrip_char(&n_units[..n_units.len() - 1], b'\\' as u16);
            if (n_units.len().wrapping_sub(i_units.len())) % 2 == 0 {
                return Ok(None);
            }
        } else {
            let i = Self::balance_parens(&g2);
            if i == -2 {
                return Ok(None);
            }
            if i > -1 {
                let bang = g0[0] == b'!' as u16;
                let u = (if bang { 5 } else { 4 }) + g1.len() + i as usize;
                g2 = g2[..i as usize].to_vec();
                g0 = js_trim_units(&g0[..u.min(g0.len())]);
                g3 = Vec::new();
            }
        }
        let mut s_units = g2.clone();
        let r_title: Vec<u16> = if !g3.is_empty() {
            g3[1..g3.len().saturating_sub(1)].to_vec()
        } else {
            Vec::new()
        };
        s_units = js_trim_units(&s_units);
        if r.other_start_angle_bracket.test(&s_units) {
            // pedantic false → s = s.slice(1,-1)
            s_units = s_units[1..s_units.len().saturating_sub(1)].to_vec();
        }
        // href = s && s.replace(anyPunctuation, "$1"); title = r && r.replace(...) → ||null
        let href_units = replace_global(&s_units, &r.inline_any_punctuation, |m, seg| {
            m.group_text(seg, 1).unwrap_or(seg).to_vec()
        });
        let href = to_string_u(&href_units);
        let title: Option<String> = if !r_title.is_empty() {
            let cleaned = replace_global(&r_title, &r.inline_any_punctuation, |m, seg| {
                m.group_text(seg, 1).unwrap_or(seg).to_vec()
            });
            Some(to_string_u(&cleaned))
        } else {
            None // r === "" → e.title || null → null
        };
        self.output_link(&g1, href, title, &g0, g0[0] == b'!' as u16)
    }

    fn i_reflink(&mut self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let m = match r.inline_refl.exec(e, 0) {
            Some(m) => m,
            None => match r.inline_nolink.exec(e, 0) {
                Some(m) => m,
                None => return Ok(None),
            },
        };
        // s = (n[2] || n[1]).replace(multipleSpaceGlobal, " ")
        let g2 = m.group_text(e, 2).unwrap_or(&[]).to_vec();
        let g1 = m.group_text(e, 1).unwrap_or(&[]).to_vec();
        let s_units = if !g2.is_empty() { g2.clone() } else { g1.clone() };
        let s_clean = replace_global_str(
            &s_units,
            &r.other_multiple_space_global,
            utf16_units(" ").as_slice(),
        );
        let key = to_string_u(&s_clean).to_lowercase();
        match self.links.get(&key) {
            None => {
                // {type:"text", raw:i, text:i} — i = n[0].charAt(0)
                let i_units = vec![e[0]];
                let mut tok = Token::new("text", to_string_u(&i_units));
                tok.text = Some(to_string_u(&i_units));
                Ok(Some(tok))
            }
            Some((href, title)) => {
                let g0 = e[..m.end].to_vec();
                self.output_link(&g1, href.clone(), title.clone(), &g0, g0[0] == b'!' as u16)
            }
        }
    }

    fn i_codespan(&self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.inline_codespan.exec(e, 0) else {
            return Ok(None);
        };
        let g2 = m.group_text(e, 2).unwrap_or(&[]).to_vec();
        let mut n = replace_global_str(&g2, &r.other_new_line_char_global, &[b' ' as u16]);
        let has_non_space = r.other_non_space_char.test(&n);
        let starts_space = r.other_starting_space_char.test(&n);
        let ends_space = r.other_ending_space_char.test(&n);
        if has_non_space && starts_space && ends_space {
            n = n[1..n.len() - 1].to_vec();
        }
        let mut tok = Token::new("codespan", to_string_u(&e[..m.end]));
        tok.text = Some(to_string_u(&n));
        Ok(Some(tok))
    }

    fn i_br(&self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.inline_br.exec(e, 0) else {
            return Ok(None);
        };
        Ok(Some(Token::new("br", to_string_u(&e[..m.end]))))
    }

    fn i_del_strict(&mut self, e: &[u16]) -> Result<Option<Token>, String> {
        // StrictStrikethroughTokenizer.del (markdown.ts) — regex header file.
        let re = &markdown_regex().strict_strikethrough;
        let Some(m) = re.exec(e, 0) else {
            return Ok(None);
        };
        let text = m.group_text(e, 2).unwrap_or(&[]).to_vec();
        let mut tok = Token::new("del", to_string_u(&e[..m.end]));
        tok.text = Some(to_string_u(&text));
        let mut inner: Vec<Token> = Vec::new();
        self.inline_tokens(&text, &mut inner)?;
        tok.tokens = Some(inner);
        Ok(Some(tok))
    }

    fn i_autolink(&self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.inline_autolink.exec(e, 0) else {
            return Ok(None);
        };
        let g1 = m.group_text(e, 1).unwrap_or(&[]).to_vec();
        let is_email = m.group_text(e, 2).is_some();
        let n = to_string_u(&g1);
        let href = if is_email { format!("mailto:{n}") } else { n.clone() };
        let mut tok = Token::new("link", to_string_u(&e[..m.end]));
        tok.text = Some(n.clone());
        tok.href = Some(href);
        let mut text_tok = Token::new("text", n.clone());
        text_tok.text = Some(n);
        tok.tokens = Some(vec![text_tok]);
        Ok(Some(tok))
    }

    fn i_url(&self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.inline_url.exec(e, 0) else {
            return Ok(None);
        };
        let g0_full = e[..m.end].to_vec();
        let is_email = m.group_text(e, 2).is_some();
        let g1_www = m
            .group_text(e, 1)
            .map(|g| g.starts_with(&[b'w' as u16, b'w' as u16, b'w' as u16, b'.' as u16]))
            .unwrap_or(false);
        let (raw_units, text_units, href): (Vec<u16>, Vec<u16>, String) = if is_email {
            (g0_full.clone(), g0_full.clone(), format!("mailto:{}", to_string_u(&g0_full)))
        } else {
            // backpedal: do { r = t[0]; t[0] = _backpedal.exec(t[0])?.[0] ?? "" } while (r !== t[0])
            let mut cur = g0_full.clone();
            loop {
                let prev = cur.clone();
                cur = match r.inline_backpedal.exec(&cur, 0) {
                    Some(bm) => cur[bm.index..bm.end].to_vec(),
                    None => Vec::new(),
                };
                if prev == cur {
                    break;
                }
            }
            let href = if g1_www {
                format!("http://{}", to_string_u(&cur))
            } else {
                to_string_u(&cur)
            };
            (cur.clone(), cur, href)
        };
        let mut tok = Token::new("link", to_string_u(&raw_units));
        tok.text = Some(to_string_u(&text_units));
        tok.href = Some(href);
        let mut text_tok = Token::new("text", tok.text.clone().expect("text"));
        text_tok.text = tok.text.clone();
        tok.tokens = Some(vec![text_tok]);
        Ok(Some(tok))
    }

    fn i_inline_text(&self, e: &[u16]) -> Result<Option<Token>, String> {
        let r = rules();
        let Some(m) = r.inline_text.exec(e, 0) else {
            return Ok(None);
        };
        let mut tok = Token::new("text", to_string_u(&e[..m.end]));
        tok.text = Some(tok.raw.clone());
        tok.escaped = Some(self.state_in_raw_block);
        Ok(Some(tok))
    }
}

// ======================================================================
// LaTeX extensions (markdown.ts) — tokenizer block/inline + start
// ======================================================================

/// `isEscaped(source, index)` markdown.ts.
fn is_escaped_at(source: &[u16], index: usize) -> bool {
    let mut backslashes = 0usize;
    let mut position = index as i64 - 1;
    while position >= 0 && source[position as usize] == b'\\' as u16 {
        backslashes += 1;
        position -= 1;
    }
    backslashes % 2 == 1
}

/// `findClosingDelimiter(source, closing, start)` markdown.ts.
fn find_closing_delimiter(source: &[u16], closing: &[u16], start: usize) -> i64 {
    let mut index = find_sub(source, closing, start);
    while index >= 0 && is_escaped_at(source, index as usize) {
        index = find_sub(source, closing, index as usize + closing.len());
    }
    index
}

pub(crate) fn find_sub(hay: &[u16], needle: &[u16], from: usize) -> i64 {
    if needle.is_empty() || from > hay.len() || hay.len() < needle.len() {
        return -1;
    }
    let mut i = from;
    while i + needle.len() <= hay.len() {
        if &hay[i..i + needle.len()] == needle {
            return i as i64;
        }
        i += 1;
    }
    -1
}

/// `looksLikePendingDollarMath(source)` markdown.ts.
fn looks_like_pending_dollar_math(source: &[u16]) -> bool {
    markdown_regex().looks_like_pending_dollar.test(source)
}

fn starts_with_units(s: &[u16], prefix: &[u16]) -> bool {
    s.len() >= prefix.len() && &s[..prefix.len()] == prefix
}

/// `tokenizeInlineLatex(source)` markdown.ts — LatexToken | undefined.
fn tokenize_inline_latex(source: &[u16]) -> Option<Token> {
    let re = markdown_regex();
    const D2: &[u16] = &[0x24, 0x24]; // "$$"
    const D1: &[u16] = &[0x24]; // "$"
    const BP: &[u16] = &[0x5C, 0x28];
    const BE: &[u16] = &[0x5C, 0x29];
    const BB: &[u16] = &[0x5C, 0x5B];
    let (opening, closing): (&[u16], &[u16]) = if starts_with_units(source, D2) {
        (D2, D2)
    } else if starts_with_units(source, BP) {
        (BP, BE)
    } else if starts_with_units(source, BB) {
        (BB, BE)
    } else if starts_with_units(source, D1) && !re.dollar_ws.test(source) {
        (D1, D1)
    } else {
        return None;
    };
    let closing_index = find_closing_delimiter(source, closing, opening.len());
    if closing_index >= 0 && opening == D1 {
        let ci = closing_index as usize;
        let inner = &source[opening.len()..ci];
        let after = &source[(ci + closing.len()).min(source.len())..];
        let cond = re.ws_end.test(inner)
            || re.digit_start.test(after)
            || (re.uppercase_ident.test(inner) && re.ident_start.test(after))
            || inner.contains(&(b'`' as u16));
        if cond {
            return None;
        }
    }
    if closing_index < 0 {
        let pending_source = source[opening.len()..].to_vec();
        if opening[0] == b'\\' as u16 || looks_like_pending_dollar_math(&pending_source) {
            let mut tok = Token::new("latex", to_string_u(source));
            tok.text = Some(to_string_u(&pending_source));
            tok.pending = Some(true);
            return Some(tok);
        }
        return None;
    }
    let ci = closing_index as usize;
    let text = source[opening.len()..ci].to_vec();
    if text.is_empty() || text.contains(&(b'\n' as u16)) {
        return None;
    }
    let raw_end = ci + closing.len();
    let mut tok = Token::new("latex", to_string_u(&source[..raw_end]));
    tok.text = Some(to_string_u(&text));
    Some(tok)
}

fn contains_table_start(source: &[u16]) -> bool {
    let re = markdown_regex();
    let lines = split_units(source, b'\n' as u16);
    if lines.is_empty() {
        return false;
    }
    for index in 0..lines.len() - 1 {
        let delimiter_row = &lines[index + 1];
        let has_pipe = delimiter_row.contains(&(b'|' as u16)) || lines[index].contains(&(b'|' as u16));
        if has_pipe && re.table_delimiter_row.test(delimiter_row) {
            return true;
        }
    }
    false
}

/// `tokenizeBlockLatex(source)` markdown.ts.
fn tokenize_block_latex(source: &[u16]) -> Option<Token> {
    let re = markdown_regex();
    if let Some(dm) = re.block_dollar.exec(source, 0) {
        let g1 = dm.group_text(source, 1).unwrap_or(&[]).to_vec();
        if !g1.is_empty() && !contains_table_start(&g1) {
            let mut tok = Token::new("latexBlock", to_string_u(&source[..dm.end]));
            let trimmed = js_trim_units(&g1);
            tok.text = Some(to_string_u(&trimmed));
            return Some(tok);
        }
    }
    if let Some(bm) = re.block_bracket.exec(source, 0) {
        let g1 = bm.group_text(source, 1).unwrap_or(&[]).to_vec();
        if !g1.is_empty() && !contains_table_start(&g1) {
            let mut tok = Token::new("latexBlock", to_string_u(&source[..bm.end]));
            let trimmed = js_trim_units(&g1);
            tok.text = Some(to_string_u(&trimmed));
            return Some(tok);
        }
    }
    if let Some(pm) = re.pending_bracket.exec(source, 0) {
        let g1 = pm.group_text(source, 1).unwrap_or(&[]).to_vec();
        if !g1.is_empty() && !contains_table_start(&g1) {
            let mut tok = Token::new("latexBlock", to_string_u(&source[..pm.end]));
            tok.text = Some(to_string_u(&g1));
            tok.pending = Some(true);
            return Some(tok);
        }
    }
    if let Some(pm) = re.pending_dollar.exec(source, 0) {
        let g1 = pm.group_text(source, 1).unwrap_or(&[]).to_vec();
        if !g1.is_empty()
            && looks_like_pending_dollar_math(&g1)
            && !contains_table_start(&g1)
        {
            let mut tok = Token::new("latexBlock", to_string_u(&source[..pm.end]));
            tok.text = Some(to_string_u(&g1));
            tok.pending = Some(true);
            return Some(tok);
        }
    }
    None
}

impl Lexer {
    /// Extension latexBlock (level block) markdown.ts.
    fn ext_block_latex(&self, e: &[u16]) -> Result<Option<Token>, String> {
        Ok(tokenize_block_latex(e))
    }

    /// Extension latex (level inline) markdown.ts.
    fn ext_inline_latex(&self, e: &[u16]) -> Result<Option<Token>, String> {
        Ok(tokenize_inline_latex(e))
    }
}

// ======================================================================
// emStrong — marked-cjk-friendly 0.1.2 (vendor verbatim) + fallback base
// ======================================================================

fn is_punct_or_symbol_cp(cp: u32) -> bool {
    crate::unicode_props::is_punctuation(cp) || crate::unicode_props::is_symbol(cp)
}

fn punctuation_cjk_unit(unit: u16) -> bool {
    let cp = unit as u32;
    cp != b'*' as u32
        && cp != b'_' as u32
        && (is_js_ws_cp(cp) || is_punct_or_symbol_cp(cp) || is_cjk_friendly_cp(cp))
}

fn cjk_test_unit(unit: u16) -> bool {
    is_cjk_friendly_cp(unit as u32)
}

pub(crate) fn cp_at(units: &[u16], idx: usize) -> Option<(u32, usize)> {
    let u = *units.get(idx)? as u32;
    if (0xD800..=0xDBFF).contains(&u) {
        if let Some(&lo) = units.get(idx + 1) {
            if (0xDC00..=0xDFFF).contains(&(lo as u32)) {
                return Some((0x10000 + ((u - 0xD800) << 10) + (lo as u32 - 0xDC00), 2));
            }
        }
    }
    Some((u, 1))
}

fn is_prev_char_cjk(prev_char: &[u16], masked: &[u16], src: &[u16]) -> bool {
    let mut prev_is_cjk = match prev_char {
        [] => false,
        [u] => punctuation_cjk_unit(*u),
        _ => {
            punctuation_cjk_unit(prev_char[0])
        }
    };
    if !prev_is_cjk && !prev_char.is_empty() {
        let prev_idx = masked.len() as i64 - src.len() as i64;
        if prev_idx >= 1 {
            let mut idx = (prev_idx - 1) as usize;
            let mut code = masked[idx];
            if (65024..=65038).contains(&code) && idx >= 1 {
                idx -= 1;
                code = masked[idx];
            }
            if (code & 64512) == 56320 && idx >= 1 {
                if let Some((cp, _)) = cp_at(masked, idx - 1) {
                    if cp > 65535 {
                        prev_is_cjk = (917760..=917999).contains(&cp) || is_cjk_friendly_cp(cp);
                    }
                }
            } else {
                prev_is_cjk = cjk_test_unit(code);
            }
        }
    }
    prev_is_cjk
}

/// `isCjkAdjacentToDelimiter(rightMatch, clippedMaskedSrc)` plugin.
fn is_cjk_adjacent_to_delimiter(m: &MatchOut, seg: &[u16], clipped: &[u16]) -> bool {
    let has_1234 = m.group(1).is_some() || m.group(2).is_some() || m.group(3).is_some() || m.group(4).is_some();
    if !has_1234 {
        return false;
    }
    let char_before_cjk = match cp_at(seg, 0) {
        Some((cp, _)) => is_cjk_friendly_cp(cp),
        None => false,
    };
    let after_pos = m.end;
    let char_after_cjk = match cp_at(clipped, after_pos) {
        Some((cp, _)) => is_cjk_friendly_cp(cp),
        None => false,
    };
    char_before_cjk || char_after_cjk
}

pub(crate) fn cp_len(units: &[u16]) -> usize {
    let mut n = 0usize;
    let mut i = 0usize;
    while i < units.len() {
        match cp_at(units, i) {
            Some((_, w)) => {
                i += w;
            }
            None => {
                i += 1;
            }
        }
        n += 1;
    }
    n
}

fn rdelim_cjk(kind: &str) -> &'static Pattern {
    use std::sync::OnceLock;
    static AST_GFM: OnceLock<Pattern> = OnceLock::new();
    static UND: OnceLock<Pattern> = OnceLock::new();
    const CJK_CLASS: &str = "\\u1100-\\u11ff\\u20a9\\u2329-\\u232a\\u2630-\\u2637\\u268a-\\u268f\\u2e80-\\u2e99\\u2e9b-\\u2ef3\\u2f00-\\u2fd5\\u2ff0-\\u303e\\u3041-\\u3096\\u3099-\\u30ff\\u3105-\\u312f\\u3131-\\u318e\\u3190-\\u31e5\\u31ef-\\u321e\\u3220-\\u3247\\u3250-\\ua48c\\ua490-\\ua4c6\\ua960-\\ua97c\\uac00-\\ud7a3\\ud7b0-\\ud7c6\\ud7cb-\\ud7fb\\uf900-\\ufaff\\ufe10-\\ufe19\\ufe30-\\ufe52\\ufe54-\\ufe66\\ufe68-\\ufe6b\\uff01-\\uffbe\\uffc2-\\uffc7\\uffca-\\uffcf\\uffd2-\\uffd7\\uffda-\\uffdc\\uffe0-\\uffe6\\uffe8-\\uffee\\u{16fe0}-\\u{16fe4}\\u{16ff0}-\\u{16ff6}\\u{17000}-\\u{18cda}\\u{18cff}-\\u{18d20}\\u{18d80}-\\u{18df2}\\u{18e00}-\\u{19191}\\u{191a0}-\\u{191d2}\\u{1aff0}-\\u{1aff3}\\u{1aff5}-\\u{1affb}\\u{1affd}-\\u{1affe}\\u{1b000}-\\u{1b128}\\u{1b132}\\u{1b150}-\\u{1b152}\\u{1b155}\\u{1b164}-\\u{1b168}\\u{1b170}-\\u{1b2fb}\\u{1d300}-\\u{1d356}\\u{1d360}-\\u{1d376}\\u{1f1ae}\\u{1f200}\\u{1f202}\\u{1f210}-\\u{1f219}\\u{1f21b}-\\u{1f22e}\\u{1f230}-\\u{1f231}\\u{1f237}\\u{1f23b}\\u{1f240}-\\u{1f248}\\u{1f260}-\\u{1f265}\\u{1f7da}\\u{20000}-\\u{3fffd}";
    let build_ast = |punct: &str, punct_space: &str, not_punct_space: &str| {
        format!(
            "^[^_*]*?__[^_*]*?\\*[^_*]*?(?=__)|[^*]+(?=[^*])|(?!\\*){punct}(\\*+)(?=[\\s]|$)|{not_punct_space}(\\*+)(?!\\*)(?={punct_space}|$)|(?!\\*){punct_space}(\\*+)(?={not_punct_space})|[\\s](\\*+)(?!\\*)(?={punct})|(?!\\*){punct}(\\*+)(?!\\*)(?={punct})|{not_punct_space}(\\*+)(?={not_punct_space})"
        )
    };
    let build_und = |punct: &str, punct_space: &str, not_punct_space: &str| {
        format!(
            "^[^_*]*?\\*\\*[^_*]*?_[^_*]*?(?=\\*\\*)|[^_]+(?=[^_])|(?!_){punct}(_+)(?=[\\s]|$)|{not_punct_space}(_+)(?!_)(?={punct_space}|$)|(?!_){punct_space}(_+)(?={not_punct_space})|[\\s](_+)(?!_)(?={punct})|(?!_){punct}(_+)(?!_)(?={punct})"
        )
    };
    let punct_g = format!("(?!~)[\\p{{P}}\\p{{S}}{CJK_CLASS}]");
    let punct_space_g = format!("(?!~)[\\s\\p{{P}}\\p{{S}}{CJK_CLASS}]");
    let not_punct_space_g = format!("(?:[^\\s\\p{{P}}\\p{{S}}{CJK_CLASS}]|~)");
    let punct = format!("[\\p{{P}}\\p{{S}}{CJK_CLASS}]");
    let punct_space = format!("[\\s\\p{{P}}\\p{{S}}{CJK_CLASS}]");
    let not_punct_space = format!("[^\\s\\p{{P}}\\p{{S}}{CJK_CLASS}]");
    match kind {
        "ast" => AST_GFM.get_or_init(|| {
            Pattern::compile(&build_ast(&punct_g, &punct_space_g, &not_punct_space_g), "u")
                .expect("rdelim ast cjk gfm")
        }),
        "und" => UND.get_or_init(|| {
            Pattern::compile(&build_und(&punct, &punct_space, &not_punct_space), "u")
                .expect("rdelim und cjk")
        }),
        _ => unreachable!("rdelim kind"),
    }
}

impl Lexer {
    fn i_em_strong(
        &mut self,
        src: &[u16],
        masked: &[u16],
        prev_char: &[u16],
    ) -> Result<ImplResult, String> {
        let r = rules();
        let Some(m) = r.inline_em_strong_ldelim.exec(src, 0) else {
            return Ok(ImplResult::False); // cjk: return false → fallback base
        };
        let modern = true;
        let has_lead = m.group(1).is_some() || m.group(2).is_some() || m.group(3).is_some() || m.group(4).is_some();
        if modern && !has_lead {
            return Ok(ImplResult::Undefined);
        }
        // isEmStrongUnderscoreWordChar: modern ? Boolean(match[4]) : Boolean(match[3])
        let underscore_word_char = m.group(4).is_some();
        if underscore_word_char && !prev_char.is_empty() && r.other_unicode_alpha_numeric.test(prev_char)
        {
            return Ok(ImplResult::False); // fallback base
        }
        // nextChar = getEmStrongOpeningPunctuation: modern ? (m[1]||m[3]||"") : (m[1]||m[2]||"")
        let next_char: Vec<u16> = m
            .group_text(src, 1)
            .or_else(|| m.group_text(src, 3))
            .unwrap_or(&[])
            .to_vec();
        let prev_is_cjk = is_prev_char_cjk(prev_char, masked, src);
        let prev_punct = !prev_char.is_empty() && r.inline_punctuation.test(prev_char);
        let next_cjk = match cp_at(&next_char, 0) {
            Some((cp, _)) => is_cjk_friendly_cp(cp),
            None => false,
        };
        if next_char.is_empty() || prev_char.is_empty() || prev_punct || prev_is_cjk || next_cjk {
            let m0 = &src[..m.end];
            // lLength = [...match[0]].length - 1 (codepoint)
            let l_length = cp_len(m0) - 1;
            let mut delim_total: i64 = l_length as i64;
            let mut mid_delim_total: i64 = 0;
            // prevCharIsSameDelimiter = modern && prevChar === match[0][0]
            let prev_same = !prev_char.is_empty() && prev_char[0] == m0[0];
            // isGfm = emStrongRDelimAst.source.includes("(?!~)") — rules GFM → true
            let end_re = if m0[0] == b'*' as u16 {
                rdelim_cjk("ast")
            } else {
                rdelim_cjk("und")
            };
            let clip_start =
                (masked.len() as i64 + l_length as i64 - src.len() as i64).max(0) as usize;
            let clipped = &masked[clip_start..];
            let matches = exec_global(&end_re, clipped);
            for rm in &matches {
                let seg = &clipped[rm.index..rm.end];
                let rdelim = rm
                    .group(1)
                    .or_else(|| rm.group(2))
                    .or_else(|| rm.group(3))
                    .or_else(|| rm.group(4))
                    .or_else(|| rm.group(5))
                    .or_else(|| rm.group(6));
                let Some(rd) = rdelim else { continue };
                let rd_units = &clipped[rd.0..rd.1];
                let r_length = cp_len(rd_units);
                let is_cjk_adjacent = is_cjk_adjacent_to_delimiter(rm, seg, clipped);
                let is_left_only = rm.group(3).is_some() || rm.group(4).is_some();
                let is_both = rm.group(5).is_some() || rm.group(6).is_some();
                if is_left_only && !is_cjk_adjacent {
                    delim_total += r_length as i64;
                    continue;
                }
                if is_both || is_cjk_adjacent {
                    // JS: if(lLength%3 && !((lLength+rLength)%3)) — sum % 3 === 0.
                    if l_length % 3 != 0 && (l_length + r_length) % 3 == 0 {
                        mid_delim_total += r_length as i64;
                        continue;
                    }
                    if prev_same && is_both {
                        break;
                    }
                }
                delim_total -= r_length as i64;
                if delim_total > 0 {
                    continue;
                }
                let r_length_adj =
                    (r_length as i64 + delim_total + mid_delim_total).min(r_length as i64) as usize;
                let last_char_length = match cp_at(seg, 0) {
                    Some((cp, _)) => if cp > 65535 { 2 } else { 1 },
                    None => 1,
                };
                let raw_end = l_length + rm.index + last_char_length + r_length_adj;
                let raw = &src[..raw_end.min(src.len())];
                if l_length.min(r_length_adj) % 2 == 1 {
                    // em: raw.slice(1,-1)
                    let text = &raw[1..raw.len().saturating_sub(1)];
                    let mut tok = Token::new("em", to_string_u(raw));
                    tok.text = Some(to_string_u(text));
                    let mut inner: Vec<Token> = Vec::new();
                    self.inline_tokens(text, &mut inner)?;
                    tok.tokens = Some(inner);
                    return Ok(ImplResult::Tok(tok));
                }
                let text = &raw[2..raw.len().saturating_sub(2)];
                let mut tok = Token::new("strong", to_string_u(raw));
                tok.text = Some(to_string_u(text));
                let mut inner: Vec<Token> = Vec::new();
                self.inline_tokens(text, &mut inner)?;
                tok.tokens = Some(inner);
                return Ok(ImplResult::Tok(tok));
            }
            return Ok(ImplResult::Undefined);
        }
        Ok(ImplResult::Undefined)
    }
}

impl Lexer {
    fn base_em_strong(
        &mut self,
        e: &[u16],
        t_masked: &[u16],
        n_prev: &[u16],
    ) -> Result<ImplResult, String> {
        let r = rules();
        let Some(m) = r.inline_em_strong_ldelim.exec(e, 0) else {
            return Ok(ImplResult::Undefined);
        };
        let g1 = m.group(1).is_some();
        let g2 = m.group(2).is_some();
        let g3 = m.group(3).is_some();
        let g4 = m.group(4).is_some();
        if !(g1 || g2 || g3 || g4) {
            return Ok(ImplResult::Undefined);
        }
        if g4 && !n_prev.is_empty() && r.other_unicode_alpha_numeric.test(n_prev) {
            return Ok(ImplResult::Undefined);
        }
        if !(g1 || g3) || n_prev.is_empty() || r.inline_punctuation.test(n_prev) {
            let m0 = &e[..m.end];
            let i = cp_len(m0) - 1;
            let mut a: i64 = i as i64;
            let mut p: i64 = 0;
            let c = m0[0];
            let h = !n_prev.is_empty() && n_prev[0] == c;
            let d = if c == b'*' as u16 {
                &r.inline_em_strong_rdelim_ast
            } else {
                &r.inline_em_strong_rdelim_und
            };
            let clip_start =
                (t_masked.len() as i64 + i as i64 - e.len() as i64).max(0) as usize;
            let t = &t_masked[clip_start..];
            for rm in exec_global(d, t) {
                let seg = &t[rm.index..rm.end];
                let rd = rm
                    .group(1)
                    .or_else(|| rm.group(2))
                    .or_else(|| rm.group(3))
                    .or_else(|| rm.group(4))
                    .or_else(|| rm.group(5))
                    .or_else(|| rm.group(6));
                let Some(rd) = rd else { continue };
                let u = cp_len(&t[rd.0..rd.1]);
                if rm.group(3).is_some() || rm.group(4).is_some() {
                    a += u as i64;
                    continue;
                }
                if rm.group(5).is_some() || rm.group(6).is_some() {
                    // JS: if(i%3 && !((i+u)%3)) — sum % 3 === 0.
                    if i % 3 != 0 && (i + u) % 3 == 0 {
                        p += u as i64;
                        continue;
                    }
                    if h {
                        break;
                    }
                }
                a -= u as i64;
                if a > 0 {
                    continue;
                }
                let u_adj = (u as i64 + a + p).min(u as i64).max(0) as usize;
                let o_len = match cp_at(seg, 0) {
                    Some((cp, _)) => {
                        if cp > 65535 {
                            2
                        } else {
                            1
                        }
                    }
                    None => 1,
                };
                let g_end = i + rm.index + o_len + u_adj;
                let g = &e[..g_end.min(e.len())];
                if i.min(u_adj) % 2 == 1 {
                    let text = &g[1..g.len().saturating_sub(1)];
                    let mut tok = Token::new("em", to_string_u(g));
                    tok.text = Some(to_string_u(text));
                    let mut inner: Vec<Token> = Vec::new();
                    self.inline_tokens(text, &mut inner)?;
                    tok.tokens = Some(inner);
                    return Ok(ImplResult::Tok(tok));
                }
                let text = &g[2..g.len().saturating_sub(2)];
                let mut tok = Token::new("strong", to_string_u(g));
                tok.text = Some(to_string_u(text));
                let mut inner: Vec<Token> = Vec::new();
                self.inline_tokens(text, &mut inner)?;
                tok.tokens = Some(inner);
                return Ok(ImplResult::Tok(tok));
            }
        }
        Ok(ImplResult::Undefined)
    }
}

pub fn trim_partial_closing_fences(tokens: &mut [Token]) {
    let Some(token) = tokens.last_mut() else { return };
    match token.kind.as_str() {
        "list" => {
            let last_items = token.items.as_mut().expect("items");
            let inner = last_items.last_mut().and_then(|it| it.tokens.as_mut());
            match inner {
                Some(t) => trim_partial_closing_fences(t),
                None => {}
            }
            return;
        }
        "blockquote" => {
            if let Some(t) = token.tokens.as_mut() {
                trim_partial_closing_fences(t);
            }
            return;
        }
        "code" => {}
        _ => return,
    }
    let re = &markdown_regex().fence_marker;
    let raw_units = utf16_units(token.raw.as_str());
    let Some(mm) = re.exec(&raw_units, 0) else { return };
    let marker = mm.group_text(&raw_units, 1).unwrap_or(&[]).to_vec();
    // lastLine = token.raw.split("\n").pop()
    let lines = split_units(&raw_units, b'\n' as u16);
    let Some(last_line) = lines.last().cloned() else { return };
    if marker.is_empty() || last_line.is_empty() || last_line.len() >= marker.len() {
        return;
    }
    // lastLine !== marker[0].repeat(lastLine.length) → return
    let expected: Vec<u16> = std::iter::repeat(marker[0]).take(last_line.len()).collect();
    if last_line != expected {
        return;
    }
    // token.text = token.text.slice(0, -lastLine.length).replace(/\n$/, "")
    let text_units = utf16_units(token.text.as_ref().expect("code text").as_str());
    let cut = text_units.len().saturating_sub(last_line.len());
    let sliced = &text_units[..cut];
    let cleaned = if sliced.last() == Some(&(b'\n' as u16)) {
        sliced[..sliced.len() - 1].to_vec()
    } else {
        sliced.to_vec()
    };
    token.text = Some(to_string_u(&cleaned));
}

use serde_json::{json, Map, Value};

fn opt_str_json(v: &Option<String>) -> Value {
    match v {
        Some(s) => Value::String(s.clone()),
        None => Value::Null,
    }
}

fn js_num(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        Value::from(v as i64)
    } else {
        serde_json::Number::from_f64(v).map(Value::Number).unwrap_or(Value::Null)
    }
}

pub fn token_to_json(t: &Token) -> Value {
    let mut m = Map::new();
    m.insert("type".into(), json!(t.kind));
    m.insert("raw".into(), json!(t.raw));
    match t.kind.as_str() {
        "space" => {}
        "code" => {
            if let Some(lang) = &t.lang {
                m.insert("lang".into(), json!(lang));
            }
            if let Some(style) = &t.code_block_style {
                m.insert("codeBlockStyle".into(), json!(style));
            }
            m.insert("text".into(), opt_str_json(&t.text));
        }
        "heading" => {
            m.insert("depth".into(), js_num(t.depth.unwrap_or(0.0)));
            m.insert("text".into(), opt_str_json(&t.text));
            m.insert("tokens".into(), tokens_json(t.tokens.as_ref()));
        }
        "hr" => {}
        "blockquote" => {
            m.insert("tokens".into(), tokens_json(t.tokens.as_ref()));
            m.insert("text".into(), opt_str_json(&t.text));
        }
        "list" => {
            m.insert("ordered".into(), json!(t.ordered.unwrap_or(false)));
            match t.start {
                Some(ListStart::Num(n)) => {
                    m.insert("start".into(), js_num(n));
                }
                _ => {
                    m.insert("start".into(), json!(""));
                }
            }
            m.insert("loose".into(), json!(t.loose.unwrap_or(false)));
            let items: Vec<Value> = t
                .items
                .as_ref()
                .map(|v| v.iter().map(token_to_json).collect())
                .unwrap_or_default();
            m.insert("items".into(), Value::Array(items));
        }
        "list_item" => {
            if let Some(task) = t.task {
                m.insert("task".into(), json!(task));
            }
            if let Some(checked) = t.checked {
                m.insert("checked".into(), json!(checked));
            }
            m.insert("loose".into(), json!(t.loose.unwrap_or(false)));
            m.insert("text".into(), opt_str_json(&t.text));
            m.insert("tokens".into(), tokens_json(t.tokens.as_ref()));
        }
        "checkbox" => {
            m.insert("checked".into(), json!(t.checked.unwrap_or(false)));
        }
        "html" => {
            if let Some(in_link) = t.in_link {
                m.insert("inLink".into(), json!(in_link));
            }
            if let Some(in_raw) = t.in_raw_block {
                m.insert("inRawBlock".into(), json!(in_raw));
            }
            if let Some(b) = t.block {
                m.insert("block".into(), json!(b));
            }
            if let Some(pre) = t.pre {
                m.insert("pre".into(), json!(pre));
            }
            m.insert("text".into(), opt_str_json(&t.text));
        }
        "def" => {
            m.insert("tag".into(), opt_str_json(&t.tag));
            m.insert("href".into(), opt_str_json(&t.href));
            match &t.title {
                Some(Some(v)) => {
                    m.insert("title".into(), json!(v));
                }
                _ => {
                    m.insert("title".into(), Value::Null);
                }
            }
        }
        "table" => {
            let header: Vec<Value> = t
                .header
                .as_ref()
                .map(|v| v.iter().map(cell_to_json).collect())
                .unwrap_or_default();
            m.insert("header".into(), Value::Array(header));
            let align: Vec<Value> = t
                .align
                .as_ref()
                .map(|v| v.iter().map(|a| a.clone().map(Value::String).unwrap_or(Value::Null)).collect())
                .unwrap_or_default();
            m.insert("align".into(), Value::Array(align));
            let rows: Vec<Value> = t
                .rows
                .as_ref()
                .map(|rows| {
                    rows.iter()
                        .map(|row| Value::Array(row.iter().map(cell_to_json).collect()))
                        .collect()
                })
                .unwrap_or_default();
            m.insert("rows".into(), Value::Array(rows));
        }
        "paragraph" => {
            m.insert("text".into(), opt_str_json(&t.text));
            m.insert("tokens".into(), tokens_json(t.tokens.as_ref()));
        }
        "text" => {
            m.insert("text".into(), opt_str_json(&t.text));
            if let Some(escaped) = t.escaped {
                m.insert("escaped".into(), json!(escaped));
            }
            if let Some(toks) = &t.tokens {
                m.insert("tokens".into(), Value::Array(toks.iter().map(token_to_json).collect()));
            }
        }
        "escape" => {
            m.insert("text".into(), opt_str_json(&t.text));
        }
        "strong" | "em" | "del" => {
            m.insert("text".into(), opt_str_json(&t.text));
            m.insert("tokens".into(), tokens_json(t.tokens.as_ref()));
        }
        "codespan" => {
            m.insert("text".into(), opt_str_json(&t.text));
        }
        "br" => {}
        "link" | "image" => {
            m.insert("href".into(), opt_str_json(&t.href));
            match &t.title {
                Some(Some(v)) => {
                    m.insert("title".into(), json!(v));
                }
                _ => {
                    m.insert("title".into(), Value::Null);
                }
            }
            m.insert("text".into(), opt_str_json(&t.text));
            m.insert("tokens".into(), tokens_json(t.tokens.as_ref()));
        }
        "latex" | "latexBlock" => {
            m.insert("text".into(), opt_str_json(&t.text));
            if t.pending == Some(true) {
                m.insert("pending".into(), json!(true));
            }
        }
        _ => {
            if let Some(txt) = &t.text {
                m.insert("text".into(), json!(txt));
            }
        }
    }
    Value::Object(m)
}

fn cell_to_json(c: &TableCell) -> Value {
    let mut m = Map::new();
    m.insert("text".into(), json!(c.text));
    m.insert(
        "tokens".into(),
        Value::Array(c.tokens.iter().map(token_to_json).collect()),
    );
    m.insert("header".into(), json!(c.header));
    m.insert(
        "align".into(),
        c.align.clone().map(Value::String).unwrap_or(Value::Null),
    );
    Value::Object(m)
}

fn tokens_json(tokens: Option<&Vec<Token>>) -> Value {
    match tokens {
        Some(v) => Value::Array(v.iter().map(token_to_json).collect()),
        None => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline_of(src: &str) -> Vec<Token> {
        let tokens = lex(src).expect("lex");
        let para = tokens.iter().find(|t| t.kind == "paragraph").expect("paragraph");
        para.tokens.clone().expect("tokens")
    }

    fn kinds(tokens: &[Token]) -> Vec<&str> {
        tokens.iter().map(|t| t.kind.as_str()).collect()
    }

    #[test]
    fn em_strong_basic_and_nested() {
        let t = inline_of("a **bold *em*** b");
        assert_eq!(kinds(&t), vec!["text", "strong", "text"]);
        let strong = &t[1];
        assert_eq!(strong.raw, "**bold *em***");
        assert_eq!(strong.text.as_deref(), Some("bold *em*"));
        let inner = strong.tokens.as_ref().expect("tokens");
        assert_eq!(kinds(inner), vec!["text", "em"]);
    }

    #[test]
    fn em_strong_cjk_flanking() {
        let t = inline_of("日本語の**強調**テスト");
        assert_eq!(kinds(&t), vec!["text", "strong", "text"]);
        assert_eq!(t[1].text.as_deref(), Some("強調"));
        let t2 = inline_of("かっこ**いい**ね");
        assert_eq!(kinds(&t2), vec!["text", "strong", "text"]);
    }

    #[test]
    fn em_strong_multiple_of_three_rule() {
        let t = inline_of("abc***def***ghi");
        assert_eq!(kinds(&t), vec!["text", "em", "text"]);
        let em = &t[1];
        assert_eq!(em.raw, "***def***");
        assert_eq!(kinds(em.tokens.as_ref().expect("inner")), vec!["strong"]);
        let t2 = inline_of("日本語の**強調**テスト");
        assert_eq!(kinds(&t2), vec!["text", "strong", "text"]);
    }

    #[test]
    fn intraword_underscore_rejected() {
        let t = inline_of("a__b__c (intraword und)");
        assert_eq!(kinds(&t), vec!["text"]);
        let t2 = inline_of("a**b**c (intraword ast)");
        assert_eq!(kinds(&t2), vec!["text", "strong", "text"]);
    }

    #[test]
    fn strict_strikethrough_del() {
        let t = inline_of("abc~~strike~~def");
        assert_eq!(kinds(&t), vec!["text", "del", "text"]);
        assert_eq!(t[1].text.as_deref(), Some("strike"));
        let t2 = inline_of("~~ not ~~");
        assert_eq!(kinds(&t2), vec!["text"]);
        let t3 = inline_of("a~b~c");
        assert_eq!(kinds(&t3), vec!["text"]);
        let t4 = inline_of("~~**x**~~");
        assert_eq!(kinds(&t4), vec!["del"]);
        assert_eq!(kinds(t4[0].tokens.as_ref().expect("inner")), vec!["strong"]);
    }

    #[test]
    fn trim_partial_closing_fences_trims_partial() {
        let mut tokens = lex("```\ncode\n``").expect("lex");
        let raw_before = tokens
            .iter()
            .find(|t| t.kind == "code")
            .expect("code")
            .text
            .clone();
        assert_eq!(raw_before.as_deref(), Some("code\n``"));
        trim_partial_closing_fences(&mut tokens);
        let code = tokens.iter().find(|t| t.kind == "code").expect("code");
        assert_eq!(code.text.as_deref(), Some("code"));
        let mut tokens2 = lex("```\ncode\n```\n").expect("lex");
        trim_partial_closing_fences(&mut tokens2);
        let code2 = tokens2.iter().find(|t| t.kind == "code").expect("code");
        assert_eq!(code2.text.as_deref(), Some("code"));
    }

    #[test]
    fn list_item_indent_and_loose() {
        let tokens = lex("- a\n\n- b\n").expect("lex");
        let list = tokens.iter().find(|t| t.kind == "list").expect("list");
        assert_eq!(list.loose, Some(true));
        let tokens2 = lex("- a\n- b\n").expect("lex");
        let list2 = tokens2.iter().find(|t| t.kind == "list").expect("list");
        assert_eq!(list2.loose, Some(false));
    }

    #[test]
    fn table_align_and_split() {
        let tokens = lex("| a | b |\n|:-|--:|\n| 1 | 2 |\n").expect("lex");
        let table = tokens.iter().find(|t| t.kind == "table").expect("table");
        assert_eq!(
            table.align,
            Some(vec![Some("left".into()), Some("right".into())])
        );
    }

    #[test]
    fn latex_extension_tokens() {
        let t = inline_of("$x + y$ math");
        assert_eq!(kinds(&t), vec!["latex", "text"]);
        assert_eq!(t[0].raw, "$x + y$");
        let tokens = lex("$$\ndisplay\n$$\nafter\n").expect("lex");
        assert!(tokens.iter().any(|t| t.kind == "latexBlock"));
        // pending inline
        let t2 = inline_of("pending $x^2");
        assert_eq!(kinds(&t2), vec!["text", "latex"]);
        assert_eq!(t2[1].pending, Some(true));
        let tokens3 = lex("| a | b |\n|---|---|\n| 1 | 2 |\n").expect("lex");
        assert!(tokens3.iter().any(|t| t.kind == "table"));
    }

    #[test]
    fn def_reflink_pipeline() {
        let tokens = lex("[a]: /url \"T\"\n\nuse [a] and [miss]\n").expect("lex");
        assert!(tokens.iter().any(|t| t.kind == "def"));
        let para = tokens.iter().find(|t| t.kind == "paragraph").expect("para");
        let kinds_inner: Vec<&str> = kinds(para.tokens.as_ref().expect("tokens"));
        assert!(kinds_inner.contains(&"link"));
    }

    #[test]
    fn reflink_mask_length_preserving_em_survives() {
        let tokens = lex("[a]: /u\n\n*[[l](/m)][a][[c](/d)][a]*\n").expect("lex");
        let para = tokens.iter().find(|t| t.kind == "paragraph").expect("para");
        let inner = para.tokens.as_ref().expect("tokens");
        assert_eq!(kinds(inner), vec!["em"]);
        let em = &inner[0];
        assert_eq!(em.raw, "*[[l](/m)][a][[c](/d)][a]*");
        let em_inner = em.tokens.as_ref().expect("em tokens");
        assert_eq!(
            kinds(em_inner),
            vec!["text", "link", "text", "link", "text", "link", "text", "link"]
        );
        let tokens2 = lex("[a]: /u\n\nz *y[[l](/m)][a]q[[c](/d)][a]w* e\n").expect("lex");
        let para2 = tokens2.iter().find(|t| t.kind == "paragraph").expect("para");
        let inner2 = para2.tokens.as_ref().expect("tokens");
        assert_eq!(kinds(inner2), vec!["text", "em", "text"]);
        assert_eq!(inner2[1].raw, "*y[[l](/m)][a]q[[c](/d)][a]w*");
    }

    #[test]
    fn inline_depth_guard_fails_measured() {
        let mut lx = Lexer {
            tokens: Vec::new(),
            links: HashMap::new(),
            state_in_link: false,
            state_in_raw_block: false,
            state_link_emitted: false,
            state_top: true,
            inline_queue: Vec::new(),
            inline_depth: INLINE_DEPTH_LIMIT,
        };
        let src = utf16_units("*a*");
        let mut out = Vec::new();
        let err = lx
            .inline_tokens(&src, &mut out)
            .expect_err("guard must fail at limit");
        assert_eq!(err, "Maximum call stack size exceeded.");
        assert!(lex("a *b* c").is_ok());
        assert!(INLINE_DEPTH_LIMIT >= 5_753 && INLINE_DEPTH_LIMIT <= 6_002);
    }
}
