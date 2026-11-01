use crate::color_mix::{color_space, converted};
use color::{ColorSpaceTag as Space, DynamicColor, Flags, Missing};

pub(super) fn after_from(args: &str) -> Option<&str> {
    let args = args.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let (prefix, rest) = args.split_at_checked(4)?;
    (prefix.eq_ignore_ascii_case("from") && rest.as_bytes().first()?.is_ascii_whitespace())
        .then_some(rest)
}

// Consume a channel or origin as one CSS component, including nested functions.
fn component<'a>(input: &mut &'a str) -> Option<&'a str> {
    let s = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let mut depth = 0usize;
    let mut end = s.len();
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => {
                depth += 1;
                if depth > 32 {
                    return None;
                }
            }
            b')' => depth = depth.checked_sub(1)?,
            _ if depth == 0 && (b == b'/' || b.is_ascii_whitespace()) => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    if end == 0 || depth != 0 {
        return None;
    }
    *input = &s[end..];
    Some(&s[..end])
}

pub(super) fn parse(
    name: &str,
    mut args: &str,
    current: Option<&str>,
    depth: usize,
) -> Option<DynamicColor> {
    let origin = crate::style::color_value(component(&mut args)?, current, depth)?;
    let name = name.to_ascii_lowercase();
    let rgb = matches!(name.as_str(), "rgb" | "rgba");
    let space = match name.as_str() {
        "rgb" | "rgba" => Space::Srgb,
        "hsl" | "hsla" => Space::Hsl,
        "color" => {
            let s = color_space(&component(&mut args)?.to_ascii_lowercase())?;
            if matches!(
                s,
                Space::Hsl | Space::Hwb | Space::Lab | Space::Oklab | Space::Lch | Space::Oklch
            ) {
                return None;
            }
            s
        }
        "hwb" | "lab" | "lch" | "oklab" | "oklch" => color_space(&name)?,
        _ => return None,
    };
    let origin = converted(origin, space);
    let names = match space {
        Space::Hsl => *b"hsl",
        Space::Hwb => *b"hwb",
        Space::Lab | Space::Oklab => *b"lab",
        Space::Lch | Space::Oklch => *b"lch",
        Space::XyzD65 | Space::XyzD50 => *b"xyz",
        _ => *b"rgb",
    };
    let base = match space {
        Space::Hsl | Space::Hwb => [0., 100., 100.],
        Space::Lab => [100., 125., 125.],
        Space::Lch => [100., 150., 0.],
        Space::Oklab => [1., 0.4, 0.4],
        Space::Oklch => [1., 0.4, 0.],
        _ if rgb => [255.; 3],
        _ => [1.; 3],
    };
    let scale = |i| if rgb && i < 3 { 255.0 } else { 1.0 };
    let channel = |s: &str| {
        if s.eq_ignore_ascii_case("alpha") {
            Some(3)
        } else {
            names
                .iter()
                .position(|&c| s.len() == 1 && c.eq_ignore_ascii_case(&s.as_bytes()[0]))
        }
    };
    let mut missing = Missing::EMPTY;
    let mut values = [0.; 4];
    for i in 0..4 {
        let token = if i == 3 {
            let rest = args.trim();
            if rest.is_empty() {
                "alpha"
            } else {
                args = rest.strip_prefix('/')?;
                component(&mut args)?
            }
        } else {
            component(&mut args)?
        };
        if token.eq_ignore_ascii_case("none") {
            missing.insert(i);
            continue;
        }
        if let Some(j) = channel(token) {
            if origin.flags.missing().contains(j) {
                missing.insert(i);
            }
            values[i] = origin.components[j] * scale(j) / scale(i);
        } else {
            let pct = base.get(i).copied().unwrap_or(1.);
            let percent = |s: &str| {
                (pct != 0.).then_some(crate::css_number(s.strip_suffix('%')?)? / 100. * pct)
            };
            let (mut n, power, angles) = if token.contains('(') {
                crate::evaluate_css_math(token, |s| {
                    channel(s)
                        .map(|j| (origin.components[j] * scale(j), 0))
                        .or_else(|| percent(s).map(|v| (v, 1)))
                })?
            } else {
                let lower = token.to_ascii_lowercase();
                if let Some(rad) = crate::css_angle_radians(&lower) {
                    (rad, 0, 1)
                } else {
                    (percent(&lower).or_else(|| crate::css_number(&lower))?, 0, 0)
                }
            };
            if angles != 0 {
                if pct != 0. || angles != 1 || power != 0 {
                    return None;
                }
                n = n.to_degrees();
            }
            if !matches!(power, 0 | 1) || !n.is_finite() {
                return None;
            }
            values[i] = n / scale(i);
        }
        if i == 3 {
            values[i] = values[i].clamp(0., 1.);
        } else if i == 0 && matches!(space, Space::Lab | Space::Lch | Space::Oklab | Space::Oklch) {
            values[i] = values[i].clamp(0., base[0]);
        } else if names[i] == b'c' || names[i] == b's' {
            values[i] = values[i].max(0.);
        } else if names[i] == b'h' {
            values[i] = values[i].rem_euclid(360.);
        }
    }
    if !args.trim().is_empty() {
        return None;
    }
    Some(DynamicColor {
        cs: space,
        flags: Flags::from_missing(missing),
        components: values,
    })
}
