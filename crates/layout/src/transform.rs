//! CSS transform functions that can be resolved without an element or a viewport.
use cssparser::{ParseError, Parser, Token};

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Number,
    Length,
    Angle,
    Scale,
}

fn absolute_length(unit: &str) -> Option<f64> {
    Some(match unit {
        "px" => 1.,
        "in" => 96.,
        "cm" => 96. / 2.54,
        "mm" => 96. / 25.4,
        "q" => 96. / 101.6,
        "pt" => 96. / 72.,
        "pc" => 16.,
        _ => return None,
    })
}

fn argument(p: &mut Parser<'_>, expected: Unit) -> Option<f64> {
    p.skip_whitespace();
    let start = p.position();
    let token = p.next().ok()?.clone();
    let raw = p.slice_from(start);
    // cssparser's numeric value is f32; matrix components are unrestricted doubles.
    let numeric = || {
        let bytes = raw.as_bytes();
        let mut i = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
        }
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            let j = i + 1 + usize::from(matches!(bytes.get(i + 1), Some(b'+' | b'-')));
            if bytes.get(j).is_some_and(u8::is_ascii_digit) {
                i = j + 1;
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
            }
        }
        raw[..i].parse::<f64>().ok()
    };
    let n = match token {
        Token::Number { .. } => {
            let n = numeric()?;
            if n != 0. && (expected == Unit::Angle || expected == Unit::Length) {
                return None;
            }
            n
        }
        Token::Percentage { .. } if expected == Unit::Scale => numeric()? / 100.,
        Token::Dimension { unit, .. } => {
            let unit = unit.to_ascii_lowercase();
            let factor = match expected {
                Unit::Length => absolute_length(&unit)?,
                Unit::Angle => match unit.as_str() {
                    "deg" => 1.,
                    "grad" => 0.9,
                    "turn" => 360.,
                    "rad" => 180. / std::f64::consts::PI,
                    _ => return None,
                },
                _ => return None,
            };
            numeric()? * factor
        }
        Token::Function(_) => {
            p.parse_nested_block::<_, _, ()>(|args| {
                while args.next_including_whitespace_and_comments().is_ok() {}
                Ok(())
            })
            .ok()?;
            let (v, power, angle) =
                super::evaluate_css_math_double(p.slice_from(start), |token| {
                    let num = token.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
                    let unit = &token[num.len()..];
                    if expected == Unit::Scale && unit == "%" {
                        return Some((num.parse::<f64>().ok()? / 100., 0));
                    }
                    Some((num.parse::<f64>().ok()? * absolute_length(unit)?, 1))
                })?;
            match (expected, power, angle) {
                (Unit::Number | Unit::Scale, 0, 0) | (Unit::Length, 1, 0) => v,
                (Unit::Angle, 0, 1) => v.to_degrees(),
                _ => return None,
            }
        }
        _ => return None,
    };
    n.is_finite().then_some(n)
}

fn arguments<'i>(name: &str, p: &mut Parser<'i>) -> Result<Vec<f64>, ParseError<()>> {
    use Unit::{Angle as A, Length as L, Number as N, Scale as S};
    let (minimum, kinds): (usize, &[Unit]) = match name {
        "matrix" => (6, &[N; 6]),
        "matrix3d" => (16, &[N; 16]),
        "translate" => (1, &[L, L]),
        "translatex" | "translatey" | "translatez" => (1, &[L]),
        "translate3d" => (3, &[L; 3]),
        "scale" => (1, &[S, S]),
        "scalex" | "scaley" | "scalez" => (1, &[S]),
        "scale3d" => (3, &[S; 3]),
        "rotate" | "rotatex" | "rotatey" | "rotatez" | "skewx" | "skewy" => (1, &[A]),
        "rotate3d" => (4, &[N, N, N, A]),
        "skew" => (1, &[A, A]),
        "perspective" => {
            if p.try_parse(|p| p.expect_ident_matching("none")).is_ok() {
                return Ok(vec![]);
            }
            (1, &[L])
        }
        _ => return Err(ParseError::custom(())),
    };
    let mut args = Vec::with_capacity(kinds.len());
    for &kind in kinds {
        if !args.is_empty() {
            if p.is_exhausted() {
                break;
            }
            p.expect_comma()?;
        }
        args.push(argument(p, kind).ok_or_else(|| ParseError::custom(()))?);
    }
    if args.len() < minimum || (name == "perspective" && args[0] < 0.) {
        return Err(ParseError::custom(()));
    }
    Ok(args)
}

pub fn parse_absolute_transform(raw: &str) -> Option<Vec<(String, Vec<f64>)>> {
    let mut p = Parser::new(raw);
    let mut list = Vec::new();
    if raw.is_empty() {
        return Some(list);
    }
    if p.try_parse(|p| p.expect_ident_matching("none")).is_ok() {
        return p.is_exhausted().then_some(list);
    }
    while !p.is_exhausted() {
        let name = p.expect_function().ok()?.to_ascii_lowercase();
        let args = p.parse_nested_block(|p| arguments(&name, p)).ok()?;
        list.push((name, args));
    }
    (!list.is_empty()).then_some(list)
}
