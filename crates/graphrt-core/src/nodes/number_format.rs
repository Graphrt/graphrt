//! The `number` and `percent` template filters: numbers written for a report or a message.
//!
//! - `{{ 1234567.891 | number }}` is `1,234,568`, `{{ x | number(2) }}` (or `number(decimals=2)`)
//!   keeps two decimals: `1,234,567.89`.
//! - `{{ 0.1234 | percent }}` is `12.34%`: the value is a ratio, written as a percentage with
//!   two decimals by default (`percent(1)`, `percent(decimals=0)`).
//!
//! Rounding is half away from zero on the decimal value as written (`2.675` to two decimals is
//! `2.68`, although the binary float is a little less), thousands are separated by `,`, and a
//! negative number starts with `-` (a value that rounds to zero has no sign). Anything that is
//! not a number (a text, a list, a bool, undefined) passes through unchanged, and none renders empty.

use minijinja::value::{Kwargs, ValueKind};
use minijinja::{Environment, Error, ErrorKind, Value};

/// More decimals than this is refused: a float holds about 17 significant digits.
const MAX_DECIMALS: u32 = 20;

/// Registers `number` and `percent` on `env`.
pub(crate) fn register(env: &mut Environment<'static>) {
    env.add_filter("number", |value: Value, decimals: Option<u32>, kwargs: Kwargs| {
        format_filter(value, decimals, &kwargs, 0, false)
    });
    env.add_filter("percent", |value: Value, decimals: Option<u32>, kwargs: Kwargs| {
        format_filter(value, decimals, &kwargs, 2, true)
    });
}

fn format_filter(
    value: Value,
    positional: Option<u32>,
    kwargs: &Kwargs,
    default: u32,
    percent: bool,
) -> Result<Value, Error> {
    let named: Option<u32> = kwargs.get("decimals")?;
    kwargs.assert_all_used()?;
    let decimals = match (positional, named) {
        (Some(_), Some(_)) => {
            return Err(Error::new(ErrorKind::TooManyArguments, "give `decimals` once"));
        }
        (Some(decimals), None) | (None, Some(decimals)) => decimals,
        (None, None) => default,
    };
    if decimals > MAX_DECIMALS {
        return Err(Error::new(ErrorKind::InvalidOperation, format!("`decimals` is at most {MAX_DECIMALS}")));
    }
    if value.is_none() {
        return Ok(Value::from(""));
    }
    let Some(mut decimal) = Decimal::of(&value) else { return Ok(value) };
    if percent {
        decimal.times_hundred();
    }
    let mut text = decimal.render(decimals as usize);
    if percent {
        text.push('%');
    }
    Ok(Value::from(text))
}

/// A number as decimal digits: what a float prints as (its shortest exact form), or an integer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decimal {
    negative: bool,
    /// Digits before the point, at least one.
    integer: Vec<u8>,
    /// Digits after the point.
    fraction: Vec<u8>,
}

impl Decimal {
    /// The decimal of a number value, `None` for anything else (and for NaN and infinities).
    fn of(value: &Value) -> Option<Self> {
        if value.kind() != ValueKind::Number {
            return None;
        }
        let text = if value.is_integer() {
            i128::try_from(value.clone()).ok()?.to_string()
        } else {
            let float = f64::try_from(value.clone()).ok()?;
            if !float.is_finite() {
                return None;
            }
            // `Display` writes the shortest digits that read back as the same float, never in
            // exponent notation.
            float.to_string()
        };
        Self::parse(&text)
    }

    fn parse(text: &str) -> Option<Self> {
        let (negative, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let (integer, fraction) = digits.split_once('.').unwrap_or((digits, ""));
        let to_digits = |part: &str| -> Option<Vec<u8>> {
            part.chars().map(|c| c.to_digit(10).and_then(|d| u8::try_from(d).ok())).collect()
        };
        let mut integer = to_digits(integer)?;
        if integer.is_empty() {
            integer.push(0);
        }
        Some(Self { negative, integer, fraction: to_digits(fraction)? })
    }

    /// The value times a hundred: the point moves two digits to the right.
    fn times_hundred(&mut self) {
        for _ in 0..2 {
            let digit = if self.fraction.is_empty() { 0 } else { self.fraction.remove(0) };
            self.integer.push(digit);
        }
    }

    /// The number with `decimals` digits after the point, rounded half away from zero, with
    /// thousands separated by `,`.
    fn render(&self, decimals: usize) -> String {
        let round_up = self.fraction.get(decimals).is_some_and(|digit| *digit >= 5);
        let mut fraction: Vec<u8> = self.fraction.iter().copied().take(decimals).collect();
        fraction.resize(decimals, 0);
        let mut digits: Vec<u8> = self.integer.iter().copied().chain(fraction).collect();
        let mut integer_len = self.integer.len();
        if round_up {
            let mut carry = true;
            for digit in digits.iter_mut().rev() {
                if *digit == 9 {
                    *digit = 0;
                } else {
                    *digit += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                digits.insert(0, 1);
                integer_len += 1;
            }
        }
        let (integer, fraction) = digits.split_at(integer_len.min(digits.len()));
        let leading_zeros = integer.iter().take_while(|digit| **digit == 0).count();
        let integer = integer.get(leading_zeros.min(integer.len().saturating_sub(1))..).unwrap_or_default();
        let mut out = String::new();
        if self.negative && digits.iter().any(|digit| *digit != 0) {
            out.push('-');
        }
        for (index, digit) in integer.iter().enumerate() {
            if index > 0 && (integer.len() - index) % 3 == 0 {
                out.push(',');
            }
            out.push(char::from(b'0' + digit));
        }
        if !fraction.is_empty() {
            out.push('.');
            out.extend(fraction.iter().map(|digit| char::from(b'0' + digit)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(template: &str, value: Value) -> String {
        let mut env = Environment::new();
        register(&mut env);
        env.render_str(template, minijinja::context! { x => value }).unwrap()
    }

    #[test]
    fn numbers_get_thousands_separators_and_rounding() {
        assert_eq!(render("{{ x | number }}", Value::from(1_234_567.891)), "1,234,568");
        assert_eq!(render("{{ x | number(2) }}", Value::from(1_234_567.891)), "1,234,567.89");
        assert_eq!(render("{{ x | number(decimals=1) }}", Value::from(-1520)), "-1,520.0");
        assert_eq!(render("{{ x | number }}", Value::from(999.5)), "1,000");
        assert_eq!(render("{{ x | number }}", Value::from(-2.5)), "-3");
        // Half away from zero on the decimal value, not the binary float below it.
        assert_eq!(render("{{ x | number(2) }}", Value::from(2.675)), "2.68");
        assert_eq!(render("{{ x | number(2) }}", Value::from(1.005)), "1.01");
        assert_eq!(render("{{ x | number }}", Value::from(-0.4)), "0");
        assert_eq!(render("{{ x | number }}", Value::from(42)), "42");
        assert_eq!(render("{{ x | number }}", Value::from(1e21)), "1,000,000,000,000,000,000,000");
        assert_eq!(render("{{ x | number(3) }}", Value::from(0.0000001)), "0.000");
    }

    #[test]
    fn ratios_become_percentages() {
        assert_eq!(render("{{ x | percent }}", Value::from(0.1234)), "12.34%");
        assert_eq!(render("{{ x | percent(1) }}", Value::from(0.12345)), "12.3%");
        assert_eq!(render("{{ x | percent(decimals=0) }}", Value::from(0.125)), "13%");
        assert_eq!(render("{{ x | percent }}", Value::from(1)), "100.00%");
        assert_eq!(render("{{ x | percent }}", Value::from(-0.0525)), "-5.25%");
        assert_eq!(render("{{ x | percent(0) }}", Value::from(123.456)), "12,346%");
        assert_eq!(render("{{ x | percent }}", Value::from(0.00125)), "0.13%");
    }

    #[test]
    fn other_values_pass_through() {
        assert_eq!(render("[{{ x | number }}]", Value::from(())), "[]");
        assert_eq!(render("[{{ missing | percent }}]", Value::from(())), "[]");
        assert_eq!(render("{{ x | number }}", Value::from("n/a")), "n/a");
        assert_eq!(render("{{ x | number }}", Value::from(true)), "True");
        assert_eq!(render("{{ x | percent }}", Value::from(f64::NAN)), "NaN");
    }

    #[test]
    fn decimals_are_checked() {
        let mut env = Environment::new();
        register(&mut env);
        let context = minijinja::context! { x => 1.5 };
        assert!(env.render_str("{{ x | number(21) }}", context.clone()).is_err());
        assert!(env.render_str("{{ x | number(2, decimals=2) }}", context.clone()).is_err());
        assert!(env.render_str("{{ x | number(digits=2) }}", context).is_err());
    }
}
