use libhue::ResourceId;
use serde_json::{Map, Value};

use crate::outcome::ToolFailure;

pub(crate) fn object(arguments: &Value) -> Result<&Map<String, Value>, ToolFailure> {
    arguments
        .as_object()
        .ok_or_else(|| ToolFailure::validation("arguments must be a JSON object"))
}

pub(crate) fn nested_object<'a>(
    value: &'a Value,
    path: &str,
) -> Result<&'a Map<String, Value>, ToolFailure> {
    value
        .as_object()
        .ok_or_else(|| invalid_type(path, "a JSON object"))
}

pub(crate) fn join_path(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_owned()
    } else {
        format!("{prefix}.{key}")
    }
}

pub(crate) fn reject_unknown_fields(
    map: &Map<String, Value>,
    allowed: &[&str],
    prefix: &str,
) -> Result<(), ToolFailure> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ToolFailure::validation(format!(
                "unknown argument: {}",
                join_path(prefix, key)
            )));
        }
    }
    Ok(())
}

pub(crate) fn optional_bool_field(
    map: &Map<String, Value>,
    key: &str,
) -> Result<Option<bool>, ToolFailure> {
    match map.get(key) {
        None => Ok(None),
        Some(value) => Ok(Some(as_bool(value, key)?)),
    }
}

pub(crate) fn required_field<'a>(
    map: &'a Map<String, Value>,
    key: &str,
    prefix: &str,
) -> Result<&'a Value, ToolFailure> {
    map.get(key).ok_or_else(|| {
        ToolFailure::validation(format!(
            "missing required argument: {}",
            join_path(prefix, key)
        ))
    })
}

pub(crate) fn required_id(arguments: &Value) -> Result<ResourceId, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id"], "")?;
    id_field(map)
}

pub(crate) fn id_field(map: &Map<String, Value>) -> Result<ResourceId, ToolFailure> {
    let value = required_field(map, "id", "")?;
    let text = as_string(value, "id")?;
    ResourceId::parse(text).map_err(|error| {
        ToolFailure::validation(format!("invalid argument id: {}", error.context()))
    })
}

pub(crate) fn as_string<'a>(value: &'a Value, path: &str) -> Result<&'a str, ToolFailure> {
    value
        .as_str()
        .ok_or_else(|| invalid_type(path, "a string"))
}

pub(crate) fn as_bool(value: &Value, path: &str) -> Result<bool, ToolFailure> {
    value
        .as_bool()
        .ok_or_else(|| invalid_type(path, "a boolean"))
}

pub(crate) fn as_f64(value: &Value, path: &str) -> Result<f64, ToolFailure> {
    value
        .as_f64()
        .ok_or_else(|| invalid_type(path, "a number"))
}

pub(crate) fn as_u16(value: &Value, path: &str) -> Result<u16, ToolFailure> {
    let number = as_uint(value, path, u16::MAX as u64)?;
    Ok(number as u16)
}

pub(crate) fn as_u32(value: &Value, path: &str) -> Result<u32, ToolFailure> {
    let number = as_uint(value, path, u32::MAX as u64)?;
    Ok(number as u32)
}

fn as_uint(value: &Value, path: &str, max: u64) -> Result<u64, ToolFailure> {
    let number = value
        .as_u64()
        .ok_or_else(|| invalid_type(path, "a non-negative integer"))?;
    if number > max {
        return Err(ToolFailure::validation(format!(
            "argument {path} is out of range"
        )));
    }
    Ok(number)
}

pub(crate) fn as_array<'a>(value: &'a Value, path: &str) -> Result<&'a Vec<Value>, ToolFailure> {
    value
        .as_array()
        .ok_or_else(|| invalid_type(path, "an array"))
}

pub(crate) fn as_variant<T: Copy>(
    value: &Value,
    path: &str,
    variants: &[(&str, T)],
) -> Result<T, ToolFailure> {
    let text = as_string(value, path)?;
    for (name, variant) in variants {
        if *name == text {
            return Ok(*variant);
        }
    }
    let names: Vec<&str> = variants.iter().map(|(name, _)| *name).collect();
    Err(ToolFailure::validation(format!(
        "argument {path} must be one of: {}",
        names.join(", ")
    )))
}

fn invalid_type(path: &str, expected: &str) -> ToolFailure {
    ToolFailure::validation(format!("argument {path} must be {expected}"))
}

pub(crate) fn optional_request_id(
    map: &Map<String, Value>,
) -> Result<Option<String>, ToolFailure> {
    match map.get("request_id") {
        None => Ok(None),
        Some(value) => {
            let text = as_string(value, "request_id")?;
            if text.is_empty()
                || text.len() > 128
                || !text
                    .chars()
                    .all(|item| item.is_ascii_alphanumeric() || item == '_' || item == '-')
            {
                return Err(ToolFailure::validation(
                    "argument request_id must be 1 to 128 characters of letters, digits, underscore, or hyphen",
                ));
            }
            Ok(Some(text.to_owned()))
        }
    }
}
