// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub fn field_options(input: &Value) -> Option<Vec<Value>> {
    let list = input.as_array().filter(|a| (1..=50).contains(&a.len()))?;
    let options: Vec<String> = list
        .iter()
        .map(|item| {
            item.as_str()
                .map(|s| s.trim_matches(space))
                .unwrap_or("")
                .to_string()
        })
        .collect();
    if options
        .iter()
        .any(|o| o.is_empty() || o.encode_utf16().count() > 120)
    {
        return None;
    }
    let mut keys: Vec<String> = options
        .iter()
        .map(|o| crate::sql::search::lower(o))
        .collect();
    keys.sort();
    keys.dedup();
    (keys.len() == options.len()).then(|| options.into_iter().map(Value::from).collect())
}
