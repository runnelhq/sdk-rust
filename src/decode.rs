//! Decoding of configurations: texts in number and boolean fields are converted (resolved
//! variables arrive as text), values that do not fit get messages without Rust type names.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json};

use crate::schema::{ConfigSchema, FORMAT_CONNECTION};
use crate::{Error, Problem};

/// Decodes the configuration Runnel sent into the type of the action, transform or
/// connection type.
pub(crate) fn decode<C: DeserializeOwned>(
    raw: Option<&serde_json::value::RawValue>,
    s: &ConfigSchema,
) -> Result<C, Error> {
    let mut v = parse(raw)?;
    coerce(s, &mut v);
    check(s, &v, "")?;
    serde_json::from_value(v).map_err(|e| invalid(&e))
}

/// The configuration for transform.init as far as it is known.
pub(crate) struct Lenient<C> {
    pub(crate) config: C,
    /// Paths whose values contain a variable or an expression.
    pub(crate) unresolved: Vec<String>,
    /// Numbers written in the file that the field cannot hold.
    pub(crate) problems: Vec<Problem>,
}

/// Decodes the configuration for transform.init, where values may still be `${…}`: values
/// that do not fit get their default. Entries of lists and maps stay in place, so that the
/// other values and the paths of problems are right.
pub(crate) fn decode_lenient<C: DeserializeOwned>(
    raw: Option<&serde_json::value::RawValue>,
    s: &ConfigSchema,
) -> Result<Lenient<C>, Error> {
    let mut v = parse(raw)?;
    let mut unresolved = Vec::new();
    find_unresolved(&v, "", &mut unresolved);
    coerce(s, &mut v);
    let mut problems = Vec::new();
    if let Json::Object(m) = &mut v {
        relax_fields(s, m, "", &mut problems);
    }
    let config = match serde_json::from_value(v.clone()) {
        Ok(c) => c,
        Err(e) => {
            // A type of the plugin that the schema does not describe, e.g. an enum, or a
            // struct without defaults: leave out the fields with unknown values that do not
            // fit on their own.
            if let Json::Object(m) = &mut v {
                m.retain(|k, item| {
                    !unresolved.iter().any(|p| is_below(p, k)) || {
                        let alone = Map::from_iter([(k.clone(), item.clone())]);
                        serde_json::from_value::<C>(Json::Object(alone)).is_ok()
                    }
                });
            }
            serde_json::from_value(v).map_err(|_| invalid(&e))?
        }
    };
    Ok(Lenient {
        config,
        unresolved,
        problems,
    })
}

fn invalid(e: &serde_json::Error) -> Error {
    format!("invalid configuration: {}", strip_position(&e.to_string())).into()
}

/// Whether path is the field or a value inside it.
fn is_below(path: &str, field: &str) -> bool {
    path.strip_prefix(field)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

fn join(path: &str, field: &str) -> String {
    if path.is_empty() {
        field.to_string()
    } else {
        format!("{path}.{field}")
    }
}

/// Collects the paths of texts with `${…}` or `{{ … }}`.
fn find_unresolved(v: &Json, path: &str, found: &mut Vec<String>) {
    match v {
        // "$${" is an escaped "${" (Runnel, internal/vars).
        Json::String(t) if t.replace("$${", "").contains("${") || t.contains("{{") => found.push(path.to_string()),
        Json::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                find_unresolved(item, &format!("{path}[{i}]"), found);
            }
        }
        Json::Object(m) => {
            for (k, item) in m {
                find_unresolved(item, &join(path, k), found);
            }
        }
        _ => {}
    }
}

/// Removes the fields of a struct whose values do not fit, so that they get their default.
fn relax_fields(s: &ConfigSchema, m: &mut Map<String, Json>, path: &str, problems: &mut Vec<Problem>) {
    m.retain(|k, item| match s.property(k) {
        Some(ps) => relax(ps, item, &join(path, k), problems),
        None => true,
    });
}

/// Makes a value fit its schema where parts of it do not; false if the value itself does
/// not fit.
fn relax(s: &ConfigSchema, v: &mut Json, path: &str, problems: &mut Vec<Problem>) -> bool {
    if let Some(cs) = s.connection_fields() {
        return relax(cs, v, path, problems);
    }
    match (s.type_.as_deref(), v) {
        (Some("array"), Json::Array(items)) => {
            if let Some(is) = &s.items {
                for (i, item) in items.iter_mut().enumerate() {
                    relax_entry(is, item, &format!("{path}[{i}]"), problems);
                }
            }
            true
        }
        (Some("object"), Json::Object(m)) => {
            if let Some(vs) = s.map_values() {
                for (k, item) in m.iter_mut() {
                    relax_entry(vs, item, &join(path, k), problems);
                }
            } else {
                relax_fields(s, m, path, problems);
            }
            true
        }
        (_, v) => match check(s, v, path) {
            Ok(()) => true,
            Err(e) => {
                // Runnel knows the types, but not how large a number the plugin can take.
                if s.type_.as_deref() == Some("integer") && is_whole(v) {
                    problems.push(Problem::error(path, e.to_string()));
                }
                false
            }
        },
    }
}

/// Like relax, but an entry of a list or map that does not fit becomes empty.
fn relax_entry(s: &ConfigSchema, v: &mut Json, path: &str, problems: &mut Vec<Problem>) {
    if !relax(s, v, path, problems) {
        *v = match s.type_.as_deref() {
            Some("integer") => Json::from(0),
            Some("number") => Json::from(0.0),
            Some("boolean") => Json::Bool(false),
            Some("array") => Json::Array(Vec::new()),
            Some("object") => Json::Object(Map::new()),
            _ => Json::String(String::new()),
        };
    }
}

fn is_whole(v: &Json) -> bool {
    v.is_i64() || v.is_u64()
}

fn parse(raw: Option<&serde_json::value::RawValue>) -> Result<Json, Error> {
    let text = raw.map(|r| r.get()).unwrap_or("null");
    let v: Json = serde_json::from_str(text).map_err(|e| format!("invalid configuration: {e}"))?;
    Ok(if v.is_null() { Json::Object(Map::new()) } else { v })
}

/// Converts texts in fields of type integer, number or boolean: after Runnel resolved
/// `${…}` and `{{ … }}`, a number from a variable may arrive as text. A connection that
/// arrives as name only (transform.init) becomes `{"name": …}`; the fields of a resolved
/// one are converted like the others. Fields with null are removed, so that they get their
/// default; null inside a value of any type is part of it and stays.
pub(crate) fn coerce(s: &ConfigSchema, v: &mut Json) {
    match v {
        Json::String(text) => {
            if s.format.as_deref() == Some(FORMAT_CONNECTION) {
                let mut m = Map::new();
                m.insert("name".into(), Json::String(std::mem::take(text)));
                *v = Json::Object(m);
                return;
            }
            let t = text.trim();
            let new = match s.type_.as_deref() {
                Some("integer") => match t.parse::<i64>() {
                    Ok(n) => Some(Json::from(n)),
                    Err(_) => t.parse::<u64>().ok().map(Json::from),
                },
                Some("number") => t
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(Json::Number),
                Some("boolean") => parse_bool(t).map(Json::Bool),
                _ => None,
            };
            if let Some(n) = new {
                *v = n;
            }
        }
        Json::Object(m) => {
            if let Some(cs) = s.connection_fields() {
                return coerce(cs, v);
            }
            if s.is_any() || s.map_values().is_some_and(ConfigSchema::is_any) {
                return;
            }
            m.retain(|_, item| !item.is_null());
            for (k, item) in m.iter_mut() {
                if let Some(ps) = s.property(k) {
                    coerce(ps, item);
                } else if let Some(vs) = s.map_values() {
                    coerce(vs, item);
                }
            }
        }
        Json::Array(items) => {
            if let Some(is) = &s.items {
                for item in items {
                    coerce(is, item);
                }
            }
        }
        _ => {}
    }
}

/// Like strconv.ParseBool of Go, which Runnel uses for the same purpose.
fn parse_bool(t: &str) -> Option<bool> {
    match t {
        "1" | "t" | "T" | "true" | "TRUE" | "True" => Some(true),
        "0" | "f" | "F" | "false" | "FALSE" | "False" => Some(false),
        _ => None,
    }
}

/// Checks the JSON types of the values against the schema, so that a mistake gets a
/// message such as `field "times": expected a whole number, got string`.
fn check(s: &ConfigSchema, v: &Json, path: &str) -> Result<(), Error> {
    let where_ = if path.is_empty() {
        "configuration".to_string()
    } else {
        format!("field {path:?}")
    };
    let fail =
        |expected: &str| -> Result<(), Error> { Err(format!("{where_}: expected {expected}, got {}", kind(v)).into()) };
    if s.format.as_deref() == Some(FORMAT_CONNECTION) {
        return match s.connection_fields() {
            _ if !v.is_object() => fail("a connection"),
            Some(cs) => check(cs, v, path),
            None => Ok(()),
        };
    }
    match s.type_.as_deref() {
        Some("string") if !v.is_string() => fail("a text"),
        Some("boolean") if !v.is_boolean() => fail("true or false"),
        Some("integer") => match v.as_number() {
            Some(n) if n.is_i64() || n.is_u64() => {
                if s.minimum.is_some_and(|min| n.as_i64().is_some_and(|i| i < min)) {
                    return fail("a whole number not below 0");
                }
                let i = n.as_i64().map(i128::from).or(n.as_u64().map(i128::from));
                match (i, s.range) {
                    (Some(i), Some((min, max))) if i < min || i > max => {
                        Err(format!("{where_}: expected a whole number from {min} to {max}, got {i}").into())
                    }
                    _ => Ok(()),
                }
            }
            _ => fail("a whole number"),
        },
        Some("number") if !v.is_number() => fail("a number"),
        Some("array") => match v {
            Json::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    if let Some(is) = &s.items {
                        check(is, item, &format!("{path}[{i}]"))?;
                    }
                }
                Ok(())
            }
            _ => fail("a list"),
        },
        Some("object") => match v {
            Json::Object(m) => {
                for (k, item) in m {
                    let sub = join(path, k);
                    if let Some(ps) = s.property(k) {
                        check(ps, item, &sub)?;
                    } else if let Some(vs) = s.map_values() {
                        check(vs, item, &sub)?;
                    }
                }
                Ok(())
            }
            _ => fail("a mapping"),
        },
        _ => Ok(()),
    }
}

fn kind(v: &Json) -> &'static str {
    match v {
        Json::Null => "null",
        Json::Bool(_) => "bool",
        Json::Number(_) => "number",
        Json::String(_) => "string",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    }
}

/// serde_json adds "at line 1 column 5" to errors; for a configuration that means nothing.
fn strip_position(msg: &str) -> String {
    match msg.rfind(" at line ") {
        Some(i) => msg[..i].to_string(),
        None => msg.to_string(),
    }
}
