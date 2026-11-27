pub fn to_codemode_identifier(name: &str) -> String {
    let mut identifier = String::new();
    for c in name.chars() {
        let valid = if identifier.is_empty() {
            crate::jscompat::is_identifier_start(c)
        } else {
            crate::jscompat::is_identifier_continue(c)
        };
        identifier.push(if valid { c } else { '_' });
    }
    if identifier.is_empty() {
        "_".to_string()
    } else {
        identifier
    }
}

#[cfg(test)]
mod tests {
    use super::to_codemode_identifier;

    #[test]
    fn docstring_identifier_examples() {
        assert_eq!(to_codemode_identifier("mcp__docs__search"), "mcp__docs__search");
        assert_eq!(to_codemode_identifier("my-tool"), "my_tool");
    }

    #[test]
    fn cases_edge() {
        assert_eq!(to_codemode_identifier(""), "_");
        assert_eq!(to_codemode_identifier("9lives"), "_lives");
        assert_eq!(to_codemode_identifier("$ok_1"), "$ok_1");
        assert_eq!(to_codemode_identifier("a b$c"), "a_b$c");
    }
}
