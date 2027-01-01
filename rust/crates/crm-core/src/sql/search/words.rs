// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub(crate) fn words(s: &str) -> impl Iterator<Item = &str> {
    OTHER.split(s).filter(|s| !s.is_empty())
}
