// CRM 67 — изменённая версия today CRM, 2027-01-02.
use serde_json::Value;
// Событие смены этапа; воронка сравнена при чтении.
pub struct Event {
    pub added: bool,
    pub at: f64,
    pub time: Value,
    pub by: Value,
    pub before: (bool, Option<String>),
    pub after: (bool, Option<String>),
}

// При равном времени «создана» первой, дальше перевод с этапа, где закончился предыдущий.
pub fn ordered(mut rest: Vec<Event>) -> Vec<Event> {
    rest.sort_by(|a, b| a.at.total_cmp(&b.at).then(b.added.cmp(&a.added)));
    let mut out = Vec::with_capacity(rest.len());
    let mut last: Option<Option<String>> = None;
    while !rest.is_empty() {
        let same = rest.iter().take_while(|e| e.at == rest[0].at).count();
        let at = rest[..same]
            .iter()
            .position(|e| e.added)
            .or_else(|| {
                let last = last.as_ref()?;
                rest[..same].iter().position(|e| e.before.1 == *last)
            })
            .or_else(|| {
                (0..same)
                    .find(|&i| !(0..same).any(|o| o != i && rest[o].after.1 == rest[i].before.1))
            })
            .unwrap_or(0);
        let pick = rest.remove(at);
        if !pick.added {
            last = Some(pick.after.1.clone());
        }
        out.push(pick);
    }
    out
}
