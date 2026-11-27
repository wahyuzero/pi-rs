use crate::markdown_lexer::{cp_at, cp_len, find_sub, js_slice};
use crate::unicode_props::{is_letter, is_number};
use crate::utils::visible_width;
use js_semantics::{is_js_ws, utf16_to_string, utf16_units};

const SYMBOLS: &[(&str, &str)] = &[
	("alpha", "α"),
	("beta", "β"),
	("gamma", "γ"),
	("delta", "δ"),
	("epsilon", "ϵ"),
	("varepsilon", "ε"),
	("zeta", "ζ"),
	("eta", "η"),
	("theta", "θ"),
	("vartheta", "ϑ"),
	("iota", "ι"),
	("kappa", "κ"),
	("varkappa", "ϰ"),
	("lambda", "λ"),
	("mu", "μ"),
	("nu", "ν"),
	("xi", "ξ"),
	("pi", "π"),
	("varpi", "ϖ"),
	("rho", "ρ"),
	("varrho", "ϱ"),
	("sigma", "σ"),
	("varsigma", "ς"),
	("tau", "τ"),
	("upsilon", "υ"),
	("phi", "ϕ"),
	("varphi", "φ"),
	("chi", "χ"),
	("psi", "ψ"),
	("omega", "ω"),
	("Gamma", "Γ"),
	("Delta", "Δ"),
	("Theta", "Θ"),
	("Lambda", "Λ"),
	("Xi", "Ξ"),
	("Pi", "Π"),
	("Sigma", "Σ"),
	("Upsilon", "Υ"),
	("Phi", "Φ"),
	("Psi", "Ψ"),
	("Omega", "Ω"),
	("pm", "±"),
	("mp", "∓"),
	("times", "×"),
	("div", "÷"),
	("cdot", "·"),
	("ast", "∗"),
	("star", "⋆"),
	("circ", "∘"),
	("bullet", "•"),
	("oplus", "⊕"),
	("ominus", "⊖"),
	("otimes", "⊗"),
	("oslash", "⊘"),
	("odot", "⊙"),
	("bigcirc", "○"),
	("dagger", "†"),
	("ddagger", "‡"),
	("amalg", "⨿"),
	("uplus", "⊎"),
	("sqcap", "⊓"),
	("sqcup", "⊔"),
	("bowtie", "⋈"),
	("Join", "⋈"),
	("ltimes", "⋉"),
	("rtimes", "⋊"),
	("leftouterjoin", "⟕"),
	("rightouterjoin", "⟖"),
	("fullouterjoin", "⟗"),
	("triangleleft", "◁"),
	("triangleright", "▷"),
	("wr", "≀"),
	("cap", "∩"),
	("cup", "∪"),
	("bigcap", "⋂"),
	("bigcup", "⋃"),
	("bigwedge", "⋀"),
	("bigvee", "⋁"),
	("bigsqcup", "⨆"),
	("biguplus", "⨄"),
	("bigoplus", "⨁"),
	("bigotimes", "⨂"),
	("bigodot", "⨀"),
	("setminus", "∖"),
	("in", "∈"),
	("notin", "∉"),
	("ni", "∋"),
	("subset", "⊂"),
	("supset", "⊃"),
	("subseteq", "⊆"),
	("supseteq", "⊇"),
	("sqsubset", "⊏"),
	("sqsupset", "⊐"),
	("sqsubseteq", "⊑"),
	("sqsupseteq", "⊒"),
	("prec", "≺"),
	("preceq", "≼"),
	("succ", "≻"),
	("succeq", "≽"),
	("ll", "≪"),
	("gg", "≫"),
	("le", "≤"),
	("leq", "≤"),
	("leqslant", "≤"),
	("ge", "≥"),
	("geq", "≥"),
	("geqslant", "≥"),
	("ne", "≠"),
	("neq", "≠"),
	("equiv", "≡"),
	("approx", "≈"),
	("sim", "∼"),
	("simeq", "≃"),
	("cong", "≅"),
	("asymp", "≍"),
	("doteq", "≐"),
	("propto", "∝"),
	("parallel", "∥"),
	("perp", "⊥"),
	("mid", "∣"),
	("vdash", "⊢"),
	("dashv", "⊣"),
	("models", "⊨"),
	("Vdash", "⊩"),
	("Vvdash", "⊪"),
	("nvdash", "⊬"),
	("nvDash", "⊭"),
	("forall", "∀"),
	("exists", "∃"),
	("nexists", "∄"),
	("neg", "¬"),
	("land", "∧"),
	("wedge", "∧"),
	("lor", "∨"),
	("vee", "∨"),
	("to", "→"),
	("rightarrow", "→"),
	("longrightarrow", "→"),
	("leftarrow", "←"),
	("longleftarrow", "←"),
	("gets", "←"),
	("leftrightarrow", "↔"),
	("longleftrightarrow", "↔"),
	("hookleftarrow", "↩"),
	("hookrightarrow", "↪"),
	("twoheadleftarrow", "↞"),
	("twoheadrightarrow", "↠"),
	("leftharpoonup", "↼"),
	("leftharpoondown", "↽"),
	("rightharpoonup", "⇀"),
	("rightharpoondown", "⇁"),
	("rightleftharpoons", "⇌"),
	("leftrightharpoons", "⇋"),
	("nearrow", "↗"),
	("searrow", "↘"),
	("swarrow", "↙"),
	("nwarrow", "↖"),
	("rightsquigarrow", "⇝"),
	("leadsto", "⇝"),
	("Rightarrow", "⇒"),
	("Longrightarrow", "⇒"),
	("Leftarrow", "⇐"),
	("Longleftarrow", "⇐"),
	("Leftrightarrow", "⇔"),
	("Longleftrightarrow", "⇔"),
	("implies", "⇒"),
	("iff", "⇔"),
	("mapsto", "↦"),
	("longmapsto", "↦"),
	("uparrow", "↑"),
	("downarrow", "↓"),
	("partial", "∂"),
	("nabla", "∇"),
	("int", "∫"),
	("iint", "∬"),
	("iiint", "∭"),
	("oint", "∮"),
	("sum", "∑"),
	("prod", "∏"),
	("coprod", "∐"),
	("infty", "∞"),
	("emptyset", "∅"),
	("varnothing", "∅"),
	("angle", "∠"),
	("therefore", "∴"),
	("because", "∵"),
	("aleph", "ℵ"),
	("beth", "ℶ"),
	("gimel", "ℷ"),
	("daleth", "ℸ"),
	("top", "⊤"),
	("bot", "⊥"),
	("triangle", "△"),
	("square", "□"),
	("lozenge", "◊"),
	("checkmark", "✓"),
	("complement", "∁"),
	("wp", "℘"),
	("prime", "′"),
	("ldots", "…"),
	("dots", "…"),
	("cdots", "⋯"),
	("vdots", "⋮"),
	("ddots", "⋱"),
	("ell", "ℓ"),
	("hbar", "ℏ"),
	("Im", "ℑ"),
	("Re", "ℜ"),
	("langle", "⟨"),
	("rangle", "⟩"),
	("vert", "|"),
	("lvert", "|"),
	("rvert", "|"),
	("Vert", "‖"),
	("lVert", "‖"),
	("rVert", "‖"),
	("lbrace", "{"),
	("rbrace", "}"),
	("backslash", "\\"),
	("lfloor", "⌊"),
	("rfloor", "⌋"),
	("lceil", "⌈"),
	("rceil", "⌉"),
	("colon", ":"),
];

const NAMED_OPERATORS: &[&str] = &[
	"arccos", "arcsin", "arctan", "arg", "cos", "cosh", "cot", "coth", "csc", "deg", "det",
	"dim", "exp", "gcd", "hom", "inf", "ker", "lg", "lim", "liminf", "limsup", "ln", "log",
	"max", "min", "Pr", "sec", "sin", "sinh", "sup", "tan", "tanh",
];

const LIMIT_OPERATORS: &[&str] = &[
	"argmax", "argmin", "inf", "injlim", "lim", "liminf", "limsup", "max", "min", "projlim",
	"sup",
];

const DISPLAY_LIMIT_SYMBOLS: &[&str] = &[
	"bigcap", "bigcup", "bigodot", "bigoplus", "bigotimes", "bigsqcup", "biguplus", "bigvee",
	"bigwedge", "coprod", "int", "iint", "iiint", "oint", "prod", "sum",
];

const RELATION_COMMANDS: &[&str] = &[
	"Leftarrow", "Leftrightarrow", "Longleftarrow", "Longleftrightarrow", "Longrightarrow",
	"Rightarrow", "Join", "Vdash", "Vvdash", "approx", "asymp", "bowtie", "cong", "dashv",
	"fullouterjoin", "doteq", "downarrow", "equiv", "ge", "geq", "geqslant", "gets", "gg",
	"hookleftarrow", "hookrightarrow", "iff", "implies", "in", "leadsto", "le", "leftarrow",
	"leftharpoondown", "leftharpoonup", "leftrightarrow", "leftrightharpoons",
	"leftouterjoin", "leq", "leqslant", "ll", "longleftarrow", "longleftrightarrow",
	"longmapsto", "longrightarrow", "ltimes", "mapsto", "mid", "models", "ne", "nearrow",
	"neq", "ni", "notin", "nvdash", "nvDash", "nwarrow", "parallel", "perp", "prec",
	"preceq", "propto", "rightharpoondown", "rightharpoonup", "rightleftharpoons",
	"rightouterjoin", "rightarrow", "rightsquigarrow", "rtimes", "searrow", "sim", "simeq",
	"sqsubset", "sqsubseteq", "sqsupset", "sqsupseteq", "subset", "subseteq", "succ",
	"succeq", "supset", "supseteq", "swarrow", "to", "triangleleft", "triangleright",
	"twoheadleftarrow", "twoheadrightarrow", "uparrow", "vdash",
];

const NEGATED_SYMBOLS: &[(&str, &str)] = &[
	("<", "≮"),
	(">", "≯"),
	("=", "≠"),
	("∈", "∉"),
	("∋", "∌"),
	("∣", "∤"),
	("∥", "∦"),
	("∼", "≁"),
	("≃", "≄"),
	("≅", "≇"),
	("≈", "≉"),
	("≡", "≢"),
	("≤", "≰"),
	("≥", "≱"),
	("≺", "⊀"),
	("≻", "⊁"),
	("⊂", "⊄"),
	("⊃", "⊅"),
	("⊆", "⊈"),
	("⊇", "⊉"),
	("⊢", "⊬"),
	("⊨", "⊭"),
	("↔", "↮"),
	("←", "↚"),
	("→", "↛"),
	("⇒", "⇏"),
	("⇐", "⇍"),
	("⇔", "⇎"),
	("≼", "⋠"),
	("≽", "⋡"),
];

fn blackboard(c: char) -> Option<&'static str> {
	match c {
		'C' => Some("ℂ"),
		'H' => Some("ℍ"),
		'N' => Some("ℕ"),
		'P' => Some("ℙ"),
		'Q' => Some("ℚ"),
		'R' => Some("ℝ"),
		'Z' => Some("ℤ"),
		_ => None,
	}
}

fn superscript(c: char) -> Option<&'static str> {
	match c {
		'0' => Some("⁰"),
		'1' => Some("¹"),
		'2' => Some("²"),
		'3' => Some("³"),
		'4' => Some("⁴"),
		'5' => Some("⁵"),
		'6' => Some("⁶"),
		'7' => Some("⁷"),
		'8' => Some("⁸"),
		'9' => Some("⁹"),
		'+' => Some("⁺"),
		'-' => Some("⁻"),
		'=' => Some("⁼"),
		'(' => Some("⁽"),
		')' => Some("⁾"),
		'a' => Some("ᵃ"),
		'b' => Some("ᵇ"),
		'c' => Some("ᶜ"),
		'd' => Some("ᵈ"),
		'e' => Some("ᵉ"),
		'f' => Some("ᶠ"),
		'g' => Some("ᵍ"),
		'h' => Some("ʰ"),
		'i' => Some("ⁱ"),
		'j' => Some("ʲ"),
		'k' => Some("ᵏ"),
		'l' => Some("ˡ"),
		'm' => Some("ᵐ"),
		'n' => Some("ⁿ"),
		'o' => Some("ᵒ"),
		'p' => Some("ᵖ"),
		'r' => Some("ʳ"),
		's' => Some("ˢ"),
		't' => Some("ᵗ"),
		'u' => Some("ᵘ"),
		'v' => Some("ᵛ"),
		'w' => Some("ʷ"),
		'x' => Some("ˣ"),
		'y' => Some("ʸ"),
		'z' => Some("ᶻ"),
		_ => None,
	}
}

fn subscript(c: char) -> Option<&'static str> {
	match c {
		'0' => Some("₀"),
		'1' => Some("₁"),
		'2' => Some("₂"),
		'3' => Some("₃"),
		'4' => Some("₄"),
		'5' => Some("₅"),
		'6' => Some("₆"),
		'7' => Some("₇"),
		'8' => Some("₈"),
		'9' => Some("₉"),
		'+' => Some("₊"),
		'-' => Some("₋"),
		'=' => Some("₌"),
		'(' => Some("₍"),
		')' => Some("₎"),
		'a' => Some("ₐ"),
		'e' => Some("ₑ"),
		'h' => Some("ₕ"),
		'i' => Some("ᵢ"),
		'j' => Some("ⱼ"),
		'k' => Some("ₖ"),
		'l' => Some("ₗ"),
		'm' => Some("ₘ"),
		'n' => Some("ₙ"),
		'o' => Some("ₒ"),
		'p' => Some("ₚ"),
		'r' => Some("ᵣ"),
		's' => Some("ₛ"),
		't' => Some("ₜ"),
		'u' => Some("ᵤ"),
		'v' => Some("ᵥ"),
		'x' => Some("ₓ"),
		_ => None,
	}
}

const SPACING_COMMANDS: &[&str] = &[
	",", ":", ";", " ", ">", "enspace", "enskip", "medspace", "quad", "qquad", "thickspace",
	"thinspace",
];
const NEGATIVE_SPACING_COMMANDS: &[&str] = &["!", "negmedspace", "negthickspace", "negthinspace"];
const NEGATIVE_SPACE: u16 = 0x0000;
const FONT_SWITCH_COMMANDS: &[&str] = &["bf", "cal", "it", "rm", "sf", "sl", "tt"];
const IGNORED_COMMANDS: &[&str] = &[
	"displaystyle", "limits", "nolimits", "scriptstyle", "scriptscriptstyle", "textstyle",
];
const SIZE_COMMANDS: &[&str] = &[
	"big", "Big", "bigg", "Bigg", "bigl", "Bigl", "biggl", "Biggl", "bigr", "Bigr", "biggr",
	"Biggr",
];
const PLAIN_WRAPPERS: &[&str] = &[
	"emph", "mathcal", "mathbf", "mathfrak", "mathit", "mathrm", "mathnormal", "mathscr",
	"mathsf", "mathtt", "mathup", "mbox", "overbrace", "pmb", "smash", "substack", "text",
	"textbf", "textit", "textmd", "textnormal", "textrm", "textsc", "textsf", "textsl",
	"texttt", "textup", "underbrace", "bm", "boldsymbol",
];

const ACCENTS: &[(&str, &str)] = &[
	("acute", "\u{0301}"),
	("bar", "\u{0305}"),
	("breve", "\u{0306}"),
	("check", "\u{030c}"),
	("ddot", "\u{0308}"),
	("dot", "\u{0307}"),
	("grave", "\u{0300}"),
	("hat", "\u{0302}"),
	("mathring", "\u{030a}"),
	("overleftarrow", "\u{20d6}"),
	("overleftrightarrow", "\u{20e1}"),
	("overline", "\u{0305}"),
	("overrightarrow", "\u{20d7}"),
	("tilde", "\u{0303}"),
	("underline", "\u{0332}"),
	("vec", "\u{20d7}"),
	("widehat", "\u{0302}"),
	("widetilde", "\u{0303}"),
];

const LAYOUT_MARKER_START_UNITS: &[u16] = &[0xDB80, 0xDC00]; // U+F0000
const LAYOUT_MARKER_END_UNITS: &[u16] = &[0xDB80, 0xDC01]; // U+F0001
const PROTECTED_SPACE_UNITS: &[u16] = &[0xDB80, 0xDC02]; // U+F0002
const NAMED_OPERATOR_START_UNITS: &[u16] = &[0xDB80, 0xDC04]; // U+F0004
const NAMED_OPERATOR_END_UNITS: &[u16] = &[0xDB80, 0xDC05]; // U+F0005

fn unit_is_js_ws(u: u16) -> bool {
	match char::from_u32(u as u32) {
		Some(c) => is_js_ws(c),
		None => false,
	}
}

fn is_space_or_tab(u: u16) -> bool {
	u == 0x20 || u == 0x09
}

fn u_is_ascii_alpha(u: u16) -> bool {
	(0x41..=0x5A).contains(&u) || (0x61..=0x7A).contains(&u)
}

fn u_is_ascii_digit(u: u16) -> bool {
	(0x30..=0x39).contains(&u)
}

fn u_is_ascii_word(u: u16) -> bool {
	u_is_ascii_alpha(u) || u_is_ascii_digit(u) || u == b'_' as u16
}

fn u_to_ascii_lower(u: u16) -> u16 {
	if (0x41..=0x5A).contains(&u) { u + 32 } else { u }
}

fn starts_with(units: &[u16], needle: &[u16], at: usize) -> bool {
	units.len() >= at + needle.len() && &units[at..at + needle.len()] == needle
}

fn push_units(out: &mut Vec<u16>, units: &[u16]) {
	out.extend_from_slice(units);
}

fn push_str(out: &mut Vec<u16>, s: &str) {
	out.extend(s.encode_utf16());
}

fn units_of(s: &str) -> Vec<u16> {
	s.encode_utf16().collect()
}

fn units_eq_ascii(units: &[u16], s: &str) -> bool {
	units.len() == s.len() && units.iter().zip(s.bytes()).all(|(u, b)| *u == b as u16)
}

fn is_letter_cp(cp: u32) -> bool {
	is_letter(cp)
}

/// `\p{N}` per codepoint.
fn is_number_cp(cp: u32) -> bool {
	is_number(cp)
}

fn is_letter_number_dot_run(units: &[u16]) -> bool {
	if units.is_empty() {
		return false;
	}
	let mut i = 0usize;
	while i < units.len() {
		match cp_at(units, i) {
			Some((cp, w)) => {
				if !(is_letter_cp(cp) || is_number_cp(cp) || cp == 0x2E) {
					return false;
				}
				i += w;
			}
			None => return false,
		}
	}
	true
}

/// `/^[\p{N}.]+$/u`.
fn is_number_dot_run(units: &[u16]) -> bool {
	if units.is_empty() {
		return false;
	}
	let mut i = 0usize;
	while i < units.len() {
		match cp_at(units, i) {
			Some((cp, w)) => {
				if !(is_number_cp(cp) || cp == 0x2E) {
					return false;
				}
				i += w;
			}
			None => return false,
		}
	}
	true
}

fn is_ascii_letters(units: &[u16]) -> bool {
	!units.is_empty() && units.iter().all(|&u| u_is_ascii_alpha(u))
}

fn starts_with_ws(units: &[u16]) -> bool {
	units.first().copied().map(unit_is_js_ws).unwrap_or(false)
}

fn ends_with_ws(units: &[u16]) -> bool {
	units.last().copied().map(unit_is_js_ws).unwrap_or(false)
}

fn contains_marker_start(units: &[u16]) -> bool {
	find_sub(units, LAYOUT_MARKER_START_UNITS, 0) >= 0
}

fn has_upper_or_star(units: &[u16]) -> bool {
	units
		.iter()
		.any(|&u| (0x41..=0x5A).contains(&u) || u == 0x2A || u == 0x2217)
}

fn collapse_space_tab(units: &[u16]) -> Vec<u16> {
	let mut out = Vec::with_capacity(units.len());
	let mut i = 0usize;
	while i < units.len() {
		if is_space_or_tab(units[i]) {
			out.push(0x20);
			while i < units.len() && is_space_or_tab(units[i]) {
				i += 1;
			}
		} else {
			out.push(units[i]);
			i += 1;
		}
	}
	out
}

fn compact_signs(units: &[u16]) -> Vec<u16> {
	let mut out = Vec::with_capacity(units.len());
	let mut i = 0usize;
	let is_sign = |u: u16| u == 0x3D || u == 0x2B || u == 0x2D; // = + -
	while i < units.len() {
		let u = units[i];
		if unit_is_js_ws(u) {
			let mut j = i;
			while j < units.len() && unit_is_js_ws(units[j]) {
				j += 1;
			}
			if j < units.len() && is_sign(units[j]) {
				out.push(units[j]);
				let mut k = j + 1;
				while k < units.len() && unit_is_js_ws(units[k]) {
					k += 1;
				}
				i = k;
			} else {
				out.push(u);
				i += 1;
			}
		} else if is_sign(u) {
			out.push(u);
			let mut k = i + 1;
			while k < units.len() && unit_is_js_ws(units[k]) {
				k += 1;
			}
			i = k;
		} else {
			out.push(u);
			i += 1;
		}
	}
	out
}

fn js_trim_start_units(units: &[u16]) -> &[u16] {
	let mut i = 0usize;
	while i < units.len() && unit_is_js_ws(units[i]) {
		i += 1;
	}
	&units[i..]
}

fn js_trim_end_units(units: &[u16]) -> &[u16] {
	let mut end = units.len();
	while end > 0 && unit_is_js_ws(units[end - 1]) {
		end -= 1;
	}
	&units[..end]
}

fn js_trim_units(units: &[u16]) -> &[u16] {
	js_trim_start_units(js_trim_end_units(units))
}

fn replace_characters(value: &[u16], kind_sub: bool) -> Option<Vec<u16>> {
	let mut result = Vec::new();
	let mut i = 0usize;
	while i < value.len() {
		let (cp, w) = cp_at(value, i)?;
		let ch = char::from_u32(cp)?;
		let replacement = if kind_sub { subscript(ch) } else { superscript(ch) }?;
		push_str(&mut result, replacement);
		i += w;
	}
	Some(result)
}

fn normalize_script_value(value: &[u16]) -> Vec<u16> {
	compact_signs(js_trim_units(value))
}

fn format_unicode_script(value: &[u16], kind_sub: bool) -> Option<Vec<u16>> {
	replace_characters(&normalize_script_value(value), kind_sub)
}

fn format_script(value: &[u16], kind_sub: bool) -> Vec<u16> {
	let value = normalize_script_value(value);
	if let Some(unicode) = format_unicode_script(&value, kind_sub) {
		return unicode;
	}
	let mut out = Vec::new();
	out.push(if kind_sub { b'_' as u16 } else { b'^' as u16 });
	if cp_len(&value) == 1 || (kind_sub && is_ascii_letters(&value)) {
		push_units(&mut out, &value);
	} else {
		out.push(b'(' as u16);
		push_units(&mut out, &value);
		out.push(b')' as u16);
	}
	out
}

fn format_fraction(numerator: &[u16], denominator: &[u16]) -> Vec<u16> {
	let numerator = js_trim_units(numerator);
	let denominator = js_trim_units(denominator);
	let simple_numerator = is_letter_number_dot_run(numerator);
	let simple_denominator = is_number_dot_run(denominator) || cp_len(denominator) == 1;
	let mut out = Vec::new();
	if !simple_numerator {
		out.push(b'(' as u16);
	}
	push_units(&mut out, numerator);
	if !simple_numerator {
		out.push(b')' as u16);
	}
	out.push(b'/' as u16);
	if !simple_denominator {
		out.push(b'(' as u16);
	}
	push_units(&mut out, denominator);
	if !simple_denominator {
		out.push(b')' as u16);
	}
	out
}

fn format_root(value: &[u16], symbol: &str) -> Vec<u16> {
	let value = js_trim_units(value);
	let mut out = units_of(symbol);
	if is_letter_number_dot_run(value) {
		push_units(&mut out, value);
	} else {
		out.push(b'(' as u16);
		push_units(&mut out, value);
		out.push(b')' as u16);
	}
	out
}

fn named_operator_left_spacing(units: &[u16]) -> Vec<u16> {
	let mut out = Vec::with_capacity(units.len());
	let mut i = 0usize;
	while i < units.len() {
		if starts_with(units, NAMED_OPERATOR_START_UNITS, i) {
			let prev_cp: Option<u32> = if i >= 1 {
				let prev = units[i - 1];
				if (0xDC00..=0xDFFF).contains(&prev) && i >= 2 {
					let high = units[i - 2];
					if (0xD800..=0xDBFF).contains(&high) {
						Some(0x10000 + (((high as u32) - 0xD800) << 10) + ((prev as u32) - 0xDC00))
					} else {
						None
					}
				} else {
					Some(prev as u32)
				}
			} else {
				None
			};
			let preceded = match prev_cp {
				Some(cp) => {
					is_letter_cp(cp)
						|| is_number_cp(cp)
						|| cp == 0x29 // )
						|| cp == 0x5D // ]
						|| cp == 0x7D // }
						|| cp == 0xF0001
				}
				None => false,
			};
			if preceded {
				out.push(0x20);
			}
			push_units(&mut out, NAMED_OPERATOR_START_UNITS);
			i += 2;
			continue;
		}
		out.push(units[i]);
		i += 1;
	}
	out
}

fn named_operator_right_spacing(units: &[u16]) -> Vec<u16> {
	let mut out = Vec::with_capacity(units.len());
	let mut i = 0usize;
	while i < units.len() {
		if starts_with(units, NAMED_OPERATOR_END_UNITS, i) {
			let followed = match cp_at(units, i + 2) {
				Some((cp, _)) => {
					is_letter_cp(cp)
						|| is_number_cp(cp)
						|| cp == 0x221A // √
						|| cp == 0xF0000
				}
				None => false,
			};
			push_units(&mut out, NAMED_OPERATOR_END_UNITS);
			if followed {
				out.push(0x20);
			}
			i += 2;
			continue;
		}
		out.push(units[i]);
		i += 1;
	}
	out
}

fn remove_all_units(units: &[u16], marker: &[u16]) -> Vec<u16> {
	let mut out = Vec::with_capacity(units.len());
	let mut i = 0usize;
	while i < units.len() {
		if starts_with(units, marker, i) {
			i += marker.len();
			continue;
		}
		out.push(units[i]);
		i += 1;
	}
	out
}

/// replaceAll(PROTECTED_SPACE, " ").
fn replace_protected_space(units: &[u16]) -> Vec<u16> {
	let mut out = Vec::with_capacity(units.len());
	let mut i = 0usize;
	while i < units.len() {
		if starts_with(units, PROTECTED_SPACE_UNITS, i) {
			out.push(0x20);
			i += 2;
		} else {
			out.push(units[i]);
			i += 1;
		}
	}
	out
}

fn normalize_output(value: &[u16]) -> Vec<u16> {
	let stepped = named_operator_left_spacing(value);
	let stepped = remove_all_units(&stepped, NAMED_OPERATOR_START_UNITS);
	let stepped = named_operator_right_spacing(&stepped);
	let stepped = remove_all_units(&stepped, NAMED_OPERATOR_END_UNITS);
	// split("\n") → map(collapse [ \t]+ + trim) → filter → join → trim
	let lines: Vec<Vec<u16>> = stepped
		.split(|&u| u == 0x0A)
		.map(|line| js_trim_units(&collapse_space_tab(line)).to_vec())
		.collect();
	let total = lines.len();
	let mut joined = Vec::new();
	for (index, line) in lines.iter().enumerate() {
		// line.length > 0 || (index > 0 && index < lines.length - 1)
		if line.is_empty() && !(index > 0 && index < total - 1) {
			continue;
		}
		if !joined.is_empty() {
			joined.push(0x0A);
		}
		push_units(&mut joined, line);
	}
	js_trim_units(&joined).to_vec()
}

// ======================================================================
// Layout (FractionNode/OperatorNode/ScriptNode/MatrixNode + renderLayout)
// ======================================================================

enum LayoutNode {
	Fraction {
		numerator: Vec<u16>,
		denominator: Vec<u16>,
	},
	Operator {
		operator: String,
		lower: Option<Vec<u16>>,
		upper: Option<Vec<u16>>,
	},
	Script {
		lower: Option<Vec<u16>>,
		upper: Option<Vec<u16>>,
	},
	Matrix {
		lines: Vec<Vec<u16>>,
		baseline: usize,
	},
}

struct Layout {
	lines: Vec<String>,
	width: usize,
	baseline: usize,
}

fn pad_layout_line(line: &[u16], width: usize, centered: bool) -> String {
	let line_str = utf16_to_string(line);
	let padding = width.saturating_sub(visible_width(&line_str));
	let left = if centered { padding / 2 } else { 0 };
	let mut out = " ".repeat(left);
	out.push_str(&line_str);
	out.push_str(&" ".repeat(padding - left));
	out
}

fn join_layouts(layouts: &[Layout]) -> Layout {
	if layouts.is_empty() {
		return Layout {
			lines: vec![String::new()],
			width: 0,
			baseline: 0,
		};
	}
	let baseline = layouts.iter().map(|l| l.baseline).max().unwrap_or(0);
	let below = layouts
		.iter()
		.map(|l| l.lines.len() - l.baseline - 1)
		.max()
		.unwrap_or(0);
	let mut lines: Vec<String> = Vec::new();
	for row in 0..=(baseline + below) {
		let mut line = String::new();
		for layout in layouts {
			let source_row = row as i64 - baseline as i64 + layout.baseline as i64;
			if source_row >= 0 && (source_row as usize) < layout.lines.len() {
				let units = utf16_units(&layout.lines[source_row as usize]);
				line.push_str(&pad_layout_line(&units, layout.width, false));
			} else {
				line.push_str(&" ".repeat(layout.width));
			}
		}
		lines.push(line.trim_end_matches(is_js_ws).to_string());
	}
	let width = layouts.iter().map(|l| l.width).sum();
	Layout {
		lines,
		width,
		baseline,
	}
}

fn scan_layout_markers(line: &[u16]) -> Vec<(usize, Option<usize>, usize)> {
	let mut matches = Vec::new();
	let mut i = 0usize;
	while i + 1 < line.len() {
		if starts_with(line, LAYOUT_MARKER_START_UNITS, i) {
			let mut j = i + 2;
			while j < line.len() && u_is_ascii_digit(line[j]) {
				j += 1;
			}
			if j > i + 2 && starts_with(line, LAYOUT_MARKER_END_UNITS, j) {
				let digits: String = line[i + 2..j].iter().map(|&u| u as u8 as char).collect();
				let idx: Option<usize> = digits
					.parse::<u64>()
					.ok()
					.and_then(|v| usize::try_from(v).ok());
				matches.push((i, idx, j + 2 - i));
				i = j + 2;
				continue;
			}
		}
		i += 1;
	}
	matches
}

fn render_layout(source: &[u16], nodes: &[LayoutNode]) -> Layout {
	let mut rendered_lines: Vec<String> = Vec::new();
	let mut first_baseline = 0usize;
	for source_line in source.split(|&u| u == 0x0A) {
		let mut layouts: Vec<Layout> = Vec::new();
		let mut position = 0usize;
		let mut previous_node: Option<&LayoutNode> = None;
		for (index, node_index, match_len) in scan_layout_markers(source_line) {
			let node = node_index.and_then(|i| nodes.get(i));
			let Some(node) = node else {
				continue;
			};
			if index > position {
				let sliced = js_slice(source_line, position as i64, index as i64);
				let trimmed =
					if previous_node.is_some() {
						js_trim_start_units(&sliced).to_vec()
					} else {
						sliced.clone()
					};
				let trimmed = js_trim_end_units(&trimmed);
				let preserve_leading_space =
					matches!(previous_node, Some(LayoutNode::Matrix { .. })) && starts_with_ws(&sliced);
				let preserve_trailing_space =
					matches!(node, LayoutNode::Matrix { .. }) && ends_with_ws(&sliced);
				let mut text = String::new();
				if !trimmed.is_empty() {
					if preserve_leading_space {
						text.push(' ');
					}
					text.push_str(&utf16_to_string(&trimmed));
					if preserve_trailing_space {
						text.push(' ');
					}
				} else if preserve_leading_space || preserve_trailing_space {
					text.push(' ');
				}
				layouts.push(Layout {
					lines: vec![text.clone()],
					width: visible_width(&text),
					baseline: 0,
				});
			}
			match node {
				LayoutNode::Fraction {
					numerator,
					denominator,
				} => {
					let numerator = render_layout(numerator, nodes);
					let denominator = render_layout(denominator, nodes);
					let content_width = numerator.width.max(denominator.width).max(1);
					let width = content_width + 2;
					let mut lines: Vec<String> = Vec::new();
					for line in &numerator.lines {
						lines.push(pad_layout_line(&utf16_units(line), width, true));
					}
					lines.push(format!(" {} ", "─".repeat(content_width)));
					for line in &denominator.lines {
						lines.push(pad_layout_line(&utf16_units(line), width, true));
					}
					layouts.push(Layout {
						lines,
						width,
						baseline: numerator.lines.len(),
					});
				}
				LayoutNode::Operator {
					operator,
					lower,
					upper,
				} => {
					let content_width = visible_width(operator)
						.max(lower.as_ref().map_or(0, |l| visible_width(&utf16_to_string(l))))
						.max(upper.as_ref().map_or(0, |u| visible_width(&utf16_to_string(u))));
					let mut lines: Vec<String> = Vec::new();
					if let Some(upper) = upper {
						lines.push(format!("{} ", pad_layout_line(upper, content_width, true)));
					}
					let op_units = utf16_units(operator);
					lines.push(format!("{} ", pad_layout_line(&op_units, content_width, true)));
					if let Some(lower) = lower {
						lines.push(format!("{} ", pad_layout_line(lower, content_width, true)));
					}
					layouts.push(Layout {
						lines,
						width: content_width + 1,
						baseline: if upper.is_none() { 0 } else { 1 },
					});
				}
				LayoutNode::Script { lower, upper } => {
					let upper = upper.as_ref().map(|u| render_layout(u, nodes));
					let lower = lower.as_ref().map(|l| render_layout(l, nodes));
					let width = upper.as_ref().map_or(0, |u| u.width)
						.max(lower.as_ref().map_or(0, |l| l.width));
					let mut lines: Vec<String> = Vec::new();
					if let Some(u) = &upper {
						for line in &u.lines {
							lines.push(pad_layout_line(&utf16_units(line), width, false));
						}
					}
					lines.push(" ".repeat(width));
					if let Some(l) = &lower {
						for line in &l.lines {
							lines.push(pad_layout_line(&utf16_units(line), width, false));
						}
					}
					layouts.push(Layout {
						lines,
						width,
						baseline: upper.as_ref().map_or(0, |u| u.lines.len()),
					});
				}
				LayoutNode::Matrix { lines, baseline } => {
					let width = lines
						.iter()
						.map(|l| visible_width(&utf16_to_string(l)))
						.max()
						.unwrap_or(0);
					layouts.push(Layout {
						lines: lines
							.iter()
							.map(|l| pad_layout_line(l, width, false))
							.collect(),
						width,
						baseline: *baseline,
					});
				}
			}
			position = index + match_len;
			previous_node = Some(node);
		}
		if position < source_line.len() {
			let sliced = js_slice(source_line, position as i64, i64::MAX);
			let trimmed = if previous_node.is_some() {
				js_trim_start_units(&sliced).to_vec()
			} else {
				sliced.clone()
			};
			let mut text = String::new();
			if matches!(previous_node, Some(LayoutNode::Matrix { .. })) && starts_with_ws(&sliced) {
				text.push(' ');
			}
			text.push_str(&utf16_to_string(&trimmed));
			layouts.push(Layout {
				lines: vec![text.clone()],
				width: visible_width(&text),
				baseline: 0,
			});
		}
		let line_layout = join_layouts(&layouts);
		if rendered_lines.is_empty() {
			first_baseline = line_layout.baseline;
		}
		rendered_lines.extend(line_layout.lines);
	}
	let width = rendered_lines
		.iter()
		.map(|l| visible_width(l))
		.max()
		.unwrap_or(0);
	Layout {
		lines: rendered_lines,
		width,
		baseline: first_baseline,
	}
}

// ======================================================================
// LatexParser
// ======================================================================

const JSC_STACK_MSG: &str = "Maximum call stack size exceeded.";
const JSC_STACK_BUDGET: u32 = 34_000;

const FRAME_SEQUENCE: u32 = 1;
const FRAME_COMMAND: u32 = 1;
const FRAME_REQUIRED_ARGUMENT: u32 = 1;
const FRAME_SCRIPTS: u32 = 2;
const FRAME_NESTED: u32 = 1;

struct LatexCtx {
	layout_nodes: Vec<LayoutNode>,
	stack_units: u32,
}

impl LatexCtx {
	fn enter(&mut self, weight: u32) -> Result<(), String> {
		self.stack_units += weight;
		if self.stack_units > JSC_STACK_BUDGET {
			return Err(JSC_STACK_MSG.to_string());
		}
		Ok(())
	}

	fn exit(&mut self, weight: u32) {
		self.stack_units -= weight;
	}
}

struct LatexParser<'a> {
	source: Vec<u16>,
	ctx: &'a mut LatexCtx,
	position: usize,
	supported: bool,
	stack_fractions: bool,
	script_depth: u32,
	display: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum InlineLowerStyle {
	Bracket,
	Script,
}

impl<'a> LatexParser<'a> {
	fn new(source: Vec<u16>, ctx: &'a mut LatexCtx, display: bool) -> LatexParser<'a> {
		LatexParser {
			source,
			ctx,
			position: 0,
			supported: true,
			stack_fractions: true,
			script_depth: 0,
			display,
		}
	}

	fn render(&mut self) -> Result<Option<Vec<u16>>, String> {
		let rendered = self.parse_sequence(None)?;
		if !self.supported || self.position != self.source.len() {
			return Ok(None);
		}
		Ok(Some(normalize_output(&rendered)))
	}

	fn parse_sequence(&mut self, end_character: Option<u16>) -> Result<Vec<u16>, String> {
		self.ctx.enter(FRAME_SEQUENCE)?;
		let result = self.parse_sequence_inner(end_character);
		self.ctx.exit(FRAME_SEQUENCE);
		result
	}

	fn parse_sequence_inner(&mut self, end_character: Option<u16>) -> Result<Vec<u16>, String> {
		let mut result: Vec<u16> = Vec::new();
		while self.position < self.source.len() {
			let character = self.source[self.position];
			if Some(character) == end_character {
				self.position += 1;
				return Ok(result);
			}

			if character == b'}' as u16 {
				self.supported = false;
				return Ok(result);
			}

			if character == b'{' as u16 {
				self.position += 1;
				let inner = self.parse_sequence(Some(b'}' as u16))?;
				result.extend(inner);
				continue;
			}

			if character == b'\\' as u16 {
				let command = self.parse_command()?;
				if command.len() == 1 && command[0] == NEGATIVE_SPACE {
					result = js_trim_end_units(&result).to_vec();
					if result.ends_with(NAMED_OPERATOR_END_UNITS) {
						result.truncate(result.len() - NAMED_OPERATOR_END_UNITS.len());
					}
				} else {
					result.extend(command);
				}
				continue;
			}

			if character == b'^' as u16 || character == b'_' as u16 {
				self.position += 1;
				result = js_trim_end_units(&result).to_vec();
				let script = self.parse_scripts(character)?;
				if result.ends_with(NAMED_OPERATOR_END_UNITS) {
					result.truncate(result.len() - NAMED_OPERATOR_END_UNITS.len());
					result.extend(script);
					result.extend_from_slice(NAMED_OPERATOR_END_UNITS);
				} else {
					result.extend(script);
				}
				continue;
			}

			if unit_is_js_ws(character) {
				result.push(self.parse_whitespace());
				continue;
			}

			if character == b'=' as u16 || character == b'<' as u16 || character == b'>' as u16 {
				result = js_trim_end_units(&result).to_vec();
				result.push(0x20);
				result.push(character);
				result.push(0x20);
				self.position += 1;
				continue;
			}

			if character == b'&' as u16 {
				self.position += 1;
				continue;
			}

			if character == b'~' as u16 {
				self.position += 1;
				result.push(0x20);
				continue;
			}

			if character == b'.' as u16 {
				if let Some(idx) = self.trailing_marker_index(&result) {
					if let Some(LayoutNode::Matrix { lines, .. }) =
						self.ctx.layout_nodes.get_mut(idx)
					{
						let last = lines.len() - 1;
						lines[last].push(b'.' as u16);
						self.position += 1;
						continue;
					}
				}
			}

			result.push(character);
			self.position += 1;
		}

		if end_character.is_some() {
			self.supported = false;
		}
		Ok(result)
	}

	fn trailing_marker_index(&self, result: &[u16]) -> Option<usize> {
		if result.len() < 5 || !starts_with(result, LAYOUT_MARKER_END_UNITS, result.len() - 2) {
			return None;
		}
		let mut j = result.len() - 2;
		while j >= 2 && u_is_ascii_digit(result[j - 1]) {
			j -= 1;
		}
		if j < 2 || !starts_with(result, LAYOUT_MARKER_START_UNITS, j - 2) {
			return None;
		}
		let digits: String = result[j..result.len() - 2]
			.iter()
			.map(|&u| u as u8 as char)
			.collect();
		let idx = digits.parse::<u64>().ok()?;
		usize::try_from(idx).ok()
	}

	fn parse_scripts(&mut self, initial_marker: u16) -> Result<Vec<u16>, String> {
		self.ctx.enter(FRAME_SCRIPTS)?;
		let result = self.parse_scripts_inner(initial_marker);
		self.ctx.exit(FRAME_SCRIPTS);
		result
	}

	fn parse_scripts_inner(&mut self, initial_marker: u16) -> Result<Vec<u16>, String> {
		let mut sub: Option<Vec<u16>> = None;
		let mut sup: Option<Vec<u16>> = None;
		let mut order: Vec<bool> = Vec::new(); // false = "sub", true = "sup"
		fn parse_one(
			parser: &mut LatexParser,
			marker: u16,
			sub: &mut Option<Vec<u16>>,
			sup: &mut Option<Vec<u16>>,
			order: &mut Vec<bool>,
		) -> Result<(), String> {
			let kind_sup = marker == b'^' as u16;
			parser.script_depth += 1;
			let value = parser.parse_required_argument(false);
			parser.script_depth -= 1;
			let value = value?;
			if kind_sup {
				*sup = Some(value);
			} else {
				*sub = Some(value);
			}
			order.push(kind_sup);
			Ok(())
		}

		parse_one(self, initial_marker, &mut sub, &mut sup, &mut order)?;
		let mut next_position = self.position;
		while next_position < self.source.len() && unit_is_js_ws(self.source[next_position]) {
			next_position += 1;
		}
		let next_marker = self.source.get(next_position).copied();
		if (next_marker == Some(b'^' as u16) || next_marker == Some(b'_' as u16))
			&& next_marker != Some(initial_marker)
		{
			self.position = next_position + 1;
			parse_one(self, next_marker.unwrap(), &mut sub, &mut sup, &mut order)?;
		}

		let sub_unicode: Option<Option<Vec<u16>>> = sub.as_ref().map(|s| format_unicode_script(s, true));
		let sup_unicode: Option<Option<Vec<u16>>> = sup.as_ref().map(|s| format_unicode_script(s, false));
		let script_unsuitable = [sub.as_deref(), sup.as_deref()]
			.into_iter()
			.flatten()
			.any(|value| {
				value.contains(&(0x2Fu16))
					|| (!contains_marker_start(value)
						&& cp_len(value) > 1
						&& !has_upper_or_star(value))
			});
		let can_use_layout = !script_unsuitable;
		let sub_needs = matches!(sub_unicode, Some(None));
		let sup_needs = matches!(sup_unicode, Some(None));
		let needs_layout = self.display
			&& can_use_layout
			&& (self.script_depth > 0 || sub_needs || sup_needs);
		if !needs_layout {
			let mut out = Vec::new();
			for &kind_sup in &order {
				let value = if !kind_sup {
					sub_unicode
						.iter()
						.flatten()
						.cloned()
						.next()
						.unwrap_or_else(|| format_script(sub.as_deref().unwrap_or(&[]), true))
				} else {
					sup_unicode
						.iter()
						.flatten()
						.cloned()
						.next()
						.unwrap_or_else(|| format_script(sup.as_deref().unwrap_or(&[]), false))
				};
				push_units(&mut out, &value);
			}
			return Ok(out);
		}

		let node = LayoutNode::Script {
			lower: sub.as_ref().map(|s| normalize_output(s)),
			upper: sup.as_ref().map(|s| normalize_output(s)),
		};
		self.ctx.layout_nodes.push(node);
		let index = self.ctx.layout_nodes.len() - 1;
		let mut out = Vec::new();
		push_units(&mut out, LAYOUT_MARKER_START_UNITS);
		push_str(&mut out, &index.to_string());
		push_units(&mut out, LAYOUT_MARKER_END_UNITS);
		Ok(out)
	}

	fn parse_whitespace(&mut self) -> u16 {
		while self.position < self.source.len() && unit_is_js_ws(self.source[self.position]) {
			self.position += 1;
		}
		0x20
	}

	fn parse_command(&mut self) -> Result<Vec<u16>, String> {
		self.ctx.enter(FRAME_COMMAND)?;
		let result = self.parse_command_inner();
		self.ctx.exit(FRAME_COMMAND);
		result
	}

	fn parse_command_inner(&mut self) -> Result<Vec<u16>, String> {
		self.position += 1;
		if self.position >= self.source.len() {
			self.supported = false;
			return Ok(Vec::new());
		}

		let first = self.source[self.position];
		if first == 0x0A || first == 0x0D {
			self.position += 1;
			if first == 0x0D && self.source.get(self.position) == Some(&0x0Au16) {
				self.position += 1;
			}
			return Ok(units_of(" "));
		}

		let command: Vec<u16>;
		if u_is_ascii_alpha(first) {
			let start = self.position;
			while self.position < self.source.len() && u_is_ascii_alpha(self.source[self.position])
			{
				self.position += 1;
			}
			command = self.source[start..self.position].to_vec();
		} else {
			command = vec![first];
			self.position += 1;
		}

		let command_str = String::from_utf16_lossy(&command);

		if command.len() == 1 && command[0] == 0x5Cu16 {
			return Ok(units_of("\n"));
		}
		if SPACING_COMMANDS.contains(&command_str.as_str()) {
			return Ok(units_of(" "));
		}
		if NEGATIVE_SPACING_COMMANDS.contains(&command_str.as_str()) {
			return Ok(vec![NEGATIVE_SPACE]);
		}
		if FONT_SWITCH_COMMANDS.contains(&command_str.as_str()) {
			while self.position < self.source.len() && unit_is_js_ws(self.source[self.position]) {
				self.position += 1;
			}
			return Ok(Vec::new());
		}
		if IGNORED_COMMANDS.contains(&command_str.as_str()) {
			return Ok(Vec::new());
		}
		if matches!(command_str.as_str(), "{" | "}" | "$" | "%" | "#" | "_" | "&") {
			return Ok(command);
		}
		if command_str == "|" {
			return Ok(units_of("‖"));
		}
		if command_str == "not" {
			let value = js_trim_units(&self.parse_required_argument(false)?).to_vec();
			let value_str = utf16_to_string(&value);
			if let Some((_, negated)) = NEGATED_SYMBOLS.iter().find(|(k, _)| *k == value_str) {
				let mut out = units_of(" ");
				push_str(&mut out, negated);
				push_str(&mut out, " ");
				return Ok(out);
			}
			// characters = Array.from(value) — per codepoint.
			let mut cps: Vec<u32> = Vec::new();
			let mut i = 0usize;
			while i < value.len() {
				match cp_at(&value, i) {
					Some((cp, w)) => {
						cps.push(cp);
						i += w;
					}
					None => {
						cps.push(value[i] as u32);
						i += 1;
					}
				}
			}
			if cps.is_empty() {
				self.supported = false;
				return Ok(Vec::new());
			}
			let mut out = units_of(" ");
			for (pos, cp) in cps.iter().enumerate() {
				match char::from_u32(*cp) {
					Some(c) => push_str(&mut out, &c.to_string()),
					None => out.push(*cp as u16),
				}
				if pos == 0 {
					// characters[0] + "\u0338" + characters.slice(1).join("")
					push_str(&mut out, "\u{0338}");
				}
			}
			push_str(&mut out, " ");
			return Ok(out);
		}
		if LIMIT_OPERATORS.contains(&command_str.as_str()) {
			return self.parse_operator(&command_str, InlineLowerStyle::Bracket, true, true);
		}

		if let Some((_, symbol)) = SYMBOLS.iter().find(|(k, _)| *k == command_str) {
			if DISPLAY_LIMIT_SYMBOLS.contains(&command_str.as_str()) {
				return self.parse_operator(symbol, InlineLowerStyle::Script, true, false);
			}
			if command_str == "cdot" || command_str == "times" || RELATION_COMMANDS.contains(&command_str.as_str()) {
				let mut out = units_of(" ");
				push_str(&mut out, symbol);
				push_str(&mut out, " ");
				return Ok(out);
			}
			return Ok(units_of(symbol));
		}
		if NAMED_OPERATORS.contains(&command_str.as_str()) {
			let mut out = Vec::new();
			push_units(&mut out, NAMED_OPERATOR_START_UNITS);
			push_units(&mut out, &command);
			push_units(&mut out, NAMED_OPERATOR_END_UNITS);
			return Ok(out);
		}
		if SIZE_COMMANDS.contains(&command_str.as_str()) {
			return Ok(Vec::new());
		}
		if command_str == "left" || command_str == "middle" || command_str == "right" {
			if self.source.get(self.position) == Some(&(b'.' as u16)) {
				self.position += 1;
			}
			return Ok(Vec::new());
		}
		if command_str == "frac" || command_str == "dfrac" || command_str == "tfrac" {
			let should_stack = self.display && self.stack_fractions && command_str != "tfrac";
			let numerator = self.parse_required_argument(!should_stack)?;
			let denominator = self.parse_required_argument(!should_stack)?;
			if should_stack {
				let node = LayoutNode::Fraction {
					numerator: normalize_output(&numerator),
					denominator: normalize_output(&denominator),
				};
				self.ctx.layout_nodes.push(node);
				let index = self.ctx.layout_nodes.len() - 1;
				let mut out = Vec::new();
				push_units(&mut out, LAYOUT_MARKER_START_UNITS);
				push_str(&mut out, &index.to_string());
				push_units(&mut out, LAYOUT_MARKER_END_UNITS);
				return Ok(out);
			}
			return Ok(format_fraction(&numerator, &denominator));
		}
		if command_str == "sqrt" {
			let degree = self
				.parse_optional_argument()?
				.map(|d| js_trim_units(&d).to_vec());
			let value = self.parse_required_argument(true)?;
			let degree_is = |s: &str| degree.as_deref().map(|d| units_eq_ascii(d, s)).unwrap_or(false);
			if degree.is_none() || degree_is("2") {
				return Ok(format_root(&value, "√"));
			}
			if degree_is("3") {
				return Ok(format_root(&value, "∛"));
			}
			if degree_is("4") {
				return Ok(format_root(&value, "∜"));
			}
			let mut out = format_script(degree.as_deref().unwrap_or(&[]), false);
			out.extend(format_root(&value, "√"));
			return Ok(out);
		}
		if command_str == "boxed" || command_str == "fbox" {
			let value = js_trim_units(&self.parse_required_argument(true)?).to_vec();
			let mut out = units_of("[");
			out.extend(value);
			out.push(b']' as u16);
			return Ok(out);
		}
		if command_str == "binom" || command_str == "dbinom" || command_str == "tbinom" {
			let first_arg = self.parse_required_argument(true)?;
			let second_arg = self.parse_required_argument(true)?;
			let mut out = units_of("(");
			out.extend(first_arg);
			push_str(&mut out, " choose ");
			out.extend(second_arg);
			out.push(b')' as u16);
			return Ok(out);
		}
		if let Some((_, accent)) = ACCENTS.iter().find(|(k, _)| *k == command_str) {
			let value = self.parse_required_argument(true)?;
			if cp_len(&value) == 1 {
				let mut out = value;
				push_str(&mut out, accent);
				return Ok(out);
			}
			let mut out = command;
			out.push(b'(' as u16);
			out.extend(value);
			out.push(b')' as u16);
			return Ok(out);
		}
		if command_str == "mathbb" {
			let value = self.parse_required_argument(true)?;
			let mut out = Vec::new();
			let mut i = 0usize;
			while i < value.len() {
				match cp_at(&value, i) {
					Some((cp, w)) => {
						match char::from_u32(cp).and_then(blackboard) {
							Some(bl) => push_str(&mut out, bl),
							None => match char::from_u32(cp) {
								Some(c) => push_str(&mut out, &c.to_string()),
								None => out.push(cp as u16),
							},
						}
						i += w;
					}
					None => {
						out.push(value[i]);
						i += 1;
					}
				}
			}
			return Ok(out);
		}
		if command_str == "operatorname" {
			let starred = self.source.get(self.position) == Some(&(b'*' as u16));
			if starred {
				self.position += 1;
			}
			let operator = js_trim_units(&normalize_output(&self.parse_required_argument(true)?))
				.iter()
				.copied()
				.collect::<Vec<u16>>();
			let operator_str = utf16_to_string(&operator);
			return self.parse_operator(&operator_str, InlineLowerStyle::Bracket, starred, true);
		}
		if command_str == "mod" || command_str == "bmod" {
			return Ok(units_of(" mod "));
		}
		if command_str == "pmod" || command_str == "pod" {
			let value = js_trim_units(&self.parse_required_argument(true)?).to_vec();
			let mut out = units_of(" (");
			if command_str == "pmod" {
				push_str(&mut out, "mod ");
			}
			out.extend(value);
			out.push(b')' as u16);
			return Ok(out);
		}
		if command_str == "overset" || command_str == "stackrel" {
			let upper = self.parse_required_argument(true)?;
			let value = js_trim_units(&self.parse_required_argument(true)?).to_vec();
			let mut out = value;
			out.extend(format_script(&upper, false));
			return Ok(out);
		}
		if command_str == "underset" {
			let lower = self.parse_required_argument(true)?;
			let value = js_trim_units(&self.parse_required_argument(true)?).to_vec();
			let mut out = value;
			out.extend(format_script(&lower, true));
			return Ok(out);
		}
		if PLAIN_WRAPPERS.contains(&command_str.as_str()) {
			let value = self.parse_required_argument(true)?;
			if command_str.starts_with("text") || command_str == "mbox" {
				return Ok(value);
			}
			return Ok(js_trim_units(&value).to_vec());
		}
		if command_str == "begin" {
			return self.parse_environment();
		}
		if command_str == "end" {
			self.supported = false;
			return Ok(Vec::new());
		}

		self.supported = false;
		let mut out = vec![0x5Cu16];
		out.extend(command);
		Ok(out)
	}

	fn parse_operator(
		&mut self,
		operator: &str,
		inline_lower_style: InlineLowerStyle,
		display_limits: bool,
		spaced: bool,
	) -> Result<Vec<u16>, String> {
		let mut use_display_limits = display_limits;
		let mut modifier_position = self.position;
		while modifier_position < self.source.len() && is_space_or_tab(self.source[modifier_position])
		{
			modifier_position += 1;
		}
		let tail = &self.source[modifier_position..];
		let modifier: Option<(usize, bool)> = match_limits_modifier(tail);
		if let Some((len, is_limits)) = modifier {
			use_display_limits = is_limits;
			self.position = modifier_position + len;
		}

		let mut lower: Option<Vec<u16>> = None;
		let mut upper: Option<Vec<u16>> = None;
		loop {
			let mut script_position = self.position;
			while script_position < self.source.len()
				&& is_space_or_tab(self.source[script_position])
			{
				script_position += 1;
			}
			let kind = self.source.get(script_position).copied();
			if kind != Some(b'_' as u16) && kind != Some(b'^' as u16) {
				break;
			}
			self.position = script_position + 1;
			let value = self.parse_required_argument(false)?;
			// normalizeOutput(...).replaceAll(" ", "")
			let value = normalize_output(&value)
				.into_iter()
				.filter(|&u| u != 0x20)
				.collect::<Vec<u16>>();
			if kind == Some(b'_' as u16) {
				if lower.is_some() {
					self.supported = false;
				}
				lower = Some(value);
			} else {
				if upper.is_some() {
					self.supported = false;
				}
				upper = Some(value);
			}
		}

		if self.display && use_display_limits && (lower.is_some() || upper.is_some()) {
			let node = LayoutNode::Operator {
				operator: operator.to_string(),
				lower,
				upper,
			};
			self.ctx.layout_nodes.push(node);
			let index = self.ctx.layout_nodes.len() - 1;
			let mut out = Vec::new();
			push_units(&mut out, LAYOUT_MARKER_START_UNITS);
			push_str(&mut out, &index.to_string());
			push_units(&mut out, LAYOUT_MARKER_END_UNITS);
			return Ok(out);
		}

		let mut rendered = units_of(operator);
		if let Some(lower) = &lower {
			match inline_lower_style {
				InlineLowerStyle::Bracket => {
					rendered.push(b'[' as u16);
					rendered.extend(lower.iter().copied());
					rendered.push(b']' as u16);
				}
				InlineLowerStyle::Script => {
					rendered.extend(format_script(lower, true));
				}
			}
		}
		if let Some(upper) = &upper {
			rendered.extend(format_script(upper, false));
		}
		if spaced {
			let mut out = units_of(" ");
			out.extend(rendered);
			push_str(&mut out, " ");
			Ok(out)
		} else {
			Ok(rendered)
		}
	}

	fn parse_required_argument(&mut self, stack_fractions: bool) -> Result<Vec<u16>, String> {
		self.ctx.enter(FRAME_REQUIRED_ARGUMENT)?;
		let previous_stack_fractions = self.stack_fractions;
		self.stack_fractions = previous_stack_fractions && stack_fractions;
		let value = self.parse_required_argument_value();
		self.stack_fractions = previous_stack_fractions;
		self.ctx.exit(FRAME_REQUIRED_ARGUMENT);
		value
	}

	fn parse_required_argument_value(&mut self) -> Result<Vec<u16>, String> {
		while self.position < self.source.len() && unit_is_js_ws(self.source[self.position]) {
			self.position += 1;
		}
		if self.position >= self.source.len() {
			self.supported = false;
			return Ok(Vec::new());
		}
		if self.source[self.position] == b'{' as u16 {
			self.position += 1;
			return self.parse_sequence(Some(b'}' as u16));
		}
		if self.source[self.position] == b'\\' as u16 {
			return self.parse_command();
		}
		let value = self.source[self.position];
		self.position += 1;
		Ok(vec![value])
	}

	fn parse_optional_argument(&mut self) -> Result<Option<Vec<u16>>, String> {
		while self.position < self.source.len() && is_space_or_tab(self.source[self.position]) {
			self.position += 1;
		}
		if self.source.get(self.position) != Some(&(b'[' as u16)) {
			return Ok(None);
		}
		let end = find_sub(&self.source, &[b']' as u16], self.position + 1);
		if end < 0 {
			self.supported = false;
			return Ok(None);
		}
		let end = end as usize;
		let value = self.source[self.position + 1..end].to_vec();
		self.position = end + 1;
		Ok(Some(self.render_nested(&value, true)?))
	}

	fn read_raw_group(&mut self) -> Option<Vec<u16>> {
		while self.position < self.source.len() && is_space_or_tab(self.source[self.position]) {
			self.position += 1;
		}
		if self.source.get(self.position) != Some(&(b'{' as u16)) {
			self.supported = false;
			return None;
		}

		self.position += 1;
		let start = self.position;
		let mut depth = 1usize;
		while self.position < self.source.len() {
			let character = self.source[self.position];
			if character == b'\\' as u16 {
				self.position += 2;
				continue;
			}
			if character == b'{' as u16 {
				depth += 1;
			}
			if character == b'}' as u16 {
				depth -= 1;
				if depth == 0 {
					let value = self.source[start..self.position].to_vec();
					self.position += 1;
					return Some(value);
				}
			}
			self.position += 1;
		}
		self.supported = false;
		None
	}

	fn split_environment_rows(&self, body: &[u16]) -> Vec<Vec<u16>> {
		// split(/\\\\(?:\[[^\]\n]*\])?/)
		let mut parts: Vec<Vec<u16>> = Vec::new();
		let mut start = 0usize;
		let mut i = 0usize;
		while i + 1 < body.len() {
			if body[i] == 0x5C && body[i + 1] == 0x5C {
				let mut j = i + 2;
				if j < body.len() && body[j] == b'[' as u16 {
					let mut k = j + 1;
					while k < body.len() && body[k] != b']' as u16 && body[k] != 0x0A {
						k += 1;
					}
					if k < body.len() && body[k] == b']' as u16 {
						j = k + 1;
					}
				}
				parts.push(body[start..i].to_vec());
				start = j;
				i = j;
			} else {
				i += 1;
			}
		}
		parts.push(body[start..].to_vec());
		parts
	}

	fn parse_environment(&mut self) -> Result<Vec<u16>, String> {
		let environment = self.read_raw_group();
		let environment = match environment {
			Some(e) if !e.is_empty() => e,
			_ => return Ok(Vec::new()),
		};
		let environment_str = String::from_utf16_lossy(&environment);
		let mut end_marker = units_of("\\end{");
		end_marker.extend(environment.iter().copied());
		end_marker.push(b'}' as u16);
		let end = find_sub(&self.source, &end_marker, self.position);
		if end < 0 {
			self.supported = false;
			return Ok(Vec::new());
		}
		let end = end as usize;
		let body = self.source[self.position..end].to_vec();
		self.position = end + end_marker.len();

		if environment_str == "equation"
			|| environment_str == "equation*"
			|| environment_str == "displaymath"
		{
			let rendered = self.render_nested(&body, true)?;
			return Ok(js_trim_units(&rendered).to_vec());
		}

		if matches!(
			environment_str.as_str(),
			"aligned" | "align" | "align*" | "alignedat" | "alignat" | "alignat*" | "gather"
				| "gathered" | "multline" | "multline*" | "split"
		) {
			let aligned_at = matches!(environment_str.as_str(), "alignedat" | "alignat" | "alignat*");
			let aligned_body = if aligned_at {
				replace_leading_brace_group(&body)
			} else {
				body
			};
			let mut rendered_rows: Vec<Vec<u16>> = Vec::new();
			for row in self.split_environment_rows(&aligned_body) {
				let cells = split_units_on(&row, b'&' as u16);
				let source: Vec<u16> = if aligned_at {
					let mut src = Vec::new();
					let pair_count = cells.len().div_ceil(2);
					for index in 0..pair_count {
						if index > 0 {
							src.push(0x20);
						}
						if let Some(a) = cells.get(index * 2) {
							src.extend(a.iter().copied());
						}
						if let Some(b) = cells.get(index * 2 + 1) {
							src.extend(b.iter().copied());
						}
					}
					src
				} else {
					cells.into_iter().flatten().collect()
				};
				let rendered = self.render_nested(&source, true)?;
				let trimmed = js_trim_units(&rendered).to_vec();
				if !trimmed.is_empty() {
					rendered_rows.push(trimmed);
				}
			}
			let mut out = Vec::new();
			for (i, row) in rendered_rows.iter().enumerate() {
				if i > 0 {
					out.push(0x0A);
				}
				out.extend(row.iter().copied());
			}
			return Ok(out);
		}

		if environment_str == "cases" || environment_str == "cases*" {
			return self.render_cases(&body);
		}

		if matches!(
			environment_str.as_str(),
			"array" | "matrix" | "smallmatrix" | "pmatrix" | "bmatrix" | "Bmatrix" | "vmatrix"
				| "Vmatrix"
		) {
			let matrix_body = if environment_str == "array" {
				replace_leading_brace_group(&body)
			} else {
				body
			};
			return self.render_matrix(&environment_str, &matrix_body);
		}

		self.supported = false;
		Ok(body)
	}

	fn render_cases(&mut self, body: &[u16]) -> Result<Vec<u16>, String> {
		let mut rows: Vec<Vec<Vec<u16>>> = Vec::new();
		for row in self.split_environment_rows(body) {
			let cells: Vec<Vec<u16>> = split_units_on(&row, b'&' as u16)
				.into_iter()
				.map(|cell| {
					let rendered = self.render_nested(&cell, false)?;
					Ok(js_trim_units(&rendered).to_vec())
				})
				.collect::<Result<Vec<_>, String>>()?;
			// .filter(row => row.some(Boolean))
			if cells.iter().any(|c| !c.is_empty()) {
				rows.push(cells);
			}
		}
		// stripTrailingComma = (row[0] ?? "").replace(/,\s*$/, "")
		let strip_comma = |units: &[u16]| -> Vec<u16> {
			let mut end = units.len();
			while end > 0 && unit_is_js_ws(units[end - 1]) {
				end -= 1;
			}
			if end > 0 && units[end - 1] == b',' as u16 {
				return units[..end - 1].to_vec();
			}
			units.to_vec()
		};
		let value_width = rows
			.iter()
			.map(|row| {
				let empty: Vec<u16> = Vec::new();
				visible_width(&utf16_to_string(&strip_comma(row.first().unwrap_or(&empty))))
			})
			.max()
			.unwrap_or(0);
		let mut contents: Vec<Vec<u16>> = Vec::new();
		for row in &rows {
			let empty: Vec<u16> = Vec::new();
			let value = strip_comma(row.first().unwrap_or(&empty));
			let condition: Vec<u16> = row.get(1).cloned().unwrap_or_default();
			if condition.is_empty() {
				contents.push(value);
				continue;
			}
			let condition_prefix = if is_if_when_for_otherwise(&condition) {
				" "
			} else {
				" if "
			};
			let mut out = value.clone();
			let pad = value_width.saturating_sub(visible_width(&utf16_to_string(&value)));
			for _ in 0..pad {
				push_units(&mut out, PROTECTED_SPACE_UNITS);
			}
			push_str(&mut out, condition_prefix);
			out.extend(condition.iter().copied());
			contents.push(out);
		}
		if contents.len() <= 1 {
			if contents.is_empty() {
				return Ok(Vec::new());
			}
			let mut out = units_of("⎧ ");
			out.extend(contents.remove(0));
			return Ok(out);
		}

		let contents_len = contents.len();
		let middle = contents_len / 2;
		let mut visual_rows: Vec<Option<Vec<u16>>> = contents.into_iter().map(Some).collect();
		if contents_len % 2 == 0 {
			visual_rows.insert(middle, None);
		}
		let total = visual_rows.len();
		let mut lines: Vec<Vec<u16>> = Vec::new();
		for (index, content) in visual_rows.iter().enumerate() {
			let delimiter = if index == 0 {
				"⎧"
			} else if index == total - 1 {
				"⎩"
			} else {
				"⎨"
			};
			match content {
				None => lines.push(units_of(delimiter)),
				Some(c) => {
					let mut line = units_of(delimiter);
					line.push(0x20);
					line.extend(c.iter().copied());
					lines.push(line);
				}
			}
		}
		self.ctx.layout_nodes.push(LayoutNode::Matrix {
			lines,
			baseline: middle,
		});
		let index = self.ctx.layout_nodes.len() - 1;
		let mut out = Vec::new();
		push_units(&mut out, LAYOUT_MARKER_START_UNITS);
		push_str(&mut out, &index.to_string());
		push_units(&mut out, LAYOUT_MARKER_END_UNITS);
		Ok(out)
	}

	fn render_matrix(&mut self, environment: &str, body: &[u16]) -> Result<Vec<u16>, String> {
		let mut matrix: Vec<Vec<Vec<u16>>> = Vec::new();
		for row in self.split_environment_rows(body) {
			let cells: Vec<Vec<u16>> = split_units_on(&row, b'&' as u16)
				.into_iter()
				.map(|cell| {
					let rendered = self.render_nested(&cell, false)?;
					Ok(js_trim_units(&rendered).to_vec())
				})
				.collect::<Result<Vec<_>, String>>()?;
			if cells.iter().any(|c| !c.is_empty()) {
				matrix.push(cells);
			}
		}
		let column_count = matrix.iter().map(|row| row.len()).max().unwrap_or(0);
		let column_widths: Vec<usize> = (0..column_count)
			.map(|column| {
				matrix
					.iter()
					.map(|row| {
						let empty: Vec<u16> = Vec::new();
						visible_width(&utf16_to_string(row.get(column).unwrap_or(&empty)))
					})
					.max()
					.unwrap_or(0)
			})
			.collect();
		let mut rows: Vec<Vec<u16>> = Vec::new();
		for row in &matrix {
			let mut line = Vec::new();
			for column in 0..column_count {
				if column > 0 {
					push_str(&mut line, " │ ");
				}
				let empty: Vec<u16> = Vec::new();
				let cell = row.get(column).unwrap_or(&empty).clone();
				line.extend(cell.iter().copied());
				let pad = column_widths
					.get(column)
					.copied()
					.unwrap_or(0)
					.saturating_sub(visible_width(&utf16_to_string(&cell)));
				for _ in 0..pad {
					push_units(&mut line, PROTECTED_SPACE_UNITS);
				}
			}
			rows.push(line);
		}

		let lines: Vec<Vec<u16>> = if matches!(environment, "array" | "matrix" | "smallmatrix") {
			rows
		} else {
			let delimiter: [&str; 6] = match environment {
				"pmatrix" => ["⎛", "⎞", "⎜", "⎟", "⎝", "⎠"],
				"bmatrix" => ["⎡", "⎤", "⎢", "⎥", "⎣", "⎦"],
				"Bmatrix" => ["⎧", "⎫", "⎨", "⎬", "⎩", "⎭"],
				"vmatrix" => ["│", "│", "│", "│", "│", "│"],
				"Vmatrix" => ["║", "║", "║", "║", "║", "║"],
				_ => {
					self.supported = false;
					let mut out = Vec::new();
					for (i, row) in rows.iter().enumerate() {
						if i > 0 {
							out.push(0x0A);
						}
						out.extend(row.iter().copied());
					}
					return Ok(out);
				}
			};
			rows.iter()
				.enumerate()
				.map(|(index, row)| {
					let left = if index == 0 {
						delimiter[0]
					} else if index == rows.len() - 1 {
						delimiter[4]
					} else {
						delimiter[2]
					};
					let right = if index == 0 {
						delimiter[1]
					} else if index == rows.len() - 1 {
						delimiter[5]
					} else {
						delimiter[3]
					};
					let mut line = units_of(left);
					line.push(0x20);
					line.extend(row.iter().copied());
					line.push(0x20);
					push_str(&mut line, right);
					line
				})
				.collect()
		};

		if lines.len() <= 1 {
			return Ok(lines.into_iter().next().unwrap_or_default());
		}
		self.ctx.layout_nodes.push(LayoutNode::Matrix {
			lines,
			baseline: 0,
		});
		let index = self.ctx.layout_nodes.len() - 1;
		let mut out = Vec::new();
		push_units(&mut out, LAYOUT_MARKER_START_UNITS);
		push_str(&mut out, &index.to_string());
		push_units(&mut out, LAYOUT_MARKER_END_UNITS);
		Ok(out)
	}

	fn render_nested(&mut self, source: &[u16], stack_fractions: bool) -> Result<Vec<u16>, String> {
		self.ctx.enter(FRAME_NESTED)?;
		let rendered = {
			let mut nested =
				LatexParser::new(source.to_vec(), &mut *self.ctx, self.display && stack_fractions);
			nested.render()
		};
		self.ctx.exit(FRAME_NESTED);
		match rendered? {
			Some(value) => Ok(value),
			None => {
				self.supported = false;
				Ok(source.to_vec())
			}
		}
	}
}

fn match_limits_modifier(tail: &[u16]) -> Option<(usize, bool)> {
	if tail.first() != Some(&0x5Cu16) {
		return None;
	}
	for (name, is_limits) in [("limits", true), ("nolimits", false)] {
		let len = 1 + name.len();
		if tail.len() >= len && units_eq_ascii(&tail[1..len], name) {
			let next = tail.get(len).copied();
			if !next.map(u_is_ascii_alpha).unwrap_or(false) {
				return Some((len, is_limits));
			}
		}
	}
	None
}

fn is_if_when_for_otherwise(condition: &[u16]) -> bool {
	const ALTERNATIVES: [&[u8]; 4] = [b"if", b"when", b"for", b"otherwise"];
	for word in ALTERNATIVES {
		if condition.len() >= word.len() {
			let head = &condition[..word.len()];
			let ok = head
				.iter()
				.zip(word.iter())
				.all(|(u, b)| u_to_ascii_lower(*u) == *b as u16);
			if ok {
				let next = condition.get(word.len()).copied();
				let is_word = next
					.map(u_is_ascii_word)
					.unwrap_or(false);
				if !is_word {
					return true;
				}
			}
		}
	}
	false
}

fn split_units_on(units: &[u16], sep: u16) -> Vec<Vec<u16>> {
	units.split(|&u| u == sep).map(|p| p.to_vec()).collect()
}

fn replace_leading_brace_group(body: &[u16]) -> Vec<u16> {
	let mut i = 0usize;
	while i < body.len() && unit_is_js_ws(body[i]) {
		i += 1;
	}
	if i < body.len() && body[i] == b'{' as u16 {
		let mut j = i + 1;
		while j < body.len() && body[j] != b'}' as u16 {
			j += 1;
		}
		if j < body.len() {
			return body[j + 1..].to_vec();
		}
	}
	body.to_vec()
}

pub fn render_latex(source: &str, display: bool) -> Result<Option<String>, String> {
	let ctx = LatexCtx {
		layout_nodes: Vec::new(),
		stack_units: 0,
	};
	let rendered = render_latex_units(&utf16_units(source), display, ctx)?;
	Ok(rendered.map(|units| utf16_to_string(&units)))
}

pub fn render_latex_units_of_str(source: &str, display: bool) -> Result<Option<Vec<u16>>, String> {
	let ctx = LatexCtx {
		layout_nodes: Vec::new(),
		stack_units: 0,
	};
	render_latex_units(&utf16_units(source), display, ctx)
}

fn render_latex_units(
	source: &[u16],
	display: bool,
	mut ctx: LatexCtx,
) -> Result<Option<Vec<u16>>, String> {
	let rendered = {
		let mut parser = LatexParser::new(source.to_vec(), &mut ctx, display);
		parser.render()?
	};
	let Some(rendered) = rendered else {
		return Ok(None);
	};
	if ctx.layout_nodes.is_empty() {
		return Ok(Some(replace_protected_space(&rendered)));
	}
	let layout = render_layout(&rendered, &ctx.layout_nodes);
	let min_indent: Option<usize> = layout
		.lines
		.iter()
		.filter(|line| !js_trim_units(&utf16_units(line)).is_empty())
		.map(|line| {
			let units = utf16_units(line);
			units.len() - js_trim_start_units(&units).len()
		})
		.min();
	let mut joined = Vec::new();
	for (index, line) in layout.lines.iter().enumerate() {
		if index > 0 {
			joined.push(0x0A);
		}
		let units = utf16_units(line);
		let sliced = match min_indent {
			Some(indent) => js_slice(&units, indent as i64, i64::MAX),
			None => Vec::new(),
		};
		joined.extend(sliced);
	}
	let joined = js_trim_end_units(&joined);
	Ok(Some(replace_protected_space(&joined)))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn render(src: &str) -> Option<String> {
		render_latex(src, false).expect("no stack err")
	}

	fn render_display(src: &str) -> Option<String> {
		render_latex(src, true).expect("no stack err")
	}

	fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
		std::thread::Builder::new()
			.stack_size(256 * 1024 * 1024)
			.spawn(f)
			.expect("spawn")
			.join()
			.expect("join")
	}

	#[test]
	fn marker_unit_constants_match_encode_utf16() {
		for (cp, units) in [
			(0xF0000u32, LAYOUT_MARKER_START_UNITS),
			(0xF0001, LAYOUT_MARKER_END_UNITS),
			(0xF0002, PROTECTED_SPACE_UNITS),
			(0xF0004, NAMED_OPERATOR_START_UNITS),
			(0xF0005, NAMED_OPERATOR_END_UNITS),
		] {
			let expect: Vec<u16> = char::from_u32(cp).unwrap().encode_utf16(&mut [0u16; 2]).to_vec();
			assert_eq!(expect, units, "U+{cp:X}");
		}
	}

	#[test]
	fn basic_inline_math() {
		assert_eq!(render("x^2").as_deref(), Some("x²"));
		assert_eq!(render("x_i").as_deref(), Some("xᵢ"));
		assert_eq!(render("x_i^2").as_deref(), Some("xᵢ²"));
		assert_eq!(render("x^{10}").as_deref(), Some("x¹⁰"));
		assert_eq!(render("a_{ij}").as_deref(), Some("aᵢⱼ"));
		assert_eq!(render("e^{i\\pi}").as_deref(), Some("e^(iπ)"));
	}

	#[test]
	fn fractions_inline_and_display() {
		assert_eq!(render("\\frac{a}{b}").as_deref(), Some("a/b"));
		assert_eq!(render("\\frac{a+b}{c-d}").as_deref(), Some("(a+b)/(c-d)"));
		assert_eq!(render("\\frac12").as_deref(), Some("1/2"));
		assert_eq!(render("\\frac{x}{y}^2").as_deref(), Some("x/y²"));
		assert_eq!(render("\\frac{\\frac{a}{b}}{c}").as_deref(), Some("(a/b)/c"));
		let stacked = render_display("\\frac{a}{b} + \\frac{c}{d}").expect("exists");
		assert_eq!(stacked, "a   c\n─ + ─\nb   d");
	}

	#[test]
	fn greek_and_symbols() {
		assert_eq!(render("\\alpha\\beta\\gamma").as_deref(), Some("αβγ"));
		assert_eq!(render("\\Alpha"), None);
		assert_eq!(render("\\pi r^2").as_deref(), Some("π r²"));
		assert_eq!(render("a \\times b").as_deref(), Some("a × b"));
		assert_eq!(render("x \\leq y").as_deref(), Some("x ≤ y"));
		assert_eq!(render("\\infty").as_deref(), Some("∞"));
	}

	#[test]
	fn named_operators_and_limits() {
		assert_eq!(render("\\sin x").as_deref(), Some("sin x"));
		assert_eq!(render("\\log_2 n").as_deref(), Some("log₂ n"));
		assert_eq!(render("\\lim_{x \\to 0}").as_deref(), Some("lim[x→0]"));
		assert_eq!(render("\\argmax_x").as_deref(), Some("argmax[x]"));
		assert_eq!(render("\\operatorname{sgn}(x)").as_deref(), Some("sgn (x)"));
		assert_eq!(
			render("\\operatorname*{argmin}_x").as_deref(),
			Some("argmin[x]")
		);
	}

	#[test]
	fn display_limits_stack_vertically() {
		assert_eq!(
			render_display("\\sum_{i=0}^{n}").as_deref(),
			Some(" n\n ∑\ni=0")
		);
		assert_eq!(render("\\sum_{i=1}^n").as_deref(), Some("∑ᵢ₌₁ⁿ"));
		assert_eq!(render_display("\\lim_{x\\to0}").as_deref(), Some("lim\nx→0"));
		assert_eq!(render_display("\\int_0^\\infty").as_deref(), Some("∞\n∫\n0"));
	}

	#[test]
	fn not_and_negations() {
		assert_eq!(render("\\not=").as_deref(), Some("≠"));
		assert_eq!(render("\\not\\in").as_deref(), Some("∉"));
		assert_eq!(render("\\not<").as_deref(), Some("≮"));
		assert_eq!(render("\\not x").as_deref(), Some("x̸"));
		assert_eq!(render("\\not\\exists").as_deref(), Some("∄"));
	}

	#[test]
	fn accents_mathbb_text() {
		assert_eq!(render("\\hat{x}").as_deref(), Some("x̂"));
		assert_eq!(render("\\bar{y}").as_deref(), Some("y̅"));
		assert_eq!(render("\\widehat{AB}").as_deref(), Some("widehat(AB)"));
		assert_eq!(render("\\overline{x}").as_deref(), Some("x̅"));
		assert_eq!(render("\\mathbb{R}").as_deref(), Some("ℝ"));
		assert_eq!(render("\\mathbb{NQZ}").as_deref(), Some("ℕℚℤ"));
		assert_eq!(render("\\mathbb{abc}").as_deref(), Some("abc"));
		assert_eq!(render("\\text{a b}").as_deref(), Some("a b"));
		assert_eq!(render("\\mathrm{d}x").as_deref(), Some("dx"));
	}

	#[test]
	fn matrices_and_cases() {
		assert_eq!(
			render("\\begin{matrix}a&b\\\\c&d\\end{matrix}").as_deref(),
			Some("a │ b\nc │ d")
		);
		assert_eq!(
			render("\\begin{pmatrix}1&2\\\\3&4\\end{pmatrix}").as_deref(),
			Some("⎛ 1 │ 2 ⎞\n⎝ 3 │ 4 ⎠")
		);
		assert_eq!(
			render("\\begin{cases}x & x>0\\\\ -x & x\\le 0\\end{cases}").as_deref(),
			Some("⎧ x  if x > 0\n⎨\n⎩ -x if x ≤ 0")
		);
		assert_eq!(
			render("\\begin{aligned}a&=b\\\\c&=d\\end{aligned}").as_deref(),
			Some("a = b\nc = d")
		);
		assert_eq!(
			render("\\begin{alignat}{2}a&=b\\\\c&=d\\end{alignat}").as_deref(),
			Some("a = b\nc = d")
		);
		assert_eq!(
			render("\\begin{vmatrix}a\\\\b\\end{vmatrix}").as_deref(),
			Some("│ a │\n│ b │")
		);
	}

	#[test]
	fn hostiles_return_undefined() {
		assert_eq!(render("\\frac{a}{"), None);
		assert_eq!(render("\\frac{a}"), None);
		assert_eq!(render("{a"), None);
		assert_eq!(render("a}"), None);
		assert_eq!(render("\\unknown"), None);
		assert_eq!(render("\\unknown{x}"), None);
		assert_eq!(render("\\foo\\bar"), None);
		assert_eq!(render("x^"), None);
		assert_eq!(render("\\sqrt["), None);
		assert_eq!(render("\\begin"), None);
		assert_eq!(render("\\begin{nope}x\\end{nope}"), None);
		assert_eq!(render("\\begin{matrix}a\\end{bmatrix}"), None);
		assert_eq!(render("\\end{matrix}"), None);
		assert_eq!(render("}}"), None);
		assert_eq!(render("\\ö"), None);
	}

	#[test]
	fn quirk_double_caret_and_pua_user_input() {
		assert_eq!(render("x^^y").as_deref(), Some("x^^y"));
		assert_eq!(render("x__y").as_deref(), Some("x__y"));
		assert_eq!(render("^x").as_deref(), Some("ˣ"));
		assert_eq!(
			render("\u{f0000}5\u{f0001}").as_deref(),
			Some("\u{f0000}5\u{f0001}")
		);
		assert_eq!(render("sin\u{f0004}x\u{f0005}+t").as_deref(), Some("sin x+t"));
	}

	#[test]
	fn spacing_and_whitespace_rules() {
		assert_eq!(render("a  b").as_deref(), Some("a b"));
		assert_eq!(render("a\tb").as_deref(), Some("a b"));
		assert_eq!(render("a\nb").as_deref(), Some("a b"));
		assert_eq!(render("a=b").as_deref(), Some("a = b"));
		assert_eq!(render("a<=b").as_deref(), Some("a < = b"));
		assert_eq!(render("=x").as_deref(), Some("= x"));
		assert_eq!(render("").as_deref(), Some(""));
		assert_eq!(render(" ").as_deref(), Some(""));
		assert_eq!(render("a&b").as_deref(), Some("ab"));
		assert_eq!(render("a~b").as_deref(), Some("a b"));
		assert_eq!(render("f\\:g\\;h\\,i").as_deref(), Some("f g h i"));
		assert_eq!(render("a \\! b").as_deref(), Some("a b"));
	}

	#[test]
	fn script_layout_marker_flow() {
		assert_eq!(render_display("x^{2}_{ij}").as_deref(), Some("x²ᵢⱼ"));
		assert_eq!(render("x^{2}_{ij}").as_deref(), Some("x²ᵢⱼ"));
		let out = render_display("x^{x^{2}}").expect("exists");
		assert_eq!(out.lines().count(), 3, "{out:?}");
	}

	#[test]
	fn sqrt_variants() {
		assert_eq!(render("\\sqrt{x}").as_deref(), Some("√x"));
		assert_eq!(render("\\sqrt[3]{x}").as_deref(), Some("∛x"));
		assert_eq!(render("\\sqrt[4]{2}").as_deref(), Some("∜2"));
		assert_eq!(render("\\sqrt[5]{x}").as_deref(), Some("⁵√x"));
		assert_eq!(render("\\sqrt{}").as_deref(), Some("√()"));
	}

	#[test]
	fn overset_underset_mod_binom_boxed() {
		assert_eq!(render("\\stackrel{a}{b}").as_deref(), Some("bᵃ"));
		assert_eq!(render("\\underset{x}{\\min}").as_deref(), Some("minₓ"));
		assert_eq!(render("a \\mod b").as_deref(), Some("a mod b"));
		assert_eq!(render("a \\pmod{n}").as_deref(), Some("a (mod n)"));
		assert_eq!(render("a \\pod{n}").as_deref(), Some("a (n)"));
		assert_eq!(render("\\binom{n}{k}").as_deref(), Some("(n choose k)"));
		assert_eq!(render("\\boxed{x+1}").as_deref(), Some("[x+1]"));
	}

	#[test]
	fn stack_depth_guard_frac_chain() {
		with_big_stack(|| {
			let src = format!("\\frac{}{{a}}{{b}}", "\\frac".repeat(16000));
			let result = render_latex(&src, true);
			assert!(result.is_ok(), "16000 levels must pass guard: {:?}", result.err());
			let src = format!("\\frac{}{{a}}{{b}}", "\\frac".repeat(18000));
			let err = render_latex(&src, true).expect_err("must hit guard");
			assert_eq!(err, JSC_STACK_MSG);
		});
	}

	#[test]
	fn stack_depth_guard_brace_chain() {
		with_big_stack(|| {
			let ok_src = format!("{}x{}", "{".repeat(32000), "}".repeat(32000));
			assert_eq!(render(&ok_src).as_deref(), Some("x"));
			let err_src = format!("{}x", "{".repeat(36000));
			let err = render_latex(&err_src, false).expect_err("must hit guard");
			assert_eq!(err, JSC_STACK_MSG);
		});
	}
}
