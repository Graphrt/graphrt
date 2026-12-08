//! Small questions about expressions, module names and paths that the rules ask.

use oxc_ast::ast::{Argument, BinaryOperator, CallExpression, Expression, ObjectPropertyKind};

use crate::fold::fold;
use crate::host::{classify, host_like};

use super::lists::{
    BUILTIN_MODULES, GLOBAL_SAFE, GLOBALS, HANDLED_GLOBALS, SAFE_MODULES, SENSITIVE_IN_PATH, SENSITIVE_SEGMENTS,
};

/// The name of the class a `new` makes: `Server`, `net.Server`, `net['Server']`.
pub(super) fn new_name(callee: &Expression<'_>) -> Option<String> {
    match callee.get_inner_expression() {
        Expression::Identifier(id) => Some(id.name.as_str().to_owned()),
        _ => member_callee(callee).map(|(_, name)| name),
    }
}

/// The names the scan judges: the CommonJS ones, `process`, `globalThis`, and every global on the list of safe ones or
/// with a rule of its own. A declaration of one of them is `code.shadow`.
pub(super) fn is_judged_name(name: &str) -> bool {
    matches!(name, "module" | "require" | "exports" | "__filename" | "__dirname" | "process" | "globalThis" | "global")
        || (GLOBAL_SAFE.contains(&name) || HANDLED_GLOBALS.contains(&name)) && !matches!(name, "secrets" | "fileOut")
}

/// Whether an import names a module of Node: with the `node:` prefix, or a name Node answers to without it.
pub(super) fn is_builtin(spec: &str) -> bool {
    spec.starts_with("node:") || BUILTIN_MODULES.contains(&spec)
}

/// A module of Node that is not safe to hand on as a value: the load of it is judged only where it is bound to a name
/// or used at once as the object of a call.
pub(super) fn unsafe_builtin(spec: &str) -> bool {
    let module = spec.strip_prefix("node:").unwrap_or(spec);
    is_builtin(spec) && !SAFE_MODULES.contains(&module)
}

/// The object and the name of a callee that is a member, `a.b` or `a['b']` (a key that is a constant). One function
/// for both forms, so that a rule that is true of one is true of the other.
pub(super) fn member_callee<'e, 'a>(callee: &'e Expression<'a>) -> Option<(&'e Expression<'a>, String)> {
    match callee.get_inner_expression() {
        Expression::StaticMemberExpression(member) => Some((&member.object, member.property.name.as_str().to_owned())),
        Expression::ComputedMemberExpression(member) => fold(&member.expression).map(|key| (&member.object, key)),
        _ => None,
    }
}

/// The module a `require('m')`, `import('m')` or `getBuiltinModule('m')` loads when it is a constant, with the
/// load itself (the part of the tree that is the call or the `import(...)`, after parentheses and `await`).
pub(super) fn module_load<'e, 'a>(expression: &'e Expression<'a>) -> Option<(u32, String)> {
    let mut current = expression.get_inner_expression();
    while let Expression::AwaitExpression(wait) = current {
        current = wait.argument.get_inner_expression();
    }
    match current {
        Expression::CallExpression(call) => call_load(call),
        Expression::ImportExpression(import) => Some((import.span.start, fold(&import.source)?)),
        _ => None,
    }
}

/// The module a call loads (`require('m')`, `process.getBuiltinModule('m')`) when it is a constant.
pub(super) fn call_load(call: &CallExpression<'_>) -> Option<(u32, String)> {
    let loads = match call.callee.get_inner_expression() {
        Expression::Identifier(id) => matches!(id.name.as_str(), "require" | "getBuiltinModule"),
        Expression::StaticMemberExpression(member) => member.property.name == "getBuiltinModule",
        _ => false,
    };
    if !loads {
        return None;
    }
    Some((call.span.start, fold(call.arguments.first()?.as_expression()?)?))
}

/// A load of a module that is not safe, with where it starts.
pub(super) fn unsafe_load(expression: &Expression<'_>) -> Option<u32> {
    module_load(expression).filter(|(_, spec)| unsafe_builtin(spec)).map(|(start, _)| start)
}

pub(super) enum Source {
    Env,
    Process,
    Global,
}

/// What a destructuring takes its names from: `process.env`, `process`, `globalThis`.
pub(super) fn destructured_source(init: &Expression<'_>) -> Option<Source> {
    match init.get_inner_expression() {
        Expression::StaticMemberExpression(member)
            if member.object.is_specific_id("process") && member.property.name == "env" =>
        {
            Some(Source::Env)
        }
        Expression::Identifier(id) if id.name == "process" => Some(Source::Process),
        Expression::Identifier(id) if GLOBALS.contains(&id.name.as_str()) => Some(Source::Global),
        _ => None,
    }
}

/// A string literal, or `new URL('literal', import.meta.url)`: a path written in the code.
pub(super) fn literal_path(expression: &Expression<'_>) -> bool {
    match expression.get_inner_expression() {
        Expression::NewExpression(new) if new.callee.is_specific_id("URL") => {
            new.arguments.first().and_then(Argument::as_expression).is_some_and(|first| fold(first).is_some())
        }
        other => fold(other).is_some(),
    }
}

/// `203.0.113.9`: four numbers and nothing else.
pub(super) fn is_dotted_quad(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.len() <= 3 && part.bytes().all(|byte| byte.is_ascii_digit()))
}

pub(super) fn is_number(expression: &Expression<'_>) -> bool {
    matches!(expression.get_inner_expression(), Expression::NumericLiteral(_))
}

/// Whether the arguments of a network call say where it goes: a URL or a host name written in the code, or an
/// options object with one. A URL built from a variable is known only when its first piece holds the host.
pub(super) fn destination_known(arguments: &[Argument<'_>]) -> bool {
    arguments.iter().any(|argument| {
        let Some(expression) = argument.as_expression() else { return false };
        match expression.get_inner_expression() {
            Expression::ObjectExpression(object) => object.properties.iter().any(|property| match property {
                ObjectPropertyKind::ObjectProperty(property) => {
                    matches!(
                        property.key.static_name().as_deref(),
                        Some("host" | "hostname" | "url" | "origin" | "href" | "baseURL" | "baseUrl")
                    ) && text_names_host(&property.value)
                }
                ObjectPropertyKind::SpreadProperty(_) => false,
            }),
            other => text_names_host(other),
        }
    })
}

/// The leftmost piece of a string expression holds `scheme://host` followed by `/`, `?` or `#`, or the string is a
/// host name.
fn text_names_host(expression: &Expression<'_>) -> bool {
    let mut current = expression.get_inner_expression();
    while let Expression::BinaryExpression(binary) = current {
        if binary.operator != BinaryOperator::Addition {
            return false;
        }
        current = binary.left.get_inner_expression();
    }
    let text = match current {
        Expression::StringLiteral(literal) => literal.value.as_str().to_owned(),
        Expression::TemplateLiteral(template) => {
            match template.quasis.first().and_then(|quasi| quasi.value.cooked.as_ref()) {
                Some(first) if template.expressions.is_empty() || !first.as_str().is_empty() => {
                    first.as_str().to_owned()
                }
                _ => return false,
            }
        }
        _ => return false,
    };
    if host_like(&text).is_some() {
        return true;
    }
    let Some((_, rest)) = text.split_once("://") else { return false };
    let Some(end) = rest.find(['/', '?', '#']) else {
        // `https://host` alone is a destination only when nothing is appended to it.
        return matches!(expression.get_inner_expression(), Expression::StringLiteral(_)) && classify(rest).is_some();
    };
    rest.get(..end).is_some_and(|authority| classify(authority).is_some())
}

/// Whether a string names a credential or browser profile location, as a path segment (not inside a host name).
pub(super) fn is_sensitive_path(text: &str) -> bool {
    let segments: Vec<&str> = text.split(['/', '\\']).collect();
    if segments.iter().any(|segment| SENSITIVE_SEGMENTS.contains(segment)) {
        return true;
    }
    if segments.len() >= 2 && segments.iter().any(|segment| SENSITIVE_IN_PATH.contains(segment)) {
        return true;
    }
    text.contains("Application Support/Google/Chrome")
        || text.contains("Google/Chrome/User Data")
        || text.contains("Microsoft/Edge/User Data")
        || text.contains(".config/gcloud")
}

/// A literal path that is not inside the plugin: absolute (but not `/tmp`), going up with `..`, a `file:` URL, a
/// home directory, a Windows drive (with either slash) or a network share.
pub(super) fn path_outside(path: &str) -> bool {
    (path.starts_with('/') && path != "/tmp" && !path.starts_with("/tmp/"))
        || path.starts_with("file:")
        || path.starts_with('~')
        || path.starts_with("\\\\")
        || path.split(['/', '\\']).any(|segment| segment == "..")
        || is_windows_drive(path)
}

pub(super) fn is_windows_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 2
        && bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && matches!(bytes.get(2), Some(b'\\' | b'/'))
}

pub(super) fn shorten(text: &str) -> String {
    let short: String = text.chars().take(60).collect();
    if short.len() < text.len() { format!("{short}...") } else { short }
}
