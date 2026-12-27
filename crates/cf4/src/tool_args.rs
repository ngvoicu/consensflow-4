//! How a tool's arguments are read over MCP, and how a wrong one is refused.

use serde_json::{json, Map, Value};

use crate::catalog::CatalogError;

/// The schema of a text field.
pub(crate) fn text_prop(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

/// The JSON type of `value`, said in place of the value itself.
pub(crate) fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// `value` as a positive integer.
pub(crate) fn positive(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0)
}

/// One `spec_*`, `consensus_*` or `routine_*` tool's arguments, read strictly: a field the tool does
/// not list, or a wrong type or value (`null` included: only a field left out takes its default) is
/// refused in fixed words that name the field the tool lists, never what was given.
pub(crate) struct ToolArgs<'a> {
    tool: &'a str,
    fields: Option<&'a Map<String, Value>>,
}

impl<'a> ToolArgs<'a> {
    /// `given` as the arguments of `tool`, whose schema lists the fields it takes; none given
    /// at all (`null`) is no field.
    pub(crate) fn of(tool: &'a str, schema: &Map<String, Value>, given: &'a Value) -> Result<Self, CatalogError> {
        let fields = match given {
            Value::Null => None,
            Value::Object(fields) => Some(fields),
            other => {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("{tool}'s arguments must be an object, not {}. Nothing was done.", type_of(other)),
                ))
            }
        };
        if fields.is_some_and(|fields| fields.keys().any(|key| !schema.contains_key(key))) {
            let takes = schema.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
            return Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                format!("{tool} takes no field but {takes}: another was given. Nothing was done."),
            ));
        }
        Ok(Self { tool, fields })
    }

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.fields?.get(key)
    }

    pub(crate) fn invalid(&self, key: &str, why: &str) -> CatalogError {
        CatalogError::new(CatalogError::INVALID_ARGUMENT, format!("{}'s {key}: {why}. Nothing was done.", self.tool))
    }

    /// `key` given as something other than `wanted`; given as `null`, it is to be left out.
    fn wrong_type(&self, key: &str, wanted: &str, given: &Value) -> CatalogError {
        let leave_out = if given.is_null() { " (leave it out for none)" } else { "" };
        self.invalid(key, &format!("must be {wanted}, not {}{leave_out}", type_of(given)))
    }

    fn missing(&self, key: &str) -> CatalogError {
        CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{} needs {key}", self.tool))
    }

    pub(crate) fn text(&self, key: &str) -> Result<Option<String>, CatalogError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(other) => Err(self.wrong_type(key, "a string", other)),
        }
    }

    /// The text at `key`, read by `parse` when given.
    pub(crate) fn read<T>(
        &self,
        key: &str,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<Option<T>, CatalogError> {
        self.text(key)?.map(|text| parse(&text).map_err(|why| self.invalid(key, &why))).transpose()
    }

    pub(crate) fn need<T>(&self, key: &str, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, CatalogError> {
        self.read(key, parse)?.ok_or_else(|| self.missing(key))
    }

    pub(crate) fn flag(&self, key: &str) -> Result<Option<bool>, CatalogError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Bool(flag)) => Ok(Some(*flag)),
            Some(other) => Err(self.wrong_type(key, "a boolean", other)),
        }
    }

    pub(crate) fn seq(&self, key: &str) -> Result<Option<u32>, CatalogError> {
        let read = |value| positive(value).ok_or_else(|| self.invalid(key, "must be a positive integer"));
        self.get(key).map(read).transpose()
    }

    pub(crate) fn need_seq(&self, key: &str) -> Result<u32, CatalogError> {
        self.seq(key)?.ok_or_else(|| self.missing(key))
    }

    /// Each item of the list at `key`, read by `item`, when the list is given.
    pub(crate) fn list<T>(
        &self,
        key: &str,
        item: impl Fn(&Value) -> Result<T, String>,
    ) -> Result<Option<Vec<T>>, CatalogError> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Array(items)) => items
                .iter()
                .map(|value| item(value).map_err(|why| self.invalid(key, &why)))
                .collect::<Result<_, _>>()
                .map(Some),
            Some(other) => Err(self.wrong_type(key, "an array", other)),
        }
    }

    pub(crate) fn need_list<T>(
        &self,
        key: &str,
        item: impl Fn(&Value) -> Result<T, String>,
    ) -> Result<Vec<T>, CatalogError> {
        self.list(key, item)?.ok_or_else(|| self.missing(key))
    }
}

/// Reads the field `key` of `fields` with `read`; `null` is as left out. A value it cannot read is
/// refused in the words `wrong` has for it.
pub(crate) fn read_field<T>(
    fields: &Value,
    key: &str,
    read: impl Fn(&Value) -> Option<T>,
    wrong: impl Fn(&Value) -> String,
) -> Result<Option<T>, CatalogError> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => read(value).map(Some).ok_or_else(|| CatalogError::invalid(wrong(value))),
    }
}

/// `value` as text.
pub(crate) fn text_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// Refuses `fields` that hold one `allowed`, a schema's properties, does not. `whose` names them.
pub(crate) fn no_unknown_field(fields: &Value, allowed: &Value, whose: &str) -> Result<(), CatalogError> {
    if fields.as_object().is_some_and(|fields| fields.keys().any(|key| allowed.get(key).is_none())) {
        return Err(CatalogError::invalid(format!("{whose} has an unknown field. Nothing was done.")));
    }
    Ok(())
}

/// The arguments of one of the board's first tools (tasks, messages, history and memory), read
/// more loosely than [`ToolArgs`] reads: `null` is as left out, and a field the tool does not list is
/// passed over, unless the tool itself refuses it. A wrong value is said back, but by the `_no_echo`
/// readers, which name its type alone.
pub(crate) struct LooseArgs<'a> {
    pub(crate) tool: &'a str,
    pub(crate) given: &'a Value,
}

impl LooseArgs<'_> {
    fn missing(&self, key: &str) -> CatalogError {
        CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("{} needs {key}", self.tool))
    }

    pub(crate) fn need(&self, key: &str) -> Result<String, CatalogError> {
        let not_text =
            |other: &Value| format!("{}'s {key} must be a string; got {other}. Nothing was done.", self.tool);
        read_field(self.given, key, text_of, not_text)?.ok_or_else(|| self.missing(key))
    }

    pub(crate) fn may(&self, key: &str) -> Result<Option<String>, CatalogError> {
        read_field(self.given, key, text_of, |other| {
            format!("{}'s {key} is given as text, in quotes; it was given as {other}. Nothing was done.", self.tool)
        })
    }

    pub(crate) fn may_bool(&self, key: &str) -> Result<bool, CatalogError> {
        let not_bool =
            |other: &Value| format!("{}'s {key} must be a boolean; got {other}. Nothing was done.", self.tool);
        read_field(self.given, key, Value::as_bool, not_bool).map(Option::unwrap_or_default)
    }

    /// `hint` is said after what it must be, when a number was given.
    pub(crate) fn may_positive(&self, key: &str, hint: &str) -> Result<Option<u32>, CatalogError> {
        read_field(self.given, key, positive, |other| {
            let hint = if other.is_number() { hint } else { "" };
            format!("{}'s {key} must be a positive integer{hint}; got {other}.", self.tool)
        })
    }

    pub(crate) fn may_no_echo(&self, key: &str) -> Result<Option<String>, CatalogError> {
        read_field(self.given, key, text_of, |other| {
            format!("{}'s {key} must be a string; got {}. Nothing was done.", self.tool, type_of(other))
        })
    }

    pub(crate) fn need_no_echo(&self, key: &str) -> Result<String, CatalogError> {
        self.may_no_echo(key)?.ok_or_else(|| self.missing(key))
    }

    pub(crate) fn may_bool_no_echo(&self, key: &str) -> Result<bool, CatalogError> {
        read_field(self.given, key, Value::as_bool, |other| {
            format!("{}'s {key} must be a boolean; got {}. Nothing was done.", self.tool, type_of(other))
        })
        .map(Option::unwrap_or_default)
    }

    pub(crate) fn may_positive_no_echo(&self, key: &str) -> Result<Option<u32>, CatalogError> {
        read_field(self.given, key, positive, |other| {
            let got = if other.is_number() { String::new() } else { format!("; got {}", type_of(other)) };
            format!("{}'s {key} must be a positive integer{got}. Nothing was done.", self.tool)
        })
    }
}
