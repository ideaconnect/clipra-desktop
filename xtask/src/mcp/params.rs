//! The arguments of a tool call, checked against the tool's input schema. An unknown name is
//! refused, so that a misspelt option is not silently ignored; values are taken leniently where
//! the meaning is clear (`"true"` for true, `"600"` for 600, `"x"` for `["x"]`).

use std::ffi::OsString;

use anyhow::{Result, bail};
use serde_json::{Map, Value};

pub struct Params(Map<String, Value>);

impl Params {
    pub fn parse(
        arguments: Option<&Value>,
        properties: &Map<String, Value>,
        required: &[&str],
    ) -> Result<Self> {
        let given = match arguments {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => bail!("the arguments must be an object"),
        };
        let mut checked = Map::new();
        for (name, value) in given {
            let Some(schema) = properties.get(&name) else {
                let known: Vec<&str> = properties.keys().map(String::as_str).collect();
                if known.is_empty() {
                    bail!("unknown argument `{name}`: this tool takes none");
                }
                bail!(
                    "unknown argument `{name}`; this tool takes: {}",
                    known.join(", ")
                );
            };
            if value.is_null() {
                continue;
            }
            let value = coerce(&name, value, schema)?;
            checked.insert(name, value);
        }
        for name in required {
            if !checked.contains_key(*name) {
                bail!("`{name}` is required");
            }
        }
        Ok(Self(checked))
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flag_or(name, false)
    }

    pub fn flag_or(&self, name: &str, default: bool) -> bool {
        self.0.get(name).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn string(&self, name: &str) -> Option<String> {
        self.0
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .filter(|s| !s.is_empty())
    }

    pub fn number(&self, name: &str) -> Option<u64> {
        self.0.get(name).and_then(Value::as_u64)
    }

    pub fn strings(&self, name: &str) -> Vec<String> {
        self.0
            .get(name)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The `env` argument: environment variables for the commands.
    pub fn env(&self) -> Vec<(String, OsString)> {
        self.0
            .get("env")
            .and_then(Value::as_object)
            .map(|vars| {
                vars.iter()
                    .filter_map(|(k, v)| Some((k.clone(), OsString::from(v.as_str()?))))
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn coerce(name: &str, value: Value, schema: &Value) -> Result<Value> {
    let kind = schema.get("type").and_then(Value::as_str).unwrap_or("");
    let value = match (kind, value) {
        ("boolean", Value::Bool(b)) => Value::Bool(b),
        ("boolean", Value::String(s)) if s == "true" || s == "false" => Value::Bool(s == "true"),
        ("boolean", _) => bail!("`{name}` must be true or false"),
        ("integer", Value::Number(n)) if n.as_u64().is_some() => Value::Number(n),
        ("integer", Value::String(s)) if s.trim().parse::<u64>().is_ok() => {
            Value::from(s.trim().parse::<u64>()?)
        }
        ("integer", _) => bail!("`{name}` must be a whole number, 0 or more"),
        ("string", Value::String(s)) => Value::String(s),
        ("string", Value::Number(n)) => Value::String(n.to_string()),
        ("string", _) => bail!("`{name}` must be a string"),
        ("array", Value::String(s)) => Value::Array(vec![Value::String(s)]),
        ("array", Value::Array(items)) => Value::Array(
            items
                .into_iter()
                .map(|item| match item {
                    Value::String(s) => Ok(Value::String(s)),
                    Value::Number(n) => Ok(Value::String(n.to_string())),
                    _ => bail!("`{name}` must be a list of strings"),
                })
                .collect::<Result<_>>()?,
        ),
        ("array", _) => bail!("`{name}` must be a list of strings"),
        ("object", Value::Object(vars)) => {
            let mut checked = Map::new();
            for (key, v) in vars {
                if key.is_empty() || key.contains(['=', '\0']) {
                    bail!("`{name}`: `{key}` is not a variable name");
                }
                let v = match v {
                    Value::String(s) => s,
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => bail!("`{name}`: the value of `{key}` must be a string"),
                };
                checked.insert(key, Value::String(v));
            }
            Value::Object(checked)
        }
        ("object", _) => bail!("`{name}` must be an object of names and values"),
        (_, value) => value,
    };
    let allowed = schema
        .get("enum")
        .or_else(|| schema.get("items").and_then(|i| i.get("enum")))
        .and_then(Value::as_array);
    if let Some(allowed) = allowed {
        let values = match &value {
            Value::Array(items) => items.clone(),
            other => vec![other.clone()],
        };
        for v in values {
            if !allowed.contains(&v) {
                let names: Vec<String> = allowed.iter().map(Value::to_string).collect();
                bail!("`{name}` cannot be {v}; it takes {}", names.join(", "));
            }
        }
    }
    if let (Some(max), Some(n)) = (
        schema.get("maximum").and_then(Value::as_u64),
        value.as_u64(),
    ) && n > max
    {
        bail!("`{name}` is at most {max}");
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn properties() -> Map<String, Value> {
        json!({
            "release": {"type": "boolean"},
            "wait_seconds": {"type": "integer", "maximum": 3600},
            "packages": {"type": "array", "items": {"type": "string"}},
            "machine": {"type": "string", "enum": ["reference", "minimum"]},
            "env": {"type": "object"},
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    fn parse(args: Value) -> Result<Params> {
        Params::parse(Some(&args), &properties(), &[])
    }

    #[test]
    fn lenient_values() {
        let p = parse(json!({
            "release": "true",
            "wait_seconds": "600",
            "packages": "clipra-model",
            "env": {"CLIPRA_NO_WHISPER": 1, "RUST_LOG": "debug"},
        }))
        .unwrap();
        assert!(p.flag("release"));
        assert_eq!(p.number("wait_seconds"), Some(600));
        assert_eq!(p.strings("packages"), ["clipra-model"]);
        assert_eq!(
            p.env(),
            [
                ("CLIPRA_NO_WHISPER".to_string(), OsString::from("1")),
                ("RUST_LOG".to_string(), OsString::from("debug")),
            ]
        );
        let none = Params::parse(None, &properties(), &[]).unwrap();
        assert!(!none.flag("release"));
        assert!(none.flag_or("release", true));
        assert!(none.strings("packages").is_empty());
    }

    #[test]
    fn refusals() {
        let e = parse(json!({"relase": true})).err().unwrap().to_string();
        assert!(
            e.starts_with("unknown argument `relase`; this tool takes: "),
            "{e}"
        );
        assert!(parse(json!({"release": "yes"})).is_err());
        assert!(parse(json!({"wait_seconds": -1})).is_err());
        assert!(parse(json!({"wait_seconds": 5000})).is_err());
        assert!(parse(json!({"machine": "fast"})).is_err());
        assert!(parse(json!({"machine": "minimum"})).is_ok());
        assert!(parse(json!({"env": {"A=B": "c"}})).is_err());
        assert!(parse(json!(["release"])).is_err());
        let e = Params::parse(Some(&json!({})), &properties(), &["machine"]);
        assert_eq!(e.err().unwrap().to_string(), "`machine` is required");
    }
}
