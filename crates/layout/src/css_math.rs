//! CSS quantity parsing shared by scalar font metrics and unresolved percentages.
pub(crate) trait Value: Sized {
    fn number(value: f64) -> Self;
    fn add(self, rhs: Self) -> Self;
    fn negate(self) -> Self;
    fn multiply(self, rhs: Self) -> Self;
    fn divide(self, rhs: Self) -> Self;
    fn minimum(self, rhs: Self) -> Self;
    fn maximum(self, rhs: Self) -> Self;
    fn clamp(self, middle: Self, upper: Self) -> Self;
}

impl Value for f64 {
    fn number(value: f64) -> Self {
        value
    }
    fn add(self, rhs: Self) -> Self {
        self + rhs
    }
    fn negate(self) -> Self {
        -self
    }
    fn multiply(self, rhs: Self) -> Self {
        self * rhs
    }
    fn divide(self, rhs: Self) -> Self {
        self / rhs
    }
    fn minimum(self, rhs: Self) -> Self {
        self.min(rhs)
    }
    fn maximum(self, rhs: Self) -> Self {
        self.max(rhs)
    }
    fn clamp(self, middle: Self, upper: Self) -> Self {
        self.max(middle.min(upper))
    }
}

pub(crate) fn resolve_quantity(
    source: &str,
    mut scale: impl FnMut(&str) -> Option<f64>,
    number_allowed: bool,
    signed: bool,
) -> Option<f64> {
    if matches!(
        source,
        "xx-small"
            | "x-small"
            | "small"
            | "medium"
            | "large"
            | "x-large"
            | "xx-large"
            | "xxx-large"
            | "smaller"
            | "larger"
    ) {
        return scale(source);
    }
    let math = is_math(source);
    let (value, dimension) = parse(source, |n, unit| Some(n * scale(unit)?))?;
    if !value.is_finite()
        || dimension != 1 && !(dimension == 0 && (number_allowed || value == 0. && !math))
    {
        return None;
    }
    if signed {
        return Some(value);
    }
    if !math && value < 0. {
        return None;
    }
    Some(value.max(0.))
}

pub(crate) fn parse<T: Value>(
    source: &str,
    scale: impl FnMut(f64, &str) -> Option<T>,
) -> Option<(T, i32)> {
    struct Math<'a, F> {
        s: &'a str,
        p: usize,
        scale: F,
    }
    impl<T: Value, F: FnMut(f64, &str) -> Option<T>> Math<'_, F> {
        fn ws(&mut self) -> bool {
            let start = self.p;
            while self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(u8::is_ascii_whitespace)
            {
                self.p += 1;
            }
            let whitespace = self.p != start;
            if self.s.as_bytes().get(self.p) == Some(&b'/')
                && self.s.as_bytes().get(self.p + 1) == Some(&b'*')
            {
                return self.comments() || whitespace;
            }
            whitespace
        }
        #[cold]
        fn comments(&mut self) -> bool {
            let mut whitespace = false;
            while self.s[self.p..].starts_with("/*") {
                self.p += 2;
                self.p = self.s[self.p..]
                    .find("*/")
                    .map_or(self.s.len(), |end| self.p + end + 2);
                while self
                    .s
                    .as_bytes()
                    .get(self.p)
                    .is_some_and(u8::is_ascii_whitespace)
                {
                    whitespace = true;
                    self.p += 1;
                }
            }
            // Comments separate tokens but do not supply the whitespace required by + and -.
            whitespace
        }
        fn number(&mut self) -> Option<(T, i32)> {
            let start = self.p;
            if self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(|b| matches!(b, b'+' | b'-'))
            {
                self.p += 1
            }
            let digits = self.p;
            while self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(u8::is_ascii_digit)
            {
                self.p += 1
            }
            let mut count = self.p - digits;
            if self.s.as_bytes().get(self.p) == Some(&b'.')
                && self
                    .s
                    .as_bytes()
                    .get(self.p + 1)
                    .is_some_and(u8::is_ascii_digit)
            {
                self.p += 1;
                let digits = self.p;
                while self
                    .s
                    .as_bytes()
                    .get(self.p)
                    .is_some_and(u8::is_ascii_digit)
                {
                    self.p += 1
                }
                count += self.p - digits;
            }
            if count == 0 {
                return None;
            }
            if self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(|b| matches!(b, b'e' | b'E'))
            {
                let mut end = self.p + 1;
                if self
                    .s
                    .as_bytes()
                    .get(end)
                    .is_some_and(|b| matches!(b, b'+' | b'-'))
                {
                    end += 1
                }
                let digits = end;
                while self.s.as_bytes().get(end).is_some_and(u8::is_ascii_digit) {
                    end += 1
                }
                if end > digits {
                    self.p = end
                }
            }
            let n = self.s[start..self.p].parse::<f64>().ok()?;
            if !n.is_finite() {
                return None;
            }
            let start = self.p;
            while self
                .s
                .as_bytes()
                .get(self.p)
                .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'%')
            {
                self.p += 1
            }
            let suffix = &self.s[start..self.p];
            if suffix.is_empty() {
                Some((T::number(n), 0))
            } else if crate::font::unit(suffix) {
                Some(((self.scale)(n, suffix)?, 1))
            } else {
                None
            }
        }
        fn atom(&mut self, depth: usize) -> Option<(T, i32)> {
            if depth > 32 {
                return None;
            }
            self.ws();
            if self.s.as_bytes().get(self.p) == Some(&b'(') {
                self.p += 1;
                let v = self.sum(depth + 1)?;
                self.ws();
                if self.s.as_bytes().get(self.p) != Some(&b')') {
                    return None;
                }
                self.p += 1;
                return Some(v);
            }
            for name in ["calc(", "min(", "max(", "clamp("] {
                if self.s[self.p..].starts_with(name) {
                    self.p += name.len();
                    let first = self.sum(depth + 1)?;
                    if name == "calc(" {
                        self.ws();
                        if self.s.as_bytes().get(self.p) != Some(&b')') {
                            return None;
                        }
                        self.p += 1;
                        return Some(first);
                    }
                    let (mut value, dimension) = first;
                    let mut count = 1;
                    let mut middle = None;
                    loop {
                        self.ws();
                        match self.s.as_bytes().get(self.p) {
                            Some(b',') => {
                                self.p += 1;
                                let next = self.sum(depth + 1)?;
                                if next.1 != dimension {
                                    return None;
                                }
                                count += 1;
                                value = match name {
                                    "min(" => value.minimum(next.0),
                                    "max(" => value.maximum(next.0),
                                    "clamp(" if count == 2 => {
                                        middle = Some(next.0);
                                        value
                                    }
                                    "clamp(" if count == 3 => value.clamp(middle.take()?, next.0),
                                    _ => return None,
                                };
                            }
                            Some(b')') => {
                                self.p += 1;
                                break;
                            }
                            _ => return None,
                        }
                    }
                    if name == "clamp(" && count != 3 {
                        return None;
                    }
                    return Some((value, dimension));
                }
            }
            self.number()
        }
        fn product(&mut self, depth: usize) -> Option<(T, i32)> {
            let mut v = self.atom(depth)?;
            loop {
                let end = self.p;
                self.ws();
                let op = self.s.as_bytes().get(self.p).copied();
                if !matches!(op, Some(b'*' | b'/')) {
                    self.p = end;
                    return Some(v);
                }
                self.p += 1;
                let rhs = self.atom(depth)?;
                if op == Some(b'*') {
                    v = (v.0.multiply(rhs.0), v.1.checked_add(rhs.1)?)
                } else {
                    v = (v.0.divide(rhs.0), v.1.checked_sub(rhs.1)?)
                }
            }
        }
        fn sum(&mut self, depth: usize) -> Option<(T, i32)> {
            let mut v = self.product(depth)?;
            loop {
                let before = self.ws();
                let op = self.s.as_bytes().get(self.p).copied();
                if !matches!(op, Some(b'+' | b'-')) {
                    return Some(v);
                }
                if !before {
                    return None;
                }
                self.p += 1;
                if !self.ws() {
                    return None;
                }
                let rhs = self.product(depth)?;
                if v.1 != rhs.1 {
                    return None;
                }
                v.0 = v.0.add(if op == Some(b'+') {
                    rhs.0
                } else {
                    rhs.0.negate()
                });
            }
        }
    }
    let mut parser = Math {
        s: source,
        p: 0,
        scale,
    };
    let value = if is_math(source) {
        parser.atom(0)?
    } else {
        parser.number()?
    };
    (parser.p == source.len()).then_some(value)
}

fn is_math(source: &str) -> bool {
    ["calc(", "min(", "max(", "clamp("]
        .iter()
        .any(|name| source.starts_with(name))
}

#[derive(Debug)]
enum Calculation {
    // Coefficient, pixel exponent, percentage exponent. Intermediate products
    // retain their units so division can cancel them before serialization.
    Scalar(f64, i32, i32),
    Sum(Vec<Self>),
    Product(Box<[Self; 2]>),
    Quotient(Box<[Self; 2]>),
    Minimum(Vec<Self>),
    Maximum(Vec<Self>),
    Clamp(Box<[Self; 3]>),
}

impl Calculation {
    fn add_term(self, terms: &mut Vec<Self>) {
        match self {
            Self::Sum(values) => {
                for value in values {
                    value.add_term(terms);
                }
            }
            Self::Scalar(value, px, percent) => {
                if let Some(Self::Scalar(previous, _, _)) = terms
                    .iter_mut()
                    .find(|term| matches!(term, Self::Scalar(_, x, p) if *x == px && *p == percent))
                {
                    *previous += value;
                } else {
                    terms.push(Self::Scalar(value, px, percent));
                }
            }
            value => terms.push(value),
        }
    }

    fn finite(&self) -> bool {
        match self {
            Self::Scalar(value, _, _) => value.is_finite(),
            Self::Sum(values) | Self::Minimum(values) | Self::Maximum(values) => {
                values.iter().all(Self::finite)
            }
            Self::Product(values) | Self::Quotient(values) => values.iter().all(Self::finite),
            Self::Clamp(values) => values.iter().all(Self::finite),
        }
    }

    fn css(&self) -> String {
        let grouped = |value: &Self| match value {
            Self::Sum(_) | Self::Product(_) | Self::Quotient(_) => format!("({})", value.css()),
            _ => value.css(),
        };
        match self {
            Self::Scalar(value, px, percent) => {
                let value = if *value == 0. { 0. } else { *value };
                match (*px, *percent) {
                    (0, 0) => value.to_string(),
                    (1, 0) => format!("{value}px"),
                    (0, 1) => format!("{value}%"),
                    _ => {
                        let mut result = value.to_string();
                        for (unit, exponent) in [("px", *px), ("%", *percent)] {
                            for _ in 0..exponent.abs() {
                                result.push_str(if exponent > 0 { " * 1" } else { " / 1" });
                                result.push_str(unit);
                            }
                        }
                        result
                    }
                }
            }
            Self::Sum(values) => {
                let mut text = String::new();
                for (i, value) in values.iter().enumerate() {
                    if i > 0 {
                        if let Self::Scalar(n, px, percent) = value
                            && *n < 0.
                        {
                            text.push_str(" - ");
                            text.push_str(&Self::Scalar(-n, *px, *percent).css());
                            continue;
                        }
                        text.push_str(" + ");
                    }
                    text.push_str(&value.css());
                }
                text
            }
            Self::Product(values) => format!("{} * {}", grouped(&values[0]), grouped(&values[1])),
            Self::Quotient(values) => format!("{} / {}", grouped(&values[0]), grouped(&values[1])),
            Self::Minimum(values) | Self::Maximum(values) => {
                let name = if matches!(self, Self::Minimum(_)) {
                    "min"
                } else {
                    "max"
                };
                format!(
                    "{name}({})",
                    values.iter().map(Self::css).collect::<Vec<_>>().join(", ")
                )
            }
            Self::Clamp(values) => format!(
                "clamp({}, {}, {})",
                values[0].css(),
                values[1].css(),
                values[2].css()
            ),
        }
    }
}

impl Value for Calculation {
    fn number(value: f64) -> Self {
        Self::Scalar(value, 0, 0)
    }

    fn add(self, rhs: Self) -> Self {
        let mut values = Vec::new();
        self.add_term(&mut values);
        rhs.add_term(&mut values);
        if values.len() > 1 {
            // A zero percentage still depends on the containing block. A zero
            // absolute length can disappear from a mixed sum.
            values.retain(|value| !matches!(value, Self::Scalar(n, _, 0) if *n == 0.));
        }
        values.sort_by_key(|value| match value {
            Self::Scalar(_, 0, 1) => 0,
            Self::Scalar(_, 1, 0) => 1,
            Self::Scalar(_, _, _) => 2,
            _ => 3,
        });
        if values.len() == 1 {
            values.pop().unwrap()
        } else {
            Self::Sum(values)
        }
    }

    fn negate(self) -> Self {
        self.multiply(Self::number(-1.))
    }

    fn multiply(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Scalar(a, x, p), Self::Scalar(b, y, q)) => Self::Scalar(a * b, x + y, p + q),
            (Self::Sum(values), Self::Scalar(n, x, p))
            | (Self::Scalar(n, x, p), Self::Sum(values)) => values
                .into_iter()
                .map(|value| value.multiply(Self::Scalar(n, x, p)))
                .reduce(Self::add)
                .unwrap(),
            (a, b) => Self::Product(Box::new([a, b])),
        }
    }

    fn divide(self, rhs: Self) -> Self {
        match rhs {
            Self::Scalar(n, x, p) => self.multiply(Self::Scalar(1. / n, -x, -p)),
            other => Self::Quotient(Box::new([self, other])),
        }
    }

    fn minimum(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Scalar(a, x, p), Self::Scalar(b, y, q)) if x == y && p == q => {
                Self::Scalar(a.min(b), x, p)
            }
            (Self::Minimum(mut values), Self::Minimum(other)) => {
                values.extend(other);
                Self::Minimum(values)
            }
            (Self::Minimum(mut values), other) => {
                values.push(other);
                Self::Minimum(values)
            }
            (a, b) => Self::Minimum(vec![a, b]),
        }
    }

    fn maximum(self, rhs: Self) -> Self {
        match (self, rhs) {
            (Self::Scalar(a, x, p), Self::Scalar(b, y, q)) if x == y && p == q => {
                Self::Scalar(a.max(b), x, p)
            }
            (Self::Maximum(mut values), Self::Maximum(other)) => {
                values.extend(other);
                Self::Maximum(values)
            }
            (Self::Maximum(mut values), other) => {
                values.push(other);
                Self::Maximum(values)
            }
            (a, b) => Self::Maximum(vec![a, b]),
        }
    }

    fn clamp(self, middle: Self, upper: Self) -> Self {
        match (self, middle, upper) {
            (Self::Scalar(a, x, p), Self::Scalar(b, y, q), Self::Scalar(c, z, r))
                if x == y && x == z && p == q && p == r =>
            {
                Self::Scalar(a.max(b.min(c)), x, p)
            }
            (a, b, c) => Self::Clamp(Box::new([a, b, c])),
        }
    }
}

pub(crate) fn computed_length_percentage(
    source: &str,
    mut scale: impl FnMut(&str) -> Option<f64>,
) -> Option<String> {
    let (value, dimension) = parse(source, |number, unit| {
        Some(if unit == "%" {
            Calculation::Scalar(number, 0, 1)
        } else {
            Calculation::Scalar(number * scale(unit)?, 1, 0)
        })
    })?;
    if dimension != 1 || !value.finite() {
        return None;
    }
    Some(match value {
        Calculation::Scalar(_, 0, 1)
        | Calculation::Scalar(_, 1, 0)
        | Calculation::Minimum(_)
        | Calculation::Maximum(_)
        | Calculation::Clamp(_) => value.css(),
        _ => format!("calc({})", value.css()),
    })
}
