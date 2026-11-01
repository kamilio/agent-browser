use color::{ColorSpaceTag as Space, DynamicColor, HueDirection as Hue};

pub(super) fn color_space(name: &str) -> Option<Space> {
    Some(match name {
        "srgb" => Space::Srgb,
        "srgb-linear" => Space::LinearSrgb,
        "display-p3" => Space::DisplayP3,
        "a98-rgb" => Space::A98Rgb,
        "prophoto-rgb" => Space::ProphotoRgb,
        "rec2020" => Space::Rec2020,
        "xyz" | "xyz-d65" => Space::XyzD65,
        "xyz-d50" => Space::XyzD50,
        "hsl" => Space::Hsl,
        "hwb" => Space::Hwb,
        "lab" => Space::Lab,
        "lch" => Space::Lch,
        "oklab" => Space::Oklab,
        "oklch" => Space::Oklch,
        _ => return None,
    })
}

fn method(text: &str) -> Option<(Space, Hue)> {
    let text = text.to_ascii_lowercase();
    let mut words = text.split_ascii_whitespace();
    if words.next()? != "in" {
        return None;
    }
    let space = color_space(words.next()?)?;
    let Some(direction) = words.next() else {
        return Some((space, Hue::Shorter));
    };
    if !matches!(space, Space::Hsl | Space::Hwb | Space::Lch | Space::Oklch)
        || words.next()? != "hue"
        || words.next().is_some()
    {
        return None;
    }
    Some((
        space,
        match direction {
            "shorter" => Hue::Shorter,
            "longer" => Hue::Longer,
            "increasing" => Hue::Increasing,
            "decreasing" => Hue::Decreasing,
            _ => return None,
        },
    ))
}

fn percentage(token: &str) -> Option<f32> {
    let percent = |token: &str| crate::css_number(token.strip_suffix('%')?);
    if let Some(n) = percent(token) {
        return (0.0..=100.0).contains(&n).then_some(n);
    }
    crate::evaluate_dimension_math(token, percent).map(|n| n.clamp(0.0, 100.0))
}

// CSS Color 4 §12.2: carry matching components across spaces, and carry
// the unmatched set only when every component in that set is missing.
pub(super) fn converted(mut color: DynamicColor, space: Space) -> DynamicColor {
    if color.cs == space {
        return color;
    }
    // At the color space's achromatic threshold, convert the neutral color.
    // Within the same space the authored channels remain available to CSS.
    let neutral = match color.cs {
        Space::Hsl if color.components[1] <= 0.001 => true,
        Space::Lch if color.components[1] <= 0.0015 => true,
        Space::Oklch if color.components[1] <= 0.000004 => true,
        Space::Hwb if color.components[1] + color.components[2] >= 99.999 => true,
        _ => false,
    };
    if neutral {
        if color.cs == Space::Hwb {
            let total = color.components[1] + color.components[2];
            color.components[1] = 100. * (color.components[1] / total);
            color.components[2] = 100. - color.components[1];
        } else {
            color.components[1] = 0.;
        }
    }
    let missing = color.flags.missing();
    let channels = |s| match s {
        Space::Lab | Space::Oklab => *b"Lab",
        Space::Lch | Space::Oklch => *b"LCH",
        Space::Hsl => *b"HCL",
        Space::Hwb => *b"Hwk",
        _ => *b"RGB", // X, Y and Z are analogous to R, G and B.
    };
    let src = channels(color.cs);
    let dst = channels(space);
    color.flags.set_missing(color::Missing::EMPTY);
    let mut result = color.convert(space);
    // Hue is powerless below the chroma epsilon of the destination space.
    if (space == Space::Lch && result.components[1] <= 0.0015)
        || (space == Space::Oklch && result.components[1] <= 0.000004)
    {
        result
            .flags
            .set_missing(result.flags.missing() | color::Missing::single(2));
        result.components[1] = 0.0;
        result.components[2] = 0.0;
    }
    if missing.is_empty() {
        return result;
    }
    let carry_set = src
        .iter()
        .enumerate()
        .all(|(i, c)| dst.contains(c) || missing.contains(i));
    let mut flags = result.flags.missing() | (missing & color::Missing::single(3));
    for (i, component) in dst.iter().enumerate() {
        if src
            .iter()
            .position(|c| c == component)
            .map_or(carry_set, |j| missing.contains(j))
        {
            flags.insert(i);
            result.components[i] = 0.0;
        }
    }
    result.flags.set_missing(flags);
    result
}

pub(super) fn mix(args: &str, current: Option<&str>, depth: usize) -> Option<DynamicColor> {
    let mut nesting = 0i32;
    let mut parts = args
        .split(|c| {
            match c {
                '(' => nesting += 1,
                ')' => nesting -= 1,
                _ => {}
            }
            c == ',' && nesting == 0
        })
        .map(str::trim)
        .peekable();
    let first = *parts.peek()?;
    let (space, hue) = if first
        .split_ascii_whitespace()
        .next()?
        .eq_ignore_ascii_case("in")
    {
        method(parts.next()?)?
    } else {
        (Space::Oklab, Hue::Shorter)
    };

    let mut stops = Vec::new();
    let mut specified = 0.0;
    let mut omitted = 0usize;
    for part in parts {
        let fields = crate::split_length_components(part)?;
        let (raw, weight) = match fields.as_slice() {
            [raw] => (raw, None),
            [p, raw] if let Some(w) = percentage(p) => (raw, Some(w)),
            [raw, p] => (raw, Some(percentage(p)?)),
            _ => return None,
        };
        stops.push((crate::style::color_value(raw, current, depth)?, weight));
        if let Some(weight) = weight {
            specified += weight;
        } else {
            omitted += 1;
        }
    }
    let rest = (100.0f32 - specified).max(0.0);
    let default = if omitted == 0 {
        0.0
    } else {
        rest / omitted as f32
    };
    let mut stops = stops.into_iter().map(|(c, w)| (c, w.unwrap_or(default)));
    let (first, mut total) = stops.next()?;
    let mut result = converted(first, space);
    result.flags.discard_name();
    for (next, weight) in stops {
        total += weight;
        let ratio = if total == 0.0 { 0.5 } else { weight / total };
        let mut next = converted(next, space);
        // Borrow a missing alpha before premultiplying either endpoint.
        let left = result.flags.missing();
        let right = next.flags.missing();
        if left.contains(3) != right.contains(3) {
            let (dst, src) = if left.contains(3) {
                (&mut result, &next)
            } else {
                (&mut next, &result)
            };
            dst.components[3] = src.components[3];
            dst.flags
                .set_missing(dst.flags.missing() & !color::Missing::single(3));
        }
        result = result.interpolate(next, space, hue).eval(ratio);
        for i in 0..4 {
            if result.flags.missing().contains(i) {
                result.components[i] = 0.0;
            }
        }
    }
    if total < 100.0 {
        result.components[3] *= total / 100.0;
    }
    if let Some(i) = match space {
        Space::Hsl | Space::Hwb => Some(0),
        Space::Lch | Space::Oklch => Some(2),
        _ => None,
    } {
        result.components[i] = result.components[i].rem_euclid(360.0);
    }
    Some(result)
}
