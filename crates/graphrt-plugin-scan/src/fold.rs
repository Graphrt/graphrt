//! Constant folding of string expressions, so `['child', 'process'].join('_')`, `'child_' + 'process'`,
//! `String.fromCharCode(...)`, `atob('...')` and `'ssecorp_dlihc'.split('').reverse().join('')` are read as the
//! text they build. What cannot be folded is not a constant, and the rules treat it as not analysable.

use oxc_ast::ast::{Argument, ArrayExpressionElement, BinaryOperator, Expression};

const MAX_STRING: usize = 64 * 1024;
const MAX_DEPTH: usize = 32;

/// A folded value: a string or an array of strings.
#[derive(Clone, Debug)]
enum Value {
    Text(String),
    List(Vec<String>),
}

/// The text `expression` always evaluates to, when it is a constant string.
pub(crate) fn fold(expression: &Expression<'_>) -> Option<String> {
    match value(expression, 0)? {
        Value::Text(text) => Some(text),
        Value::List(_) => None,
    }
}

fn value(expression: &Expression<'_>, depth: usize) -> Option<Value> {
    if depth > MAX_DEPTH {
        return None;
    }
    match expression.get_inner_expression() {
        Expression::StringLiteral(literal) => Some(Value::Text(literal.value.as_str().to_owned())),
        Expression::NumericLiteral(number) => Some(Value::Text(number.value.to_string())),
        Expression::TemplateLiteral(template) => template_value(template, depth),
        Expression::BinaryExpression(binary) if binary.operator == BinaryOperator::Addition => {
            let (Value::Text(left), Value::Text(right)) =
                (value(&binary.left, depth + 1)?, value(&binary.right, depth + 1)?)
            else {
                return None;
            };
            (left.len() + right.len() <= MAX_STRING).then(|| Value::Text(left + &right))
        }
        Expression::ArrayExpression(array) => {
            let mut items = Vec::new();
            for element in &array.elements {
                let expression = match element {
                    ArrayExpressionElement::SpreadElement(_) | ArrayExpressionElement::Elision(_) => return None,
                    other => other.as_expression()?,
                };
                match value(expression, depth + 1)? {
                    Value::Text(text) => items.push(text),
                    Value::List(_) => return None,
                }
            }
            Some(Value::List(items))
        }
        Expression::CallExpression(call) => call_value(call, depth),
        _ => None,
    }
}

/// The text of a template literal whose expressions are all constants.
pub(crate) fn fold_template(template: &oxc_ast::ast::TemplateLiteral<'_>) -> Option<String> {
    match template_value(template, 0)? {
        Value::Text(text) => Some(text),
        Value::List(_) => None,
    }
}

fn template_value(template: &oxc_ast::ast::TemplateLiteral<'_>, depth: usize) -> Option<Value> {
    let mut text = String::new();
    for (index, quasi) in template.quasis.iter().enumerate() {
        text.push_str(quasi.value.cooked.as_ref()?.as_str());
        if let Some(inner) = template.expressions.get(index) {
            match value(inner, depth + 1)? {
                Value::Text(part) => text.push_str(&part),
                Value::List(_) => return None,
            }
        }
        if text.len() > MAX_STRING {
            return None;
        }
    }
    Some(Value::Text(text))
}

fn argument_text(argument: &Argument<'_>, depth: usize) -> Option<String> {
    match value(argument.as_expression()?, depth + 1)? {
        Value::Text(text) => Some(text),
        Value::List(_) => None,
    }
}

fn argument_number(argument: &Argument<'_>) -> Option<f64> {
    match argument.as_expression()?.get_inner_expression() {
        Expression::NumericLiteral(number) => Some(number.value),
        _ => None,
    }
}

fn call_value(call: &oxc_ast::ast::CallExpression<'_>, depth: usize) -> Option<Value> {
    match call.callee.get_inner_expression() {
        Expression::Identifier(function) => match function.name.as_str() {
            "atob" => {
                let bytes = base64_decode(&argument_text(call.arguments.first()?, depth)?)?;
                Some(Value::Text(bytes.iter().map(|byte| char::from(*byte)).collect()))
            }
            "decodeURIComponent" | "unescape" | "String" => {
                let text = argument_text(call.arguments.first()?, depth)?;
                Some(Value::Text(if function.name == "String" { text } else { percent_decode(&text)? }))
            }
            _ => None,
        },
        Expression::StaticMemberExpression(member) => {
            let method = member.property.name.as_str();
            // `String.fromCharCode(99, 104)` and `Buffer.from('...', 'base64').toString()` have no folded receiver.
            if let Expression::Identifier(object) = member.object.get_inner_expression() {
                if object.name == "String" && method == "fromCharCode" {
                    let mut text = String::new();
                    for argument in &call.arguments {
                        let code = argument_number(argument)?;
                        text.push(char::from_u32(u32::try_from(i64::try_from(code as i128).ok()?).ok()?)?);
                    }
                    return Some(Value::Text(text));
                }
                return None;
            }
            if method == "toString" {
                return buffer_to_string(&member.object, depth);
            }
            let receiver = value(&member.object, depth + 1)?;
            apply(receiver, method, &call.arguments, depth)
        }
        _ => None,
    }
}

/// `Buffer.from('...', 'base64'|'hex'|'utf8').toString(...)`.
fn buffer_to_string(receiver: &Expression<'_>, depth: usize) -> Option<Value> {
    let Expression::CallExpression(inner) = receiver.get_inner_expression() else { return None };
    let Expression::StaticMemberExpression(member) = inner.callee.get_inner_expression() else { return None };
    if member.property.name != "from" || !member.object.is_specific_id("Buffer") {
        return None;
    }
    let text = argument_text(inner.arguments.first()?, depth)?;
    let encoding = inner.arguments.get(1).map_or(Some("utf8".to_owned()), |argument| argument_text(argument, depth))?;
    let bytes = match encoding.as_str() {
        "base64" | "base64url" => base64_decode(&text)?,
        "hex" => hex_decode(&text)?,
        "utf8" | "utf-8" => text.into_bytes(),
        _ => return None,
    };
    Some(Value::Text(String::from_utf8_lossy(&bytes).into_owned()))
}

fn apply(receiver: Value, method: &str, arguments: &[Argument<'_>], depth: usize) -> Option<Value> {
    let text_arg = |index: usize| arguments.get(index).and_then(|argument| argument_text(argument, depth));
    match (receiver, method) {
        (Value::List(items), "join") => {
            let separator = if arguments.is_empty() { ",".to_owned() } else { text_arg(0)? };
            Some(Value::Text(items.join(&separator)))
        }
        (Value::List(mut items), "reverse") => {
            items.reverse();
            Some(Value::List(items))
        }
        (Value::List(items), "concat") => {
            let mut items = items;
            for argument in arguments {
                match value(argument.as_expression()?, depth + 1)? {
                    Value::Text(text) => items.push(text),
                    Value::List(more) => items.extend(more),
                }
            }
            Some(Value::List(items))
        }
        (Value::Text(text), "split") => {
            let separator = text_arg(0)?;
            let parts: Vec<String> = if separator.is_empty() {
                text.chars().map(String::from).collect()
            } else {
                text.split(separator.as_str()).map(str::to_owned).collect()
            };
            Some(Value::List(parts))
        }
        (Value::Text(text), "concat") => {
            let mut text = text;
            for index in 0..arguments.len() {
                text.push_str(&text_arg(index)?);
            }
            (text.len() <= MAX_STRING).then_some(Value::Text(text))
        }
        (Value::Text(text), "toLowerCase") => Some(Value::Text(text.to_lowercase())),
        (Value::Text(text), "toUpperCase") => Some(Value::Text(text.to_uppercase())),
        (Value::Text(text), "trim") => Some(Value::Text(text.trim().to_owned())),
        (Value::Text(text), "toString" | "valueOf") => Some(Value::Text(text)),
        (Value::Text(text), "replace" | "replaceAll") => {
            let (from, to) = (text_arg(0)?, text_arg(1)?);
            Some(Value::Text(if method == "replace" { text.replacen(&from, &to, 1) } else { text.replace(&from, &to) }))
        }
        (Value::Text(text), "slice" | "substring" | "substr") => {
            let chars: Vec<char> = text.chars().collect();
            let start = number(arguments.first()?)?;
            let end = arguments.get(1).map_or(Some(chars.len() as f64), number)?;
            let (start, end) = if method == "substr" { (start, start + end) } else { (start, end) };
            let clamp = |value: f64| -> usize {
                let value = if value < 0.0 && method == "slice" { chars.len() as f64 + value } else { value };
                value.clamp(0.0, chars.len() as f64) as usize
            };
            let (start, end) = (clamp(start), clamp(end));
            Some(Value::Text(chars.get(start..end.max(start))?.iter().collect()))
        }
        _ => None,
    }
}

fn number(argument: &Argument<'_>) -> Option<f64> {
    argument_number(argument)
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

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if (text.len() & 1) != 0 {
        return None;
    }
    (0..text.len() / 2).map(|index| u8::from_str_radix(text.get(index * 2..index * 2 + 2)?, 16).ok()).collect()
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
