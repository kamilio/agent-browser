use crate::DocumentMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlDoctypeToken {
    pub name: Option<String>,
    pub public_id: Option<String>,
    pub system_id: Option<String>,
    pub force_quirks: bool,
}

pub fn read_html_doctype(source: &str) -> HtmlDoctypeToken {
    let source = source.trim_start_matches(html_space);
    if !source
        .as_bytes()
        .get(..9)
        .is_some_and(|s| s.eq_ignore_ascii_case(b"<!doctype"))
    {
        return parse_body("", false);
    }
    let rest = &source[9..];
    let close = rest.find('>');
    let body = crate::html::normalize_html_input(&rest[..close.unwrap_or(rest.len())]);
    parse_body(&body, close.is_some())
}

fn html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n' | '\x0c')
}

// The first '>' ends the declaration even inside a quoted identifier.
pub(super) fn parse_body(body: &str, closed: bool) -> HtmlDoctypeToken {
    let body = crate::html::replace_nulls(body);
    let body = body.trim_start_matches(html_space);
    let end = body.find(html_space).unwrap_or(body.len());
    let mut token = HtmlDoctypeToken {
        name: (end != 0).then(|| body[..end].to_ascii_lowercase()),
        public_id: None,
        system_id: None,
        force_quirks: true,
    };
    let mut rest = body[end..].trim_start_matches(html_space);
    if rest.is_empty() {
        token.force_quirks = end == 0 || !closed;
        return token;
    }
    let Some(keyword) = rest.as_bytes().get(..6) else {
        return token;
    };
    let public = keyword.eq_ignore_ascii_case(b"public");
    if !public && !keyword.eq_ignore_ascii_case(b"system") {
        return token;
    }
    rest = rest[6..].trim_start_matches(html_space);
    let mut target = if public {
        &mut token.public_id
    } else {
        &mut token.system_id
    };
    loop {
        let Some(&quote @ (b'"' | b'\'')) = rest.as_bytes().first() else {
            return token;
        };
        rest = &rest[1..];
        let Some(end) = rest.find(char::from(quote)) else {
            *target = Some(rest.to_owned());
            return token;
        };
        *target = Some(rest[..end].to_owned());
        rest = rest[end + 1..].trim_start_matches(html_space);
        if rest.is_empty() {
            token.force_quirks = !closed;
            return token;
        }
        if token.system_id.is_some() {
            // Trailing garbage after a complete system identifier is ignored,
            // including when the bogus-doctype state reaches EOF.
            token.force_quirks = false;
            return token;
        }
        target = &mut token.system_id;
    }
}

// HTML's initial insertion mode: https://html.spec.whatwg.org/#the-initial-insertion-mode
pub fn resolve_doctype_mode(
    name: &str,
    public_id: Option<&str>,
    system_id: Option<&str>,
    force_quirks: bool,
) -> DocumentMode {
    if force_quirks || !name.eq_ignore_ascii_case("html") {
        return DocumentMode::Quirks;
    }
    let system = system_id.unwrap_or_default();
    if system.eq_ignore_ascii_case("http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd") {
        return DocumentMode::Quirks;
    }
    let Some(public) = public_id.filter(|s| !s.is_empty()) else {
        return DocumentMode::NoQuirks;
    };
    let starts = |prefix: &str| {
        public
            .as_bytes()
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix.as_bytes()))
    };
    if starts("-//W3C//DTD HTML 4.01 Frameset//") || starts("-//W3C//DTD HTML 4.01 Transitional//")
    {
        return if system.is_empty() {
            DocumentMode::Quirks
        } else {
            DocumentMode::LimitedQuirks
        };
    }
    if starts("-//W3C//DTD XHTML 1.0 Frameset//") || starts("-//W3C//DTD XHTML 1.0 Transitional//")
    {
        return DocumentMode::LimitedQuirks;
    }
    if [
        "-//W3O//DTD W3 HTML Strict 3.0//EN//",
        "-/W3C/DTD HTML 4.0 Transitional/EN",
        "HTML",
    ]
    .iter()
    .any(|id| public.eq_ignore_ascii_case(id))
        || QUIRKS_PREFIXES.iter().any(|prefix| starts(prefix))
    {
        return DocumentMode::Quirks;
    }
    DocumentMode::NoQuirks
}

const QUIRKS_PREFIXES: &[&str] = &[
    "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
    "-//as//dtd html 3.0 aswedit + extensions//",
    "-//ietf//dtd html 2.0 level 1//",
    "-//ietf//dtd html 2.0 level 2//",
    "-//ietf//dtd html 2.0 strict level 1//",
    "-//ietf//dtd html 2.0 strict level 2//",
    "-//ietf//dtd html 2.0 strict//",
    "-//ietf//dtd html 2.0//",
    "-//ietf//dtd html 2.1e//",
    "-//ietf//dtd html 3.0//",
    "-//ietf//dtd html 3.2 final//",
    "-//ietf//dtd html 3.2//",
    "-//ietf//dtd html 3//",
    "-//ietf//dtd html level 0//",
    "-//ietf//dtd html level 1//",
    "-//ietf//dtd html level 2//",
    "-//ietf//dtd html level 3//",
    "-//ietf//dtd html strict level 0//",
    "-//ietf//dtd html strict level 1//",
    "-//ietf//dtd html strict level 2//",
    "-//ietf//dtd html strict level 3//",
    "-//ietf//dtd html strict//",
    "-//ietf//dtd html//",
    "-//metrius//dtd metrius presentational//",
    "-//microsoft//dtd internet explorer 2.0 html strict//",
    "-//microsoft//dtd internet explorer 2.0 html//",
    "-//microsoft//dtd internet explorer 2.0 tables//",
    "-//microsoft//dtd internet explorer 3.0 html strict//",
    "-//microsoft//dtd internet explorer 3.0 html//",
    "-//microsoft//dtd internet explorer 3.0 tables//",
    "-//netscape comm. corp.//dtd html//",
    "-//netscape comm. corp.//dtd strict html//",
    "-//o'reilly and associates//dtd html 2.0//",
    "-//o'reilly and associates//dtd html extended 1.0//",
    "-//o'reilly and associates//dtd html extended relaxed 1.0//",
    "-//softquad software//dtd hotmetal pro 6.0::19990601::extensions to html 4.0//",
    "-//softquad//dtd hotmetal pro 4.0::19971010::extensions to html 4.0//",
    "-//spyglass//dtd html 2.0 extended//",
    "-//sq//dtd html 2.0 hotmetal + extensions//",
    "-//sun microsystems corp.//dtd hotjava html//",
    "-//sun microsystems corp.//dtd hotjava strict html//",
    "-//w3c//dtd html 3 1995-03-24//",
    "-//w3c//dtd html 3.2 draft//",
    "-//w3c//dtd html 3.2 final//",
    "-//w3c//dtd html 3.2//",
    "-//w3c//dtd html 3.2s draft//",
    "-//w3c//dtd html 4.0 frameset//",
    "-//w3c//dtd html 4.0 transitional//",
    "-//w3c//dtd html experimental 19960712//",
    "-//w3c//dtd html experimental 970421//",
    "-//w3c//dtd w3 html//",
    "-//w3o//dtd w3 html 3.0//",
    "-//webtechs//dtd mozilla html 2.0//",
    "-//webtechs//dtd mozilla html//",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_identifiers_and_bogus_suffixes_preserve_token_state() {
        let t = read_html_doctype("<!dOcTyPe HtMl PUBLIC'Case\r\nX' \"\0&amp;\">");
        assert_eq!(t.name.as_deref(), Some("html"));
        assert_eq!(t.public_id.as_deref(), Some("Case\nX"));
        assert_eq!(t.system_id.as_deref(), Some("�&amp;"));
        assert!(!t.force_quirks);
        for (source, public, system, force) in [
            ("<!DOCTYPE html PUBLIC ''>", Some(""), None, false),
            ("<!DOCTYPE html SYSTEM '", None, Some(""), true),
            ("<!DOCTYPE html PUBLIC 'x>text", Some("x"), None, true),
            ("<!DOCTYPE html PUBLIC 'x' invalid>", Some("x"), None, true),
            ("<!DOCTYPE html SYSTEM 'x'", None, Some("x"), true),
            ("<!DOCTYPE html SYSTEM 'x' invalid", None, Some("x"), false),
        ] {
            let t = read_html_doctype(source);
            assert_eq!(
                (
                    t.public_id.as_deref(),
                    t.system_id.as_deref(),
                    t.force_quirks
                ),
                (public, system, force),
                "{source}"
            );
        }
        assert_eq!(
            read_html_doctype("<!doctype html\u{a0}X>").name.as_deref(),
            Some("html\u{a0}x")
        );
    }
}
