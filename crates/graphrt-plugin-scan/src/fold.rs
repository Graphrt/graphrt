//! Constant folding, kept to what is certain: a string literal, a template literal without expressions, and the
//! concatenation of those. Everything else (`substring`, `fromCharCode`, `atob`, `join`, a template with an
//! expression, a variable) is not folded: the scan does not compute what the engine would compute, because every
//! function it imitated was imitated slightly wrong, and a wrong value reads as a safe one. What is not a
//! constant is unknown, and unknown is never clean.

use oxc_ast::ast::{BinaryOperator, Expression, TemplateLiteral};

const MAX_STRING: usize = 64 * 1024;
const MAX_DEPTH: usize = 64;

/// The text `expression` is, when it is a literal or a concatenation of literals.
pub(crate) fn fold(expression: &Expression<'_>) -> Option<String> {
    value(expression, 0)
}

/// The text of a template literal without expressions.
pub(crate) fn fold_template(template: &TemplateLiteral<'_>) -> Option<String> {
    if !template.expressions.is_empty() {
        return None;
    }
    Some(template.quasis.first()?.value.cooked.as_ref()?.as_str().to_owned())
}

fn value(expression: &Expression<'_>, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    match expression.get_inner_expression() {
        Expression::StringLiteral(literal) => Some(literal.value.as_str().to_owned()),
        Expression::TemplateLiteral(template) => fold_template(template),
        Expression::BinaryExpression(binary) if binary.operator == BinaryOperator::Addition => {
            let (left, right) = (value(&binary.left, depth + 1)?, value(&binary.right, depth + 1)?);
            (left.len() + right.len() <= MAX_STRING).then(|| left + &right)
        }
        _ => None,
    }
}

/// Standard or URL safe base64, padding optional, white space ignored.
pub(crate) fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut bits: u32 = 0;
    let mut count = 0;
    let mut out = Vec::new();
    for ch in text.chars() {
        let value = match ch {
            'A'..='Z' => ch as u32 - 'A' as u32,
            'a'..='z' => ch as u32 - 'a' as u32 + 26,
            '0'..='9' => ch as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            '=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        bits = (bits << 6) | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push(u8::try_from((bits >> count) & 0xff).ok()?);
        }
        if out.len() > MAX_STRING * 16 {
            return None;
        }
    }
    Some(out)
}

/// `%41` to `A`. `None` for a bad escape.
pub(crate) fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_percent_decode() {
        assert_eq!(base64_decode("Y2hpbGRfcHJvY2Vzcw==").as_deref(), Some(&b"child_process"[..]));
        assert_eq!(base64_decode("Y2hpbGRfcHJvY2Vzcw").as_deref(), Some(&b"child_process"[..]));
        assert_eq!(base64_decode("not base64!"), None);
        assert_eq!(percent_decode("a%20b%41").as_deref(), Some("a bA"));
        assert_eq!(percent_decode("%zz"), None);
    }
}
