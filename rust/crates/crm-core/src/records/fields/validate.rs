// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub fn validate(f: &Value, v: &str) -> Option<&'static str> {
    if v.is_empty() {
        return None;
    }
    match text(&f["field_type"]) {
        "number" if !crate::query::number(v).is_some_and(f64::is_finite) => Some("Введите число"),
        "date"
            if v.len() != 10
                || chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").is_err()
                || !v.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 4 | 7) {
                        b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                }) =>
        {
            Some("Введите дату")
        }
        "url"
            if !["http://", "https://"]
                .iter()
                .any(|s| v.get(..s.len()).is_some_and(|p| p.eq_ignore_ascii_case(s))) =>
        {
            Some("Нужен адрес с http:// или https://")
        }
        "select"
            if !crate::json::stored(text(&f["options_json"]))
                .ok()
                .and_then(|a| a.as_array().map(|list| list.iter().any(|item| item == v)))
                .unwrap_or(false) =>
        {
            Some("Выберите вариант из списка")
        }
        _ => None,
    }
}
