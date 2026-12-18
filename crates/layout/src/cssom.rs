//! Structured CSS rules for script-facing CSSOM. The cascade and CSSOM share
//! the same token boundaries; declarations keep their position around nesting.
use crate::style::{css_block_end, css_rule_boundary, parse_declarations, strip_css_comments};

#[derive(Debug)]
pub struct Rule {
    pub kind: u32,
    pub header: String,
    pub declarations: String,
    pub children: Vec<Rule>,
}

pub fn selector(source: &str, nested: bool) -> Option<String> {
    let clean = strip_css_comments(source);
    let clean = clean.trim();
    if clean.is_empty() {
        return None;
    }
    // Validate nesting with the same selector parser used by the cascade.
    let parsed = if nested {
        super::style::nested_selector(clean, "*")
    } else {
        clean.to_owned()
    };
    agent_browser_dom::parse_selector_list(&parsed).ok()?;
    Some(
        super::style::split_top_level_commas(clean)
            .into_iter()
            .map(|part| {
                let part = part.trim();
                let mut quote = None;
                let mut escaped = false;
                let mut nesting = false;
                for c in part.chars() {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if let Some(q) = quote {
                        if c == q {
                            quote = None;
                        }
                    } else if matches!(c, '\'' | '"') {
                        quote = Some(c);
                    } else if c == '&' {
                        nesting = true;
                    }
                }
                if nested && !nesting {
                    format!("& {part}")
                } else {
                    part.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join(", "),
    )
}

pub fn rules(source: &str, nested: bool) -> Vec<Rule> {
    contents(source, nested, false, 0).1
}

pub fn single_rule(source: &str, nested: bool) -> Option<Rule> {
    let clean = strip_css_comments(source);
    let clean = clean.trim();
    let (boundary, delimiter) = css_rule_boundary(clean, 0)?;
    let end = if delimiter == b';' {
        boundary + 1
    } else {
        css_block_end(clean, boundary).1
    };
    if !clean[end..].trim().is_empty() {
        return None;
    }
    let mut parsed = rules(clean, nested);
    (parsed.len() == 1).then(|| parsed.remove(0))
}

fn contents(source: &str, nested: bool, leading: bool, depth: usize) -> (String, Vec<Rule>) {
    if depth > 128 {
        return (String::new(), Vec::new());
    }
    let mut rules = Vec::new();
    let mut declarations = String::new();
    let mut pos = 0;
    let mut pending = 0;
    while let Some((boundary, delimiter)) = css_rule_boundary(source, pos) {
        let start = pos;
        let header = strip_css_comments(&source[pos..boundary]);
        let header = header.trim();
        pos = boundary + 1;
        if delimiter == b';' {
            if header.starts_with('@') {
                flush(
                    &source[pending..start],
                    nested,
                    leading,
                    &mut declarations,
                    &mut rules,
                );
                pending = pos;
                if header
                    .get(..6)
                    .is_some_and(|s| s.eq_ignore_ascii_case("@layer"))
                {
                    rules.push(Rule {
                        kind: 17,
                        header: header.to_owned(),
                        declarations: String::new(),
                        children: vec![],
                    });
                } else if header
                    .get(..7)
                    .is_some_and(|s| s.eq_ignore_ascii_case("@import"))
                {
                    rules.push(Rule {
                        kind: 3,
                        header: header.to_owned(),
                        declarations: String::new(),
                        children: vec![],
                    });
                }
            } else if !nested {
                pending = pos;
            }
            continue;
        }
        let (body_end, end) = css_block_end(source, boundary);
        let body = &source[boundary + 1..body_end];
        pos = end;
        if nested
            && header.split_once(':').is_some_and(|(name, _)| {
                crate::css_variables::identifier(name).is_some_and(|s| s.starts_with("--"))
            })
        {
            continue;
        }
        flush(
            &source[pending..start],
            nested,
            leading,
            &mut declarations,
            &mut rules,
        );
        pending = pos;
        let at_name = header
            .split(|c: char| c.is_ascii_whitespace() || c == '(')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let kind = match at_name.as_str() {
            "@media" => 4,
            "@supports" => 12,
            "@layer" => 18,
            "@container" => 0x100,
            "@scope" => 0x101,
            "@font-face" => 5,
            "@keyframes" | "@-webkit-keyframes" => 7,
            _ if header.starts_with('@') => continue,
            _ => 1,
        };
        let header = if kind == 1 {
            let Some(selector) = selector(header, nested) else {
                continue;
            };
            selector
        } else {
            header.to_owned()
        };
        let (decls, children) = if kind == 5 || kind == 7 {
            (body.to_owned(), vec![])
        } else {
            contents(body, nested || kind == 1, kind == 1, depth + 1)
        };
        rules.push(Rule {
            kind,
            header,
            declarations: decls,
            children,
        });
    }
    flush(
        &source[pending..],
        nested,
        leading,
        &mut declarations,
        &mut rules,
    );
    (declarations, rules)
}

fn flush(
    text: &str,
    nested: bool,
    leading: bool,
    declarations: &mut String,
    rules: &mut Vec<Rule>,
) {
    if !nested || parse_declarations(text).is_empty() {
        return;
    }
    if leading && rules.is_empty() {
        declarations.push_str(text);
    } else {
        rules.push(Rule {
            kind: 0,
            header: String::new(),
            declarations: text.to_owned(),
            children: vec![],
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_rules_keep_declarations_and_component_blocks_in_order() {
        let rules = rules(
            r#"/* comment */ .a { --x: { a: '}' }; color: red; @media (width > 0px) { color: blue; & .b { height: 3px } color: green } color: orange; }"#,
            false,
        );
        assert_eq!(rules.len(), 1);
        let rule = &rules[0];
        assert!(rule.declarations.contains("--x: { a: '}' }"));
        assert_eq!(
            rule.children.iter().map(|r| r.kind).collect::<Vec<_>>(),
            [4, 0]
        );
        assert_eq!(
            rule.children[0]
                .children
                .iter()
                .map(|r| r.kind)
                .collect::<Vec<_>>(),
            [0, 1, 0]
        );
        assert_eq!(rule.children[1].declarations.trim(), "color: orange;");
    }
    #[test]
    fn statements_comments_escapes_and_eof_blocks() {
        let rules = rules(
            r#"@layer a,b; @layer a { .a\{ { content: "};"; --x: {nested: {v}} } } .b { width: 1px"#,
            false,
        );
        assert_eq!(
            rules.iter().map(|r| r.kind).collect::<Vec<_>>(),
            [17, 18, 1]
        );
        assert_eq!(rules[1].children.len(), 1);
        assert_eq!(rules[2].declarations.trim(), "width: 1px");
    }
}
