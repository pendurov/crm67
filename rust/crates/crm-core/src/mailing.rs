// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::{response::stringify, space};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
const MAX_TEXT: usize = 4096;
const DAY: i64 = 86_400_000;
const MAX_SAFE: f64 = 9_007_199_254_740_991.;

// Number.isSafeInteger: только число JSON, без строк и дробей.
fn safe_int(v: &Value) -> Option<i64> {
    let n = v.as_f64().filter(|_| v.is_number())?;
    (n.fract() == 0. && n.abs() <= MAX_SAFE).then_some(n as i64)
}

fn positive(v: &Value) -> Option<i64> {
    safe_int(v).filter(|n| *n > 0)
}

// Строка без пробелов по краям, не строка — пусто.
fn clean(v: &Value) -> &str {
    v.as_str().map_or("", |s| s.trim_matches(space))
}

fn units(s: &str) -> usize {
    s.encode_utf16().count()
}

// Объект (не массив), все ключи которого из списка.
fn allowed<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    v.as_object()
        .filter(|m| m.keys().all(|k| keys.contains(&k.as_str())))
}

fn valid_time(v: &Value) -> bool {
    static TIME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([01][0-9]|2[0-3]):[0-5][0-9]$").unwrap());
    v.as_str().is_some_and(|s| TIME.is_match(s))
}

pub struct Draft {
    pub name: String,
    pub text: String,
    pub integration_id: i64,
    pub channel: Value,
    pub pause_sec: i64,
    pub start_time: Value,
    pub end_time: Value,
    pub filters: String,
}

// draft: значения по умолчанию подставляются только вместо отсутствующих ключей.
pub fn draft(body: &Value) -> Option<Draft> {
    let b = allowed(
        body,
        &[
            "integration_id",
            "channel",
            "name",
            "text",
            "pause_sec",
            "start_time",
            "end_time",
            "filters",
        ],
    )?;
    let missing = Value::Null;
    let get = |k: &str| b.get(k).unwrap_or(&missing);
    let or = |k: &str, default: Value| b.get(k).cloned().unwrap_or(default);
    let (pause, start, end) = (
        or("pause_sec", json!(60)),
        or("start_time", json!("10:00")),
        or("end_time", json!("20:00")),
    );
    let filters = or("filters", json!({}));
    let (name, text) = (clean(get("name")), clean(get("text")));
    let pause_sec = positive(&pause).filter(|n| (20..=86400).contains(n))?;
    let integration_id = positive(get("integration_id"))?;
    if name.is_empty()
        || units(name) > 120
        || text.is_empty()
        || units(text) > MAX_TEXT
        || clean(get("channel")).is_empty()
        || get("channel") == "email"
        || !valid_time(&start)
        || !valid_time(&end)
        || start == end
    {
        return None;
    }
    let f = allowed(
        &filters,
        &[
            "pipeline_id",
            "stage_id",
            "owner_id",
            "tag",
            "min_days",
            "max_days",
        ],
    )?;
    for key in ["pipeline_id", "stage_id", "owner_id"] {
        if f.get(key).is_some_and(|v| positive(v).is_none()) {
            return None;
        }
    }
    for key in ["min_days", "max_days"] {
        if f.get(key)
            .is_some_and(|v| safe_int(v).is_none_or(|n| !(0..=36500).contains(&n)))
        {
            return None;
        }
    }
    // Сравнение с отсутствующим ключом в JavaScript ложно.
    let days = |k: &str| f.get(k).and_then(safe_int);
    if days("min_days")
        .zip(days("max_days"))
        .is_some_and(|(min, max)| min > max)
        || f.get("tag")
            .is_some_and(|t| clean(t).is_empty() || t.as_str().is_none_or(|s| units(s) > 120))
    {
        return None;
    }
    Some(Draft {
        name: name.to_owned(),
        text: text.to_owned(),
        integration_id,
        channel: get("channel").clone(),
        pause_sec,
        start_time: start,
        end_time: end,
        filters: stringify(&filters),
    })
}

// Москва, UTC+3. Интервал может пересекать полночь, правая граница не включена.
pub fn next_window(mailing: &Value, now: i64) -> i64 {
    let local = (now + 3 * 3_600_000).rem_euclid(DAY);
    let time = |key: &str| {
        let value = mailing[key].as_str().unwrap_or_default();
        let part = |range: std::ops::Range<usize>| {
            value
                .get(range)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0)
        };
        part(0..2) * 3_600_000 + part(3..value.len().max(3)) * 60_000
    };
    let (from, to) = (time("start_time"), time("end_time"));
    let inside = if from < to {
        local >= from && local < to
    } else {
        local >= from || local < to
    };
    if inside {
        now
    } else {
        now + (from - local + DAY).rem_euclid(DAY)
    }
}

// Date.parse(status_at.replace(' ', 'T') + 'Z'): мостик отмечается временем CRM.
// Math.random() в паузе между отправками: до 10 секунд сверху.
pub fn jitter() -> i64 {
    let mut bytes = [0u8; 8];
    let _ = getrandom::fill(&mut bytes);
    (u64::from_le_bytes(bytes) % 10_001) as i64
}
