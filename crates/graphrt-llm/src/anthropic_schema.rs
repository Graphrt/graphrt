//! JSON Schemas for Claude's native structured outputs (`output_config.format`).
//!
//! The Messages API compiles the schema of `output_config: {format: {type:
//! json_schema, schema}}` into a grammar that constrains the answer, but it
//! accepts only part of JSON Schema (see "JSON Schema limitations" in
//! Anthropic's structured outputs guide). [`native_schema`] turns a node's
//! schema into one the API accepts, or says why it cannot, in which case the
//! provider asks for the schema in the system prompt as before:
//!
//! - every object gets `additionalProperties: false` (the API requires it);
//! - constraints the grammar cannot express (`minimum`, `maxLength`,
//!   `maxItems`, unsupported string `format`s, ...) are moved into the
//!   `description`, as Anthropic's SDKs do. The node still checks the answer
//!   against the original schema, so they are enforced all the same;
//! - `oneOf` is sent as `anyOf` (the API asks for that); the node's own check
//!   still requires exactly one match;
//! - a schema the API refuses (`not`, recursion, external `$ref`, objects with
//!   arbitrary keys, more optional or union properties than the API's limits)
//!   is not sent natively.

use serde_json::{Map, Value as Json};

/// Optional properties the API accepts across the schemas of one request.
pub const MAX_OPTIONAL_PROPERTIES: usize = 24;
/// Properties with a union type (`anyOf`, a `type` list) the API accepts across the schemas of one request.
pub const MAX_UNION_PROPERTIES: usize = 16;

/// String `format`s the grammar supports; any other is moved into the description.
const SUPPORTED_FORMATS: &[&str] =
    &["date-time", "time", "date", "duration", "email", "hostname", "uri", "ipv4", "ipv6", "uuid"];

/// Constraints the grammar cannot express: moved into the description.
const DESCRIBED_CONSTRAINTS: &[&str] = &[
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
];

/// Keywords that may stand next to `anyOf` (annotations and definitions).
const ANNOTATIONS: &[&str] =
    &["title", "description", "default", "examples", "$comment", "$schema", "$id", "$defs", "definitions"];

/// Why a schema cannot be sent natively (static, so the check stays small in the binary).
type Refusal = &'static str;

/// Whether the Claude model `model` takes `output_config.format`: the models
/// Anthropic's structured outputs guide lists (Claude Fable and Mythos, Opus
/// 4.5 and later, Sonnet 4.6 and later, Haiku 4.5 and later, and every model
/// of generation 5 and later). Older models (`claude-sonnet-4-5`,
/// `claude-opus-4-1`, `claude-3-...`) and names that are not Claude ids get
/// the schema in the system prompt.
pub fn supports_native_format(model: &str) -> bool {
    let lowered = model.to_ascii_lowercase();
    let Some((_, rest)) = lowered.split_once("claude-") else {
        return false;
    };
    let mut parts = rest.split(|c: char| !c.is_ascii_alphanumeric());
    let family = parts.next().unwrap_or_default();
    if matches!(family, "fable" | "mythos") {
        return true;
    }
    let version = |part: Option<&str>| part.filter(|p| p.len() <= 2).and_then(|p| p.parse::<u32>().ok());
    let (major, minor) = (version(parts.next()), version(parts.next()));
    match (family, major, minor) {
        (_, Some(major), _) if major >= 5 => matches!(family, "opus" | "sonnet" | "haiku"),
        ("opus", Some(4), Some(minor)) => minor >= 5,
        ("sonnet", Some(4), Some(minor)) => minor >= 6,
        ("haiku", Some(4), Some(minor)) => minor >= 5,
        _ => false,
    }
}

/// `schema` adapted for `output_config.format`, or why it cannot be sent there.
pub fn native_schema(schema: &Json) -> Result<Json, Refusal> {
    let mut adapted = schema.clone();
    let mut counts = Counts::default();
    adapt(&mut adapted, &mut counts)?;
    if has_cycle(&adapted, &adapted, &mut Vec::new(), &mut Vec::new()) {
        return Err("the schema is recursive");
    }
    if counts.optional > MAX_OPTIONAL_PROPERTIES {
        return Err("the schema has more than 24 optional properties, the most the API accepts");
    }
    if counts.unions > MAX_UNION_PROPERTIES {
        return Err("the schema has more than 16 properties with a union type, the most the API accepts");
    }
    Ok(adapted)
}

#[derive(Default)]
struct Counts {
    optional: usize,
    unions: usize,
}

fn adapt(node: &mut Json, counts: &mut Counts) -> Result<(), Refusal> {
    let Json::Object(map) = node else {
        return Err("the schema has a boolean subschema");
    };
    if map.contains_key("not") {
        return Err("the schema uses `not`");
    }
    if map.contains_key("patternProperties") {
        return Err("the schema uses `patternProperties`");
    }
    if let Some(one_of) = map.remove("oneOf") {
        if map.contains_key("anyOf") {
            return Err("the schema uses `oneOf` and `anyOf` in one object");
        }
        map.insert("anyOf".to_owned(), one_of);
    }
    check_combinators(map)?;
    check_ref_and_enums(map)?;
    describe_constraints(map);
    adapt_object(map, counts)?;
    if map.contains_key("anyOf") || map.get("type").is_some_and(Json::is_array) {
        counts.unions += 1;
    }
    for (key, value) in map.iter_mut() {
        match (key.as_str(), value) {
            ("properties" | "$defs" | "definitions", Json::Object(entries)) => {
                entries.values_mut().try_for_each(|child| adapt(child, counts))?;
            }
            ("anyOf" | "allOf" | "prefixItems" | "items", Json::Array(items)) => {
                items.iter_mut().try_for_each(|child| adapt(child, counts))?;
            }
            ("items", item @ Json::Object(_)) => adapt(item, counts)?,
            _ => {}
        }
    }
    Ok(())
}

/// `anyOf` and `allOf` in the forms the API takes.
fn check_combinators(map: &Map<String, Json>) -> Result<(), Refusal> {
    if map.contains_key("anyOf") && map.keys().any(|k| k != "anyOf" && !ANNOTATIONS.contains(&k.as_str())) {
        return Err("the schema uses `anyOf` next to keywords such as `type` or `properties`");
    }
    let Some(Json::Array(all_of)) = map.get("allOf") else {
        return Ok(());
    };
    if all_of.len() >= 2 && all_of.iter().any(|s| ["$ref", "anyOf", "allOf"].iter().any(|k| s.get(k).is_some())) {
        return Err("the schema uses `allOf` with a part that is a `$ref`, `anyOf` or `allOf`");
    }
    let mut types = all_of.iter().filter_map(|s| s.get("type"));
    if let Some(first) = types.next()
        && types.any(|t| t != first)
    {
        return Err("the schema uses `allOf` with parts of different types");
    }
    Ok(())
}

fn check_ref_and_enums(map: &Map<String, Json>) -> Result<(), Refusal> {
    if let Some(reference) = map.get("$ref")
        && !reference.as_str().is_some_and(|r| r.starts_with('#'))
    {
        return Err("the schema uses an external `$ref`");
    }
    let scalar = |v: &Json| !v.is_object() && !v.is_array();
    let enum_ok = map.get("enum").is_none_or(|e| e.as_array().is_some_and(|values| values.iter().all(scalar)));
    if !enum_ok || !map.get("const").is_none_or(scalar) {
        return Err("the schema has an `enum` or `const` with objects or arrays");
    }
    Ok(())
}

/// Move the constraints the grammar cannot express into `description`.
fn describe_constraints(map: &mut Map<String, Json>) {
    let mut note = String::new();
    let mut add = |key: &str, value: Json| {
        note.push_str(if note.is_empty() { "(" } else { ", " });
        note.push_str(key);
        note.push_str(": ");
        note.push_str(&value.to_string());
    };
    for key in DESCRIBED_CONSTRAINTS {
        if let Some(value) = map.remove(*key) {
            add(key, value);
        }
    }
    if map.get("minItems").and_then(Json::as_u64).is_some_and(|n| n > 1)
        && let Some(value) = map.remove("minItems")
    {
        add("minItems", value);
    }
    if map.get("format").and_then(Json::as_str).is_some_and(|f| !SUPPORTED_FORMATS.contains(&f))
        && let Some(value) = map.remove("format")
    {
        add("format", value);
    }
    if note.is_empty() {
        return;
    }
    note.push(')');
    if let Some(existing) = map.get("description").and_then(Json::as_str).filter(|d| !d.is_empty()) {
        note.insert(0, ' ');
        note.insert_str(0, existing);
    }
    map.insert("description".to_owned(), Json::String(note));
}

/// An object schema: closed with `additionalProperties: false`, its optional properties counted.
fn adapt_object(map: &mut Map<String, Json>, counts: &mut Counts) -> Result<(), Refusal> {
    let is_object = match map.get("type") {
        Some(Json::String(t)) => t == "object",
        Some(Json::Array(types)) => types.iter().any(|t| t == "object"),
        _ => map.contains_key("properties"),
    };
    if !is_object {
        return Ok(());
    }
    match map.get("additionalProperties") {
        None => {
            map.insert("additionalProperties".to_owned(), Json::Bool(false));
        }
        Some(Json::Bool(false)) => {}
        Some(_) => return Err("the schema has an object with `additionalProperties` other than false"),
    }
    let properties = map.get("properties").and_then(Json::as_object);
    let Some(properties) = properties.filter(|p| !p.is_empty()) else {
        // The API would only ever answer `{}` for it.
        return Err("the schema has an object that lists no properties");
    };
    let required = map.get("required").and_then(Json::as_array).map(Vec::as_slice).unwrap_or_default();
    counts.optional += properties.keys().filter(|k| !required.iter().any(|r| r == k.as_str())).count();
    Ok(())
}

/// Whether `node` reaches a `$ref` of `root` that is already on `stack` (or `#`): a recursive schema.
/// `done` keeps the definitions already found free of cycles, so each is walked once.
fn has_cycle<'a>(root: &'a Json, node: &'a Json, stack: &mut Vec<&'a str>, done: &mut Vec<&'a str>) -> bool {
    match node {
        Json::Object(map) => {
            if let Some(reference) = map.get("$ref").and_then(Json::as_str) {
                if reference == "#" || stack.contains(&reference) {
                    return true;
                }
                if !done.contains(&reference)
                    && let Some(definition) = resolve(root, reference)
                {
                    stack.push(reference);
                    if has_cycle(root, definition, stack, done) {
                        return true;
                    }
                    stack.pop();
                    done.push(reference);
                }
            }
            map.values().any(|child| has_cycle(root, child, stack, done))
        }
        Json::Array(items) => items.iter().any(|child| has_cycle(root, child, stack, done)),
        _ => false,
    }
}

/// The definition a local `$ref` (`#/$defs/name` or `#/definitions/name`) names.
fn resolve<'a>(root: &'a Json, reference: &str) -> Option<&'a Json> {
    let (key, name) = reference.strip_prefix("#/")?.split_once('/')?;
    root.get(key)?.get(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use serde_json::json;

    #[test]
    fn models_listed_by_the_guide_take_the_native_format() {
        for model in [
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-2",
            "claude-mythos-preview",
            "claude-opus-5",
            "claude-sonnet-5",
            "claude-opus-4-8",
            "claude-opus-4-5-20251101",
            "claude-sonnet-4-6",
            "claude-haiku-4-5-20251001",
            "claude-haiku-4-5",
        ] {
            assert!(supports_native_format(model), "{model}");
        }
        for model in [
            "claude-sonnet-4-5",
            "claude-opus-4-1",
            "claude-sonnet-4-20250514",
            "claude-opus-4-20250514",
            "claude-3-5-haiku-latest",
            "claude-3-7-sonnet-20250219",
            "my-proxy-alias",
            "",
        ] {
            assert!(!supports_native_format(model), "{model}");
        }
    }

    #[test]
    fn objects_are_closed_and_constraints_move_into_the_description() {
        let schema = json!({
            "type": "object",
            "required": ["age", "tags"],
            "properties": {
                "age": {"type": "integer", "minimum": 0, "maximum": 150, "description": "Age in years"},
                "name": {"type": "string", "maxLength": 20, "pattern": "^[a-z]+$"},
                "tags": {"type": "array", "minItems": 2, "items": {"type": "object", "properties": {"k": {"type": "string"}}}},
                "when": {"type": "string", "format": "date"},
                "site": {"type": "string", "format": "idn-hostname"}
            }
        });
        let adapted = native_schema(&schema).unwrap();
        assert_eq!(adapted["additionalProperties"], false);
        assert_eq!(adapted["properties"]["tags"]["items"]["additionalProperties"], false);
        let age = &adapted["properties"]["age"];
        assert!(age.get("minimum").is_none() && age.get("maximum").is_none());
        assert_eq!(age["description"], "Age in years (minimum: 0, maximum: 150)");
        assert_eq!(adapted["properties"]["name"]["description"], "(maxLength: 20)");
        assert_eq!(adapted["properties"]["name"]["pattern"], "^[a-z]+$");
        assert_eq!(adapted["properties"]["tags"]["description"], "(minItems: 2)");
        assert_eq!(adapted["properties"]["when"]["format"], "date");
        assert!(adapted["properties"]["site"].get("format").is_none());
        // The original is untouched: the node checks the answer against it.
        assert_eq!(schema["properties"]["age"]["minimum"], 0);
    }

    #[test]
    fn one_of_is_sent_as_any_of() {
        let schema = json!({"type": "object", "required": ["v"], "properties": {
            "v": {"oneOf": [{"type": "string"}, {"type": "integer"}]}
        }});
        let adapted = native_schema(&schema).unwrap();
        assert!(adapted["properties"]["v"].get("oneOf").is_none());
        assert_eq!(adapted["properties"]["v"]["anyOf"][1]["type"], "integer");
    }

    #[test]
    fn schemas_the_api_refuses_are_not_sent_natively() {
        let refused = [
            (json!({"type": "object"}), "lists no properties"),
            (
                json!({"type": "object", "properties": {"a": {"type": "string"}}, "additionalProperties": true}),
                "additionalProperties",
            ),
            (json!({"type": "object", "properties": {"a": {"not": {"type": "string"}}}}), "`not`"),
            (json!({"type": "object", "properties": {"a": {"$ref": "https://example.com/s.json"}}}), "external"),
            (json!({"type": "string", "enum": [{"a": 1}]}), "`enum`"),
            (
                json!({"type": "object", "properties": {"a": {"type": "string", "anyOf": [{"minLength": 1}]}}}),
                "next to",
            ),
            (json!({"allOf": [{"type": "string"}, {"type": "integer"}]}), "different types"),
            (
                json!({"type": "object", "properties": {"m": {"type": "object", "patternProperties": {"^x": {}}}}}),
                "patternProperties",
            ),
            (
                json!({"$defs": {"node": {"type": "object", "properties": {"next": {"$ref": "#/$defs/node"}}}}, "$ref": "#/$defs/node"}),
                "recursive",
            ),
            (json!({"type": "object", "properties": {"child": {"$ref": "#"}}}), "recursive"),
        ];
        for (schema, reason) in refused {
            let problem = native_schema(&schema).unwrap_err();
            assert!(problem.contains(reason), "{schema}: {problem}");
        }
    }

    #[test]
    fn definitions_that_refer_to_each_other_without_a_cycle_are_accepted() {
        let schema = json!({
            "$defs": {"a": {"type": "object", "required": ["b"], "properties": {"b": {"$ref": "#/$defs/b"}}},
                      "b": {"type": "string"}},
            "type": "object", "required": ["x"], "properties": {"x": {"$ref": "#/$defs/a"}}
        });
        let adapted = native_schema(&schema).unwrap();
        assert_eq!(adapted["$defs"]["a"]["additionalProperties"], false);
    }

    #[test]
    fn the_api_limits_on_optional_and_union_properties_are_kept() {
        let optional: Map<String, Json> = (0..25).map(|i| (format!("p{i}"), json!({"type": "string"}))).collect();
        let problem = native_schema(&json!({"type": "object", "properties": optional})).unwrap_err();
        assert!(problem.contains("more than 24 optional"), "{problem}");

        let unions: Map<String, Json> =
            (0..17).map(|i| (format!("p{i}"), json!({"type": ["string", "null"]}))).collect();
        let required: Vec<String> = unions.keys().cloned().collect();
        let problem =
            native_schema(&json!({"type": "object", "properties": unions, "required": required})).unwrap_err();
        assert!(problem.contains("more than 16 properties with a union type"), "{problem}");
    }
}
