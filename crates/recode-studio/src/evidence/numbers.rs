//! Numbers in text, and a calculator for the arithmetic a claim rests on.

/// Every number in the text: `1,200`, `-3.5`, `12%`, `$4.2`. Numbers inside words, such as `v2`
/// or `S1`, are not amounts. Dates written `2024-05-01` give nothing, a bare year gives a year.
pub fn numbers_in(text: &str) -> Vec<f64> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if !chars[at].is_ascii_digit() {
            at += 1;
            continue;
        }
        let start = at;
        while at < chars.len() {
            let joins =
                |c: char| chars[at] == c && at + 1 < chars.len() && chars[at + 1].is_ascii_digit();
            let group = joins(',') && {
                let digits = chars[at + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                digits == 3
            };
            if chars[at].is_ascii_digit() || joins('.') || group {
                at += 1;
            } else {
                break;
            }
        }
        let before = start.checked_sub(1).map(|index| chars[index]);
        let after = chars.get(at).copied();
        let digit_after_dash = |index: usize| chars.get(index).is_some_and(char::is_ascii_digit);
        let date = after == Some('-')
            && at - start == 4
            && digit_after_dash(at + 1)
            && digit_after_dash(at + 2);
        if date {
            while at < chars.len() && (chars[at].is_ascii_digit() || chars[at] == '-') {
                at += 1;
            }
            continue;
        }
        if before.is_some_and(|c| c.is_alphabetic() || c == '_') {
            continue;
        }
        let raw: String = chars[start..at].iter().filter(|c| **c != ',').collect();
        let negative = matches!(before, Some('-' | '\u{2212}'))
            && start
                .checked_sub(2)
                .is_none_or(|index| !chars[index].is_alphanumeric());
        if let Ok(value) = raw.parse::<f64>() {
            out.push(if negative { -value } else { value });
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Calculation {
    pub value: f64,
    /// The result as the text states it after `=`.
    pub stated: Option<f64>,
    pub inputs: Vec<f64>,
}

struct Reader {
    chars: Vec<char>,
    at: usize,
    depth: usize,
    inputs: Vec<f64>,
}

/// Works out `+ - * / ^ ( )` and checks the result against the one stated after `=`.
pub fn calculate(text: &str) -> Result<Calculation, String> {
    let (left, right) = match text.split_once('=') {
        Some((left, right)) => (left, Some(right)),
        None => (text, None),
    };
    if left.len() > 400 {
        return Err("the calculation is too long".into());
    }
    let chars = left
        .replace(['\u{d7}', '\u{b7}'], "*")
        .replace(['\u{f7}'], "/")
        .replace(['\u{2212}', '\u{2013}'], "-");
    let mut reader = Reader {
        chars: chars.chars().filter(|c| !c.is_whitespace()).collect(),
        at: 0,
        depth: 0,
        inputs: Vec::new(),
    };
    let value = reader.sum()?;
    if reader.at != reader.chars.len() {
        return Err(format!(
            "the calculation `{}` cannot be read at `{}`",
            text.trim(),
            reader.chars[reader.at]
        ));
    }
    if !value.is_finite() {
        return Err(format!(
            "the calculation `{}` has no finite result",
            text.trim()
        ));
    }
    let stated = right.and_then(|right| numbers_in(right).first().copied());
    if let Some(stated) = stated
        && !super::close(stated, value)
        && (stated - value).abs() > value.abs() * 5e-4
    {
        return Err(format!(
            "the calculation says {stated} and works out to {}",
            (value * 1e6).round() / 1e6
        ));
    }
    Ok(Calculation {
        value,
        stated,
        inputs: reader.inputs,
    })
}

impl Reader {
    fn take(&mut self, wanted: char) -> bool {
        let hit = self.chars.get(self.at) == Some(&wanted);
        self.at += usize::from(hit);
        hit
    }

    fn sum(&mut self) -> Result<f64, String> {
        let mut value = self.product()?;
        loop {
            if self.take('+') {
                value += self.product()?;
            } else if self.take('-') {
                value -= self.product()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn product(&mut self) -> Result<f64, String> {
        let mut value = self.power()?;
        loop {
            if self.take('*') {
                value *= self.power()?;
            } else if self.take('/') {
                value /= self.power()?;
            } else {
                return Ok(value);
            }
        }
    }

    fn power(&mut self) -> Result<f64, String> {
        self.depth += 1;
        if self.depth > 40 {
            return Err("the calculation is nested too deeply".into());
        }
        let base = self.atom()?;
        let value = if self.take('^') {
            base.powf(self.power()?)
        } else {
            base
        };
        self.depth -= 1;
        Ok(value)
    }

    fn atom(&mut self) -> Result<f64, String> {
        if self.take('-') {
            return Ok(-self.power()?);
        }
        if self.take('(') {
            let value = self.sum()?;
            return if self.take(')') {
                Ok(value)
            } else {
                Err("a bracket is not closed in the calculation".into())
            };
        }
        let start = self.at;
        while self
            .chars
            .get(self.at)
            .is_some_and(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        {
            self.at += 1;
        }
        let raw: String = self.chars[start..self.at]
            .iter()
            .filter(|c| **c != ',')
            .collect();
        let value: f64 = raw.parse().map_err(|_| {
            let found = self.chars.get(start).map_or("its end".to_string(), |c| format!("`{c}`"));
            format!("the calculation has {found} where a number is expected; use only numbers and + - * / ^ ( )")
        })?;
        self.inputs.push(value);
        Ok(if self.take('%') { value / 100.0 } else { value })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_found_as_written() {
        assert_eq!(
            numbers_in("From $1,200.50 to -3.5% in 2024, v2 and S1 aside"),
            [1200.5, -3.5, 2024.0]
        );
        assert_eq!(numbers_in("on 2024-05-01, 10-20 people"), [10.0, 20.0]);
        assert_eq!(
            numbers_in("lists 1, 2, 3 and 10,20"),
            [1.0, 2.0, 3.0, 10.0, 20.0]
        );
    }

    #[test]
    fn arithmetic_follows_the_usual_order() {
        let value = |text: &str| calculate(text).unwrap().value;
        assert_eq!(value("2 + 3 * 4 ^ 2 / 8"), 8.0);
        assert_eq!(value("(1 + 2) * -3"), -9.0);
        assert_eq!(value("50% * 1,000"), 500.0);
        assert!(calculate("1 / 0").is_err());
        assert!(calculate("2 * (3 + 1").is_err());
        assert!(calculate("abc").is_err());
        assert!(calculate(&"(".repeat(100)).is_err());
        assert!(calculate("10 / 3 = 3.33").is_ok());
        assert!(calculate("10 / 3 = 3.4").is_err());
    }
}
