//! How an amount of dollars is written for people, and read from them.
//!
//! Amounts are whole micro-dollars everywhere in Recodeing. This is the one place in Rust that turns
//! one into text, so a cost never reads as nothing when it was something. The page and Solo have
//! their own copy of the rule, checked against the same cases: `recode-dollars@v1`, in
//! `crates/recode-tape/tests/recode-dollars-v1.json`.
//!
//! # Limits
//!
//! - Only known amounts are written here. The word for an unknown one is the caller's, and so is
//!   "at least" for a sum with an unknown part.
//! - This is for people. What programs read has `_micro_usd` in its name and a plain number.

/// Micro-dollars in a dollar.
const DOLLAR: u64 = 1_000_000;
/// Micro-dollars in a cent.
const CENT: u64 = 10_000;
/// The decimals that a micro-dollar needs.
const ALL_DECIMALS: u32 = 6;

/// How many decimals an amount gets. An amount too small for them is written as less than the
/// smallest that they can show (`<$0.0001`), never as zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Digits {
    /// Two from one cent on and four below: `$1.84`, `$0.0090`. For what was spent.
    Cents,
    /// Always four: `$0.0012`, `$1.8400`. For one request, and where costs stand below each other.
    Four,
    /// Four, or six where four would drop a part: `$0.0012`, `$0.000020`. For the line that says
    /// what a run used.
    FourOrSix,
    /// At least two and as many as the amount has: `$5.00`, `$0.009`. Nothing is rounded. For a
    /// ceiling, which must not look larger or smaller than it is, and for a record.
    Exact,
}

impl Digits {
    fn decimals(self, micro_usd: u64) -> u32 {
        match self {
            Self::Cents if micro_usd == 0 || micro_usd >= CENT => 2,
            Self::Cents | Self::Four => 4,
            Self::FourOrSix if micro_usd.is_multiple_of(step(4)) => 4,
            Self::FourOrSix => ALL_DECIMALS,
            Self::Exact => (2..ALL_DECIMALS)
                .find(|decimals| micro_usd.is_multiple_of(step(*decimals)))
                .unwrap_or(ALL_DECIMALS),
        }
    }
}

/// The smallest amount that so many decimals can show, in micro-dollars.
const fn step(decimals: u32) -> u64 {
    10u64.pow(ALL_DECIMALS - decimals)
}

/// `micro_usd` in dollars, for people. What is rounded is rounded to the nearest, a half upwards.
pub fn dollars(micro_usd: u64, digits: Digits) -> String {
    let decimals = digits.decimals(micro_usd);
    let step = step(decimals);
    let is_too_small = micro_usd > 0 && micro_usd < step;
    let steps = if is_too_small {
        1
    } else {
        micro_usd / step + u64::from((micro_usd % step) * 2 >= step)
    };
    let in_a_dollar = DOLLAR / step;
    format!(
        "{}${}.{:0width$}",
        if is_too_small { "<" } else { "" },
        grouped(steps / in_a_dollar),
        steps % in_a_dollar,
        width = decimals as usize,
    )
}

/// An amount the way a program reads it in an option such as `--max-cost`: `2.500000`.
pub fn plain(micro_usd: u64) -> String {
    format!("{}.{:06}", micro_usd / DOLLAR, micro_usd % DOLLAR)
}

/// A difference between two amounts, with its sign: `+$0.03`, `-$1.84`.
pub fn dollars_change(micro_usd: i64, digits: Digits) -> String {
    let sign = if micro_usd < 0 { '-' } else { '+' };
    format!("{sign}{}", dollars(micro_usd.unsigned_abs(), digits))
}

/// The micro-dollars in an amount given in dollars, to the nearest. `None` when it is no amount: not
/// a number, endless, or below zero. An amount above zero is never read as zero.
pub fn micro_usd(dollars: f64) -> Option<u64> {
    if !dollars.is_finite() || dollars < 0.0 {
        return None;
    }
    let nearest = (dollars * DOLLAR as f64).round() as u64;
    Some(if dollars > 0.0 {
        nearest.max(1)
    } else {
        nearest
    })
}

/// A count for people, with a comma before every three digits: `1,234,567`.
pub fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const CASES: &str = include_str!("../../recode-tape/tests/recode-dollars-v1.json");

    #[test]
    fn amounts_are_written_as_the_shared_cases_say() {
        let doc: Value = serde_json::from_str(CASES).unwrap();
        let cases = doc["cases"].as_array().unwrap();
        for case in cases {
            let amount = case["micro_usd"].as_u64().unwrap();
            for (name, digits) in [
                ("cents", Digits::Cents),
                ("four", Digits::Four),
                ("four_or_six", Digits::FourOrSix),
                ("exact", Digits::Exact),
            ] {
                assert_eq!(dollars(amount, digits), case[name], "{amount} as {name}");
            }
        }
        assert!(cases.len() >= 24);
        for case in doc["changes"].as_array().unwrap() {
            let change = case["micro_usd"].as_i64().unwrap();
            assert_eq!(dollars_change(change, Digits::Cents), case["cents"]);
        }
    }

    #[test]
    fn only_nothing_is_written_as_nothing() {
        for amount in 1..20_000 {
            for digits in [
                Digits::Cents,
                Digits::Four,
                Digits::FourOrSix,
                Digits::Exact,
            ] {
                let text = dollars(amount, digits);
                assert!(
                    text.contains(|c: char| c.is_ascii_digit() && c != '0'),
                    "{amount} reads as zero: {text}"
                );
            }
        }
    }

    #[test]
    fn the_largest_amount_is_written_too() {
        assert_eq!(
            dollars(u64::MAX, Digits::Cents),
            "$18,446,744,073,709.55",
            "nothing overflows"
        );
        assert_eq!(
            dollars(u64::MAX, Digits::Exact),
            "$18,446,744,073,709.551615"
        );
        assert_eq!(
            dollars_change(i64::MIN, Digits::Exact),
            "-$9,223,372,036,854.775808"
        );
    }

    #[test]
    fn numbers_are_grouped() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    #[test]
    fn an_option_gets_every_digit_and_no_sign() {
        for (micro, text) in [(2_500_000, "2.500000"), (40, "0.000040"), (0, "0.000000")] {
            assert_eq!(plain(micro), text);
        }
        assert_eq!(plain(1_234_000_000), "1234.000000");
    }

    #[test]
    fn dollars_become_the_nearest_micro_dollars() {
        // 2.01 has no exact binary form: cutting off the rest makes 2,009,999 of it.
        assert_eq!(micro_usd(2.01), Some(2_010_000));
        assert_eq!(micro_usd(0.0), Some(0));
        assert_eq!(micro_usd(0.000_000_2), Some(1), "something is not nothing");
        for none in [-0.01, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(micro_usd(none), None, "{none}");
        }
    }
}
