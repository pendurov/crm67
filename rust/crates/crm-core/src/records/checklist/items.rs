// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub fn item(v: &Value) -> Option<&str> {
    let s = v.as_str()?.trim_matches(space);
    (1..=300).contains(&s.encode_utf16().count()).then_some(s)
}

pub fn items(v: &Value) -> Option<Vec<&str>> {
    if v.is_null() {
        return Some(vec![]);
    }
    v.as_array()?
        .iter()
        .map(item)
        .collect::<Option<Vec<_>>>()
        .filter(|v| v.len() <= 50)
}
