
// ===== BLOCK_GFM =====
pub const BLOCK_GFM__BLOCKQUOTE: (&str, &str) = ("^( {0,3}> ?(([^\\n]+(?:\\n(?! {0,3}((?:-[\\t ]*){3,}|(?:_[ \\t]*){3,}|(?:\\*[ \\t]*){3,})(?:\\n+|$)| {0,3}#{1,6}(?:\\s|$)| {0,3}>| {0,3}(?:`{3,}(?=[^`\\n]*(?:\\n|$))|~~~)[^\\n]*(?:\\n|$)| {0,3}(?:[*+-]|\\d{1,9}[.)])(?:[ \\t]|\\n|$)|<\\/?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\\n|\\/?>)|<(?:script|pre|style|textarea|!--)|[ \\t]+\\n)[^\\n]+)*)|[^\\n]*)(?:\\n|$))+", "");
pub const BLOCK_GFM__CODE: (&str, &str) = ("^((?: {4}| {0,3}\\t)[^\\n]+(?:\\n(?:[ \\t]*(?:\\n|$))*)?)+", "");
pub const BLOCK_GFM__DEF: (&str, &str) = ("^ {0,3}\\[((?!\\s*\\])(?:\\\\[\\s\\S]|[^\\[\\]\\\\])+)\\]: *(?:\\n[ \\t]*)?([^<\\s][^\\s]*|<.*?>)(?:(?: +(?:\\n[ \\t]*)?| *\\n[ \\t]*)((?:\"(?:\\\\\"?|[^\"\\\\])*\"|'[^'\\n]*(?:\\n[^'\\n]+)*\\n?'|\\([^()]*\\))))? *(?:\\n+|$)", "");
pub const BLOCK_GFM__FENCES: (&str, &str) = ("^ {0,3}(`{3,}(?=[^`\\n]*(?:\\n|$))|~{3,})([^\\n]*)(?:\\n|$)(?:|([\\s\\S]*?)(?:\\n|$))(?: {0,3}\\1[~`]* *(?=\\n|$)|$)", "");
pub const BLOCK_GFM__HEADING: (&str, &str) = ("^ {0,3}(#{1,6})(?=\\s|$)(.*)(?:\\n+|$)", "");
pub const BLOCK_GFM__HR: (&str, &str) = ("^ {0,3}((?:-[\\t ]*){3,}|(?:_[ \\t]*){3,}|(?:\\*[ \\t]*){3,})(?:\\n+|$)", "");
pub const BLOCK_GFM__HTML: (&str, &str) = ("^ {0,3}(?:<(script|pre|style|textarea)[\\s>][\\s\\S]*?(?:<\\/\\1>[^\\n]*\\n*|$)|<!--(?:-?>|[\\s\\S]*?(?:-->|$))[^\\n]*(\\n+|$)|<\\?[\\s\\S]*?(?:\\?>[^\\n]*\\n*|$)|<![A-Z][\\s\\S]*?(?:>[^\\n]*\\n*|$)|<!\\[CDATA\\[[\\s\\S]*?(?:\\]\\]>[^\\n]*\\n*|$)|<\\/?(address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\\n|\\/?>)[\\s\\S]*?(?:(?:\\n[ 	]*)+\\n|$)|<(?!script|pre|style|textarea)([a-z][\\w-]*)(?: +[a-zA-Z:_][\\w.:-]*(?: *= *\"[^\"\\n]*\"| *= *'[^'\\n]*'| *= *[^\\s\"'=<>`]+)?)*? *\\/?>(?=[ \\t]*(?:\\n|$))[\\s\\S]*?(?:(?:\\n[ 	]*)+\\n|$)|<\\/(?!script|pre|style|textarea)[a-z][\\w-]*\\s*>(?=[ \\t]*(?:\\n|$))[\\s\\S]*?(?:(?:\\n[ 	]*)+\\n|$))", "i");
pub const BLOCK_GFM__LHEADING: (&str, &str) = ("^(?! {0,3}(?:[*+-]|\\d{1,9}[.)]) |(?: {4}| {0,3}\\t)| {0,3}(?:`{3,}|~{3,})| {0,3}>| {0,3}#{1,6}(?:\\s|$)| {0,3}<[^\\n>]+>\\n| {0,3}\\|?(?:[:\\- ]*\\|)+[\\:\\- ]*\\n)((?:.|\\n(?!\\s*?\\n| {0,3}(?:[*+-]|\\d{1,9}[.)]) |(?: {4}| {0,3}\\t)| {0,3}(?:`{3,}|~{3,})| {0,3}>| {0,3}#{1,6}(?:\\s|$)| {0,3}<[^\\n>]+>\\n| {0,3}\\|?(?:[:\\- ]*\\|)+[\\:\\- ]*\\n))+?)\\n {0,3}(=+|-+) *(?:\\n+|$)", "");
pub const BLOCK_GFM__LIST: (&str, &str) = ("^( {0,3}(?:[*+-]|\\d{1,9}[.)]))([ \\t][^\\n]*?)?(?:\\n|$)", "");
pub const BLOCK_GFM__NEWLINE: (&str, &str) = ("^(?:[ \\t]*(?:\\n|$))+", "");
pub const BLOCK_GFM__PARAGRAPH: (&str, &str) = ("^([^\\n]+(?:\\n(?! {0,3}((?:-[\\t ]*){3,}|(?:_[ \\t]*){3,}|(?:\\*[ \\t]*){3,})(?:\\n+|$)| {0,3}#{1,6}(?:\\s|$)| {0,3}>| {0,3}(?:`{3,}(?=[^`\\n]*(?:\\n|$))|~~~)[^\\n]*(?:\\n|$)| {0,3}(?:[*+-]|1[.)])[ \\t]+[^ \\t\\n]|<\\/?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\\n|\\/?>)|<(?:script|pre|style|textarea|!--)| *([^\\n ].*)\\n {0,3}((?:\\| *)?:?-+:? *(?:\\| *:?-+:? *)*(?:\\| *)?)(?:\\n((?:(?! *\\n| {0,3}((?:-[\\t ]*){3,}|(?:_[ \\t]*){3,}|(?:\\*[ \\t]*){3,})(?:\\n+|$)| {0,3}#{1,6}(?:\\s|$)| {0,3}>|(?: {4}| {0,3}	)[^\\n]| {0,3}(?:`{3,}(?=[^`\\n]*(?:\\n|$))|~~~)[^\\n]*(?:\\n|$)| {0,3}(?:[*+-]|1[.)])[ \\t]|<\\/?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\\n|\\/?>)|<(?:script|pre|style|textarea|!--)).*(?:\\n|$))*)\\n*|$)|[ \\t]+\\n)[^\\n]+)*)", "");
pub const BLOCK_GFM__TABLE: (&str, &str) = ("^ *([^\\n ].*)\\n {0,3}((?:\\| *)?:?-+:? *(?:\\| *:?-+:? *)*(?:\\| *)?)(?:\\n((?:(?! *\\n| {0,3}((?:-[\\t ]*){3,}|(?:_[ \\t]*){3,}|(?:\\*[ \\t]*){3,})(?:\\n+|$)| {0,3}#{1,6}(?:\\s|$)| {0,3}>|(?: {4}| {0,3}	)[^\\n]| {0,3}(?:`{3,}(?=[^`\\n]*(?:\\n|$))|~~~)[^\\n]*(?:\\n|$)| {0,3}(?:[*+-]|1[.)])[ \\t]|<\\/?(?:address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul)(?: +|\\n|\\/?>)|<(?:script|pre|style|textarea|!--)).*(?:\\n|$))*)\\n*|$)", "");
pub const BLOCK_GFM__TEXT: (&str, &str) = ("^[^\\n]+", "");

// ===== INLINE_GFM =====
pub const INLINE_GFM___BACKPEDAL: (&str, &str) = ("(?:[^?!.,:;*_'\"~()&]+|\\([^)]*\\)|&(?![a-zA-Z0-9]+;$)|[?!.,:;*_'\"~)]+(?!$))+", "");
pub const INLINE_GFM__ANYPUNCTUATION: (&str, &str) = ("\\\\([\\p{P}\\p{S}])", "gu");
pub const INLINE_GFM__AUTOLINK: (&str, &str) = ("^<([a-zA-Z][a-zA-Z0-9+.-]{1,31}:[^\\s\\x00-\\x1f<>]*|[a-zA-Z0-9.!#$%&'*+/=?_`{|}~-]+(@)[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)+(?![-_]))>", "");
pub const INLINE_GFM__BLOCKSKIP: (&str, &str) = ("\\[(?:[^\\[\\]`]|(?<a>`+)[^`]+\\k<a>(?!`))*?\\]\\((?:\\\\[\\s\\S]|[^\\\\\\(\\)]|\\((?:\\\\[\\s\\S]|[^\\\\\\(\\)])*\\))*\\)|(?<!`)()(?<b>`+)[^`]+\\k<b>(?!`)|<(?! )[^<>]*?>", "g");
pub const INLINE_GFM__BR: (&str, &str) = ("^( {2,}|\\\\)\\n(?!\\s*$)", "");
pub const INLINE_GFM__CODE: (&str, &str) = ("^(`+)([^`]|[^`][\\s\\S]*?[^`])\\1(?!`)", "");
pub const INLINE_GFM__DEL: (&str, &str) = ("^(~~?)(?=[^\\s~])((?:\\\\[\\s\\S]|[^\\\\])*?(?:\\\\[\\s\\S]|[^\\s~\\\\]))\\1(?=[^~]|$)", "");
pub const INLINE_GFM__DELLDELIM: (&str, &str) = ("^~~?(?:((?!~)[\\p{P}\\p{S}])|[^\\s~])", "u");
pub const INLINE_GFM__DELRDELIM: (&str, &str) = ("^[^~]+(?=[^~])|(?!~)[\\p{P}\\p{S}](~~?)(?=[\\s]|$)|[^\\s\\p{P}\\p{S}](~~?)(?!~)(?=[\\s\\p{P}\\p{S}]|$)|(?!~)[\\s\\p{P}\\p{S}](~~?)(?=[^\\s\\p{P}\\p{S}])|[\\s](~~?)(?!~)(?=[\\p{P}\\p{S}])|(?!~)[\\p{P}\\p{S}](~~?)(?!~)(?=[\\p{P}\\p{S}])|[^\\s\\p{P}\\p{S}](~~?)(?=[^\\s\\p{P}\\p{S}])", "gu");
pub const INLINE_GFM__EMSTRONGLDELIM: (&str, &str) = ("^(?:\\*+(?:((?!\\*)(?!~)[\\p{P}\\p{S}])|([^\\s*]))?)|^_+(?:((?!_)(?!~)[\\p{P}\\p{S}])|([^\\s_]))?", "u");
pub const INLINE_GFM__EMSTRONGRDELIMAST: (&str, &str) = ("^[^_*]*?__[^_*]*?\\*[^_*]*?(?=__)|[^*]+(?=[^*])|(?!\\*)(?!~)[\\p{P}\\p{S}](\\*+)(?=[\\s]|$)|(?:[^\\s\\p{P}\\p{S}]|~)(\\*+)(?!\\*)(?=(?!~)[\\s\\p{P}\\p{S}]|$)|(?!\\*)(?!~)[\\s\\p{P}\\p{S}](\\*+)(?=(?:[^\\s\\p{P}\\p{S}]|~))|[\\s](\\*+)(?!\\*)(?=(?!~)[\\p{P}\\p{S}])|(?!\\*)(?!~)[\\p{P}\\p{S}](\\*+)(?!\\*)(?=(?!~)[\\p{P}\\p{S}])|(?:[^\\s\\p{P}\\p{S}]|~)(\\*+)(?=(?:[^\\s\\p{P}\\p{S}]|~))", "gu");
pub const INLINE_GFM__EMSTRONGRDELIMUND: (&str, &str) = ("^[^_*]*?\\*\\*[^_*]*?_[^_*]*?(?=\\*\\*)|[^_]+(?=[^_])|(?!_)[\\p{P}\\p{S}](_+)(?=[\\s]|$)|[^\\s\\p{P}\\p{S}](_+)(?!_)(?=[\\s\\p{P}\\p{S}]|$)|(?!_)[\\s\\p{P}\\p{S}](_+)(?=[^\\s\\p{P}\\p{S}])|[\\s](_+)(?!_)(?=[\\p{P}\\p{S}])|(?!_)[\\p{P}\\p{S}](_+)(?!_)(?=[\\p{P}\\p{S}])", "gu");
pub const INLINE_GFM__ESCAPE: (&str, &str) = ("^\\\\([!\"#$%&'()*+,\\-./:;<=>?@\\[\\]\\\\^_`{|}~])", "");
pub const INLINE_GFM__LINK: (&str, &str) = ("^!?\\[((?:\\[(?:\\\\[\\s\\S]|[^\\[\\]\\\\])*\\]|\\\\[\\s\\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\\])|[^\\[\\]\\\\`])*?)\\]\\(\\s*(<(?:\\\\.|[^\\n<>\\\\])+>|[^ \\t\\n\\x00-\\x1f]+|(?=\\)))(?:(?:[ \\t]+(?:\\n[ \\t]*)?|\\n[ \\t]*)(\"(?:\\\\\"?|[^\"\\\\])*\"|'(?:\\\\'?|[^'\\\\])*'|\\((?:\\\\\\)?|[^)\\\\])*\\)))?\\s*\\)", "");
pub const INLINE_GFM__NOLINK: (&str, &str) = ("^!?\\[((?!\\s*\\])(?:\\\\[\\s\\S]|[^\\[\\]\\\\])+)\\](?:\\[\\])?", "");
pub const INLINE_GFM__PUNCTUATION: (&str, &str) = ("^((?![*_])[\\s\\p{P}\\p{S}])", "u");
pub const INLINE_GFM__REFLINK: (&str, &str) = ("^!?\\[((?:\\[(?:\\\\[\\s\\S]|[^\\[\\]\\\\])*\\]|\\\\[\\s\\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\\])|[^\\[\\]\\\\`])*?)\\]\\[((?!\\s*\\])(?:\\\\[\\s\\S]|[^\\[\\]\\\\])+)\\]", "");
pub const INLINE_GFM__REFLINKSEARCH: (&str, &str) = ("!?\\[((?:\\[(?:\\\\[\\s\\S]|[^\\[\\]\\\\])*\\]|\\\\[\\s\\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\\])|[^\\[\\]\\\\`])*?)\\]\\[((?!\\s*\\])(?:\\\\[\\s\\S]|[^\\[\\]\\\\])+)\\]|!?\\[((?!\\s*\\])(?:\\\\[\\s\\S]|[^\\[\\]\\\\])+)\\](?:\\[\\])?(?!\\()", "g");
pub const INLINE_GFM__TAG: (&str, &str) = ("^<!--(?:-?>|[\\s\\S]*?-->)|^<\\/[a-zA-Z][\\w:-]*\\s*>|^<[a-zA-Z][\\w-]*(?:\\s+[a-zA-Z:_][\\w.:-]*(?:\\s*=\\s*\"[^\"]*\"|\\s*=\\s*'[^']*'|\\s*=\\s*[^\\s\"'=<>`]+)?)*?\\s*\\/?>|^<\\?[\\s\\S]*?\\?>|^<![a-zA-Z]+\\s[\\s\\S]*?>|^<!\\[CDATA\\[[\\s\\S]*?\\]\\]>", "");
pub const INLINE_GFM__TEXT: (&str, &str) = ("^(`+|~+|[^`~])(?:(?=[`~])|(?= {2,}\\n)|(?=[a-zA-Z0-9.!#$%&'*+\\/=?_`{\\|}~-]+@)|[\\s\\S]*?(?:(?=[\\\\<!\\[`*~_]|\\b_|[hH][tT][tT][pP][sS]?|[fF][tT][pP]:\\/\\/|www\\.|$)|[^ ](?= {2,}\\n)|[^a-zA-Z0-9.!#$%&'*+\\/=?_`{\\|}~-](?=[a-zA-Z0-9.!#$%&'*+\\/=?_`{\\|}~-]+@)))", "");
pub const INLINE_GFM__URL: (&str, &str) = ("^((?:[hH][tT][tT][pP][sS]?|[fF][tT][pP]):\\/\\/|www\\.)(?:[a-zA-Z0-9\\-]+\\.?)+[^\\s<]*|^[A-Za-z0-9._+-]+(@)[a-zA-Z0-9-_]+(?:\\.[a-zA-Z0-9-_]*[a-zA-Z0-9])+(?![-_])", "");

// ===== OTHER =====
pub const OTHER__CODEREMOVEINDENT: (&str, &str) = ("^(?: {1,4}| {0,3}\\t)", "gm");
pub const OTHER__OUTPUTLINKREPLACE: (&str, &str) = ("\\\\([\\[\\]])", "g");
pub const OTHER__INDENTCODECOMPENSATION: (&str, &str) = ("^(\\s+)(?:```)", "");
pub const OTHER__BEGINNINGSPACE: (&str, &str) = ("^\\s+", "");
pub const OTHER__ENDINGHASH: (&str, &str) = ("#$", "");
pub const OTHER__STARTINGSPACECHAR: (&str, &str) = ("^ ", "");
pub const OTHER__ENDINGSPACECHAR: (&str, &str) = (" $", "");
pub const OTHER__NONSPACECHAR: (&str, &str) = ("[^ ]", "");
pub const OTHER__NEWLINECHARGLOBAL: (&str, &str) = ("\\n", "g");
pub const OTHER__TABCHARGLOBAL: (&str, &str) = ("\\t", "g");
pub const OTHER__MULTIPLESPACEGLOBAL: (&str, &str) = ("\\s+", "g");
pub const OTHER__BLANKLINE: (&str, &str) = ("^[ \\t]*$", "");
pub const OTHER__DOUBLEBLANKLINE: (&str, &str) = ("\\n[ \\t]*\\n[ \\t]*$", "");
pub const OTHER__BLOCKQUOTESTART: (&str, &str) = ("^ {0,3}>", "");
pub const OTHER__BLOCKQUOTESETEXTREPLACE: (&str, &str) = ("\\n {0,3}((?:=+|-+) *)(?=\\n|$)", "g");
pub const OTHER__BLOCKQUOTESETEXTREPLACE2: (&str, &str) = ("^ {0,3}>[ \\t]?", "gm");
pub const OTHER__LISTREPLACENESTING: (&str, &str) = ("^ {1,4}(?=( {4})*[^ ])", "g");
pub const OTHER__LISTISTASK: (&str, &str) = ("^\\[[ xX]\\] +\\S", "");
pub const OTHER__LISTREPLACETASK: (&str, &str) = ("^\\[[ xX]\\] +", "");
pub const OTHER__LISTTASKCHECKBOX: (&str, &str) = ("\\[[ xX]\\]", "");
pub const OTHER__ANYLINE: (&str, &str) = ("\\n.*\\n", "");
pub const OTHER__HREFBRACKETS: (&str, &str) = ("^<(.*)>$", "");
pub const OTHER__TABLEDELIMITER: (&str, &str) = ("[:|]", "");
pub const OTHER__TABLEALIGNCHARS: (&str, &str) = ("^\\||\\| *$", "g");
pub const OTHER__TABLEROWBLANKLINE: (&str, &str) = ("\\n[ \\t]*$", "");
pub const OTHER__TABLEALIGNRIGHT: (&str, &str) = ("^ *-+: *$", "");
pub const OTHER__TABLEALIGNCENTER: (&str, &str) = ("^ *:-+: *$", "");
pub const OTHER__TABLEALIGNLEFT: (&str, &str) = ("^ *:-+ *$", "");
pub const OTHER__STARTATAG: (&str, &str) = ("^<a ", "i");
pub const OTHER__ENDATAG: (&str, &str) = ("^<\\/a>", "i");
pub const OTHER__STARTPRESCRIPTTAG: (&str, &str) = ("^<(pre|code|kbd|script)(\\s|>)", "i");
pub const OTHER__ENDPRESCRIPTTAG: (&str, &str) = ("^<\\/(pre|code|kbd|script)(\\s|>)", "i");
pub const OTHER__STARTANGLEBRACKET: (&str, &str) = ("^<", "");
pub const OTHER__ENDANGLEBRACKET: (&str, &str) = (">$", "");
pub const OTHER__PEDANTICHREFTITLE: (&str, &str) = ("^([^'\"]*[^\\s])\\s+(['\"])(.*)\\2", "");
pub const OTHER__UNICODEALPHANUMERIC: (&str, &str) = ("[\\p{L}\\p{N}]", "u");
pub const OTHER__ESCAPETEST: (&str, &str) = ("[&<>\"']", "");
pub const OTHER__ESCAPEREPLACE: (&str, &str) = ("[&<>\"']", "g");
pub const OTHER__ESCAPETESTNOENCODE: (&str, &str) = ("[<>\"']|&(?!(#\\d{1,7}|#[Xx][a-fA-F0-9]{1,6}|\\w+);)", "");
pub const OTHER__ESCAPEREPLACENOENCODE: (&str, &str) = ("[<>\"']|&(?!(#\\d{1,7}|#[Xx][a-fA-F0-9]{1,6}|\\w+);)", "g");
pub const OTHER__CARET: (&str, &str) = ("(^|[^\\[])\\^", "g");
pub const OTHER__PERCENTDECODE: (&str, &str) = ("%25", "g");
pub const OTHER__FINDPIPE: (&str, &str) = ("\\|", "g");
pub const OTHER__SPLITPIPE: (&str, &str) = (" \\|", "");
pub const OTHER__SLASHPIPE: (&str, &str) = ("\\\\\\|", "g");
pub const OTHER__CARRIAGERETURN: (&str, &str) = ("\\r\\n|\\r", "g");
pub const OTHER__SPACELINE: (&str, &str) = ("^ +$", "gm");
pub const OTHER__NOTSPACESTART: (&str, &str) = ("^\\S*", "");
pub const OTHER__ENDINGNEWLINE: (&str, &str) = ("\\n$", "");

// ===== DYN_LEVEL (memoizedRegex clamp(t-1,0,3)) =====
pub const DYN_LEVEL__NEXTBULLET: &[(&str, (&str, &str))] = &[
    ("0", ("^ {0,0}(?:[*+-]|\\d{1,9}[.)])((?:[ 	][^\\n]*)?(?:\\n|$))", "")),
    ("1", ("^ {0,0}(?:[*+-]|\\d{1,9}[.)])((?:[ 	][^\\n]*)?(?:\\n|$))", "")),
    ("2", ("^ {0,1}(?:[*+-]|\\d{1,9}[.)])((?:[ 	][^\\n]*)?(?:\\n|$))", "")),
    ("3", ("^ {0,2}(?:[*+-]|\\d{1,9}[.)])((?:[ 	][^\\n]*)?(?:\\n|$))", "")),
    ("4", ("^ {0,3}(?:[*+-]|\\d{1,9}[.)])((?:[ 	][^\\n]*)?(?:\\n|$))", "")),
    ("5", ("^ {0,3}(?:[*+-]|\\d{1,9}[.)])((?:[ 	][^\\n]*)?(?:\\n|$))", "")),
    ("9", ("^ {0,3}(?:[*+-]|\\d{1,9}[.)])((?:[ 	][^\\n]*)?(?:\\n|$))", "")),
];
pub const DYN_LEVEL__HR: &[(&str, (&str, &str))] = &[
    ("0", ("^ {0,0}((?:- *){3,}|(?:_ *){3,}|(?:\\* *){3,})(?:\\n+|$)", "")),
    ("1", ("^ {0,0}((?:- *){3,}|(?:_ *){3,}|(?:\\* *){3,})(?:\\n+|$)", "")),
    ("2", ("^ {0,1}((?:- *){3,}|(?:_ *){3,}|(?:\\* *){3,})(?:\\n+|$)", "")),
    ("3", ("^ {0,2}((?:- *){3,}|(?:_ *){3,}|(?:\\* *){3,})(?:\\n+|$)", "")),
    ("4", ("^ {0,3}((?:- *){3,}|(?:_ *){3,}|(?:\\* *){3,})(?:\\n+|$)", "")),
    ("5", ("^ {0,3}((?:- *){3,}|(?:_ *){3,}|(?:\\* *){3,})(?:\\n+|$)", "")),
    ("9", ("^ {0,3}((?:- *){3,}|(?:_ *){3,}|(?:\\* *){3,})(?:\\n+|$)", "")),
];
pub const DYN_LEVEL__FENCESBEGIN: &[(&str, (&str, &str))] = &[
    ("0", ("^ {0,0}(?:```|~~~)", "")),
    ("1", ("^ {0,0}(?:```|~~~)", "")),
    ("2", ("^ {0,1}(?:```|~~~)", "")),
    ("3", ("^ {0,2}(?:```|~~~)", "")),
    ("4", ("^ {0,3}(?:```|~~~)", "")),
    ("5", ("^ {0,3}(?:```|~~~)", "")),
    ("9", ("^ {0,3}(?:```|~~~)", "")),
];
pub const DYN_LEVEL__HEADINGBEGIN: &[(&str, (&str, &str))] = &[
    ("0", ("^ {0,0}#", "")),
    ("1", ("^ {0,0}#", "")),
    ("2", ("^ {0,1}#", "")),
    ("3", ("^ {0,2}#", "")),
    ("4", ("^ {0,3}#", "")),
    ("5", ("^ {0,3}#", "")),
    ("9", ("^ {0,3}#", "")),
];
pub const DYN_LEVEL__HTMLBEGIN: &[(&str, (&str, &str))] = &[
    ("0", ("^ {0,0}<(?:[a-z].*>|!--)", "i")),
    ("1", ("^ {0,0}<(?:[a-z].*>|!--)", "i")),
    ("2", ("^ {0,1}<(?:[a-z].*>|!--)", "i")),
    ("3", ("^ {0,2}<(?:[a-z].*>|!--)", "i")),
    ("4", ("^ {0,3}<(?:[a-z].*>|!--)", "i")),
    ("5", ("^ {0,3}<(?:[a-z].*>|!--)", "i")),
    ("9", ("^ {0,3}<(?:[a-z].*>|!--)", "i")),
];
pub const DYN_LEVEL__BLOCKQUOTEBEGIN: &[(&str, (&str, &str))] = &[
    ("0", ("^ {0,0}>", "")),
    ("1", ("^ {0,0}>", "")),
    ("2", ("^ {0,1}>", "")),
    ("3", ("^ {0,2}>", "")),
    ("4", ("^ {0,3}>", "")),
    ("5", ("^ {0,3}>", "")),
    ("9", ("^ {0,3}>", "")),
];
pub const DYN_LEVEL__LISTITEM: &[(&str, (&str, &str))] = &[
    ("0", ("^( {0,3}0)((?:[	 ][^\\n]*)?(?:\\n|$))", "")),
    ("1", ("^( {0,3}1)((?:[	 ][^\\n]*)?(?:\\n|$))", "")),
    ("2", ("^( {0,3}2)((?:[	 ][^\\n]*)?(?:\\n|$))", "")),
    ("3", ("^( {0,3}3)((?:[	 ][^\\n]*)?(?:\\n|$))", "")),
    ("4", ("^( {0,3}4)((?:[	 ][^\\n]*)?(?:\\n|$))", "")),
    ("5", ("^( {0,3}5)((?:[	 ][^\\n]*)?(?:\\n|$))", "")),
    ("9", ("^( {0,3}9)((?:[	 ][^\\n]*)?(?:\\n|$))", "")),
];
