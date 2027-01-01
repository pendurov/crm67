// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::{
    query::{number, positive},
    space,
};
use serde_json::Value;
fn short(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.encode_utf16().count() <= 255)
}
fn list(v: &Value, max: usize, valid: fn(&Value) -> bool) -> bool {
    v.as_array()
        .is_some_and(|a| a.len() <= max && a.iter().all(valid))
}

// Число читается как Number(v) в JavaScript, в том числе для строк и массивов.
fn identifier(v: &Value) -> bool {
    match v {
        Value::String(s) => positive(s).is_some(),
        Value::Number(n) => n
            .as_f64()
            .is_some_and(|v| v > 0. && v.fract() == 0. && v < 9007199254740992.),
        Value::Bool(true) => true,
        Value::Array(a) if a.len() == 1 && !a[0].is_boolean() => identifier(&a[0]),
        _ => false,
    }
}

pub fn valid(filter: &Value) -> bool {
    let Some(fields) = filter.as_object() else {
        return false;
    };
    const TEXT: &[&str] = &[
        "preset",
        "name",
        "owner",
        "source",
        "tag",
        "priceFrom",
        "priceTo",
        "createdFrom",
        "createdTo",
    ];
    if !TEXT.iter().all(|key| short(&filter[key])) || !list(&filter["stageIds"], 100, identifier) {
        return false;
    }
    fields.iter().all(|(key, v)| {
        let text = v.as_str().unwrap_or("");
        match key.as_str() {
            "preset" => matches!(
                text,
                "" | "open" | "mine" | "won" | "lost" | "noTasks" | "overdue"
            ),
            "owner" => text.is_empty() || identifier(v),
            "stageIds" | "name" | "source" | "tag" => true,
            "priceFrom" | "priceTo" => {
                text.trim_matches(space).is_empty()
                    || number(text).is_some_and(|n| n.fract() == 0. && (0.0..=1e12).contains(&n))
            }
            "createdFrom" | "createdTo" => {
                text.is_empty()
                    || (text.len() == 10
                        && text.bytes().enumerate().all(|(i, b)| {
                            if i == 4 || i == 7 {
                                b == b'-'
                            } else {
                                b.is_ascii_digit()
                            }
                        }))
            }
            "dateField" => matches!(text, "created" | "updated"),
            "tasks" => v.is_string() && matches!(text, "" | "none" | "open" | "overdue"),
            "owners" | "tags" | "sources" | "createdBy" | "updatedBy" => list(v, 200, short),
            "pipelineIds" => list(v, 200, identifier),
            "fields" => v.as_object().is_some_and(|obj| {
                obj.len() <= 100
                    && obj
                        .iter()
                        .all(|(id, v)| positive(id).is_some() && (short(v) || list(v, 100, short)))
            }),
            _ => false,
        }
    })
}
