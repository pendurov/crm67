// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::{query::truncate, response::stringify, space};
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::collections::HashSet;
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
#[path = "schedule.rs"]
pub mod schedule;
#[path = "values.rs"]
pub mod values;
pub mod checklist {
    use super::*;
    include!("checklist/items.rs");
}
pub mod fields {
    use super::*;
    include!("fields/validate.rs");
}
pub mod enter {
    use super::*;
    use chrono::{DateTime, Datelike, Duration, NaiveTime, Utc};
    use regex::Regex;
    use std::io::Result;
    use std::sync::LazyLock;
    fn num(v: &Value) -> i64 {
        v.as_i64().unwrap_or_default()
    }
    fn invalid() -> std::io::Error {
        std::io::Error::other("Проверьте срок задачи")
    }
    include!("enter/task.rs");
}
