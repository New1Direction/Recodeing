//! Numbers in text, and a calculator for the arithmetic a claim rests on.

/// A number and what a word after it multiplies it by: `4.6 million` is 4.6 and a million.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Amount {
    pub value: f64,
    pub scale: f64,
}

impl Amount {
    pub fn plain(value: f64) -> Self {
        Self { value, scale: 1.0 }
    }

    /// Whether both say the same as far as the digits of the shorter one go: `4.6 million` and
    /// `4,612,345`, or `42%` and `0.42`. Which way a change went is often said in words.
    pub fn agrees(&self, other: &Self) -> bool {
        let (a, b) = (self.value.abs(), other.value.abs());
        super::close(a, b)
            || super::close(a, b * other.scale / self.scale)
            || super::close(a * self.scale / other.scale, b)
    }
}

/// The numbers of a text with their scales. `dates` adds the parts of dates written
/// `2024-05-01`, so that "1 May 2024" is found in it.
pub fn amounts_in(text: &str, dates: bool) -> Vec<Amount> {
    let mut out: Vec<Amount> = find(text)
        .into_iter()
        .map(|(value, end)| {
            let after = text[end..].trim_start_matches([' ', '\u{a0}', '\u{202f}', '-']);
            let word: String = after.chars().take_while(|c| c.is_alphabetic()).collect();
            let scale = match word.to_lowercase().as_str() {
                "k" | "thousand" => 1e3,
                "million" | "millions" | "mn" => 1e6,
                "billion" | "billions" | "bn" => 1e9,
                "trillion" | "trillions" => 1e12,
                "" if after.starts_with('%') => 0.01,
                "percent" => 0.01,
                // A capital M or B stands for millions or billions only right after the digits.
                _ if word == "M" && text[end..].starts_with('M') => 1e6,
                _ if word == "B" && text[end..].starts_with('B') => 1e9,
                _ => 1.0,
            };
            Amount { value, scale }
        })
        .collect();
    if dates {
        for word in text.split(|c: char| !c.is_ascii_digit() && c != '-') {
            let parts: Vec<&str> = word.split('-').collect();
            if parts.len() >= 2 && parts[0].len() == 4 && parts[1].len() == 2 {
                out.extend(
                    parts
                        .iter()
                        .filter_map(|part| part.parse().ok())
                        .map(Amount::plain),
                );
            }
        }
    }
    out
}

/// The sums a text writes out, such as `(1,240 - 980) / 980 = 26.5%`: worked out, or what is
/// wrong with them.
pub fn sums_in(text: &str) -> Vec<Result<Calculation, String>> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line: String = line
            .chars()
            .filter(|c| !matches!(c, '$' | '\u{20ac}' | '\u{a3}' | '*' | '`' | '_') || *c == '*')
            .collect::<String>()
            .replace("**", "")
            .replace('\u{2248}', "=");
        let mut start = 0;
        for (at, _) in line.match_indices('=') {
            let before = &line[start..at];
            start = at + 1;
            let allowed = |c: char| {
                c.is_ascii_digit()
                    || c.is_whitespace()
                    || "+-*/^%().,".contains(c)
                    || matches!(c, '\u{d7}' | '\u{b7}' | '\u{f7}' | '\u{2212}' | '\u{2013}')
            };
            let left: String = {
                let kept: Vec<char> = before.chars().rev().take_while(|c| allowed(*c)).collect();
                kept.into_iter().rev().collect()
            };
            let left = left.trim_start_matches(|c: char| ").,-*/%^+ ".contains(c));
            // The end of the sentence before may have brought an unpaired bracket along.
            let extra = left
                .matches('(')
                .count()
                .saturating_sub(left.matches(')').count());
            let left = (0..extra).fold(left, |text, _| {
                text.trim_start().strip_prefix('(').unwrap_or(text)
            });
            let right = &line[start..];
            let next = right.trim_start();
            if !next
                .starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '\u{2212}' | '~'))
            {
                continue;
            }
            // Only the first number: what follows may be the next sentence.
            let stated: String = next
                .chars()
                .take_while(|c| allowed(*c) && *c != '(' && *c != ')' || *c == '~')
                .collect();
            let Ok(work) = calculate(left) else { continue };
            if work.inputs.len() < 2 {
                continue;
            }
            out.push(calculate(&format!("{left} = {stated}")));
        }
    }
    out
}

/// Every number in the text: `1,200`, `-3.5`, `12%`, `$4.2`. Numbers inside words, such as `v2`
/// or `S1`, are not amounts. Dates written `2024-05-01` give nothing, a bare year gives a year.
pub fn numbers_in(text: &str) -> Vec<f64> {
    find(text).into_iter().map(|(value, _)| value).collect()
}

/// The numbers, and the byte after each.
fn find(text: &str) -> Vec<(f64, usize)> {
    let bytes: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .collect();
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
            out.push((if negative { -value } else { value }, bytes[at]));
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
    // `110 / 522 = 21.1%` leaves out the hundred, and everyone reads it right.
    let share = right.is_some_and(|right| {
        let after = right
            .trim_start()
            .trim_start_matches(|c: char| c.is_ascii_digit() || ".,-\u{2212}~ ".contains(c));
        after.starts_with('%')
    });
    let holds = |stated: f64| {
        let same = |value: f64| {
            super::close(stated, value) || (stated - value).abs() <= value.abs() * 5e-4
        };
        same(value) || (share && same(value * 100.0))
    };
    if let Some(stated) = stated
        && !holds(stated)
    {
        let value = if share && value.abs() <= 10.0 {
            value * 100.0
        } else {
            value
        };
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
    fn amounts_agree_across_scales_and_only_when_they_do() {
        let same = |a: &str, b: &str| amounts_in(a, false)[0].agrees(&amounts_in(b, true)[0]);
        assert!(same("4.6 million", "4,612,345") && same("4.6M", "4600000"));
        assert!(same("42%", "0.42") && same("12k", "12,000") && same("fell 3.5", "-3.5"));
        assert!(!same("4.7 million", "4,612,345") && !same("42%", "0.43"));
        assert!(!same("4 M", "4000000"), "a metre is not a million");
        let days: Vec<f64> = amounts_in("signed 2024-03-28", true)
            .iter()
            .map(|one| one.value)
            .collect();
        assert_eq!(days, [2024.0, 3.0, 28.0]);
    }

    #[test]
    fn sums_are_found_in_prose() {
        let sums = |text: &str| sums_in(text);
        assert!(sums("a fall of (522 - 412) / 522 = 21.1%, or a fifth")[0].is_ok());
        assert!(sums("a fall (522 \u{2212} 412 = 110 MWh)")[0].is_ok());
        assert!(sums("in total $1,200 \u{d7} 3 \u{2248} $3,600.")[0].is_ok());
        assert!(sums("so 522 - 412 = 120 MWh")[0].is_err());
        assert!(sums("x = 5, and total = 12, and `a == b`").is_empty());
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
