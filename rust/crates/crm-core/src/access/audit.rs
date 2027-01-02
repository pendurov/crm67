// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::{
    Role, Scope,
    catalog::{RIGHTS, Right},
};
pub fn deals(r: &Role) -> &'static str {
    match r.deals {
        Scope::All => "все",
        Scope::Own => "свои",
        Scope::Group => "отдела",
    }
}
pub fn pipes(r: &Role) -> &'static str {
    if r.all_pipelines {
        "все"
    } else {
        "назначенные"
    }
}
fn kind(r: &Role) -> &'static str {
    if r.guest() {
        "гостевая"
    } else {
        "обычная"
    }
}
pub fn title(r: Right) -> &'static str {
    RIGHTS.iter().find(|e| e.code == r).unwrap().title
}
pub fn diff(old_name: &str, before: &Role, name: &str, r: &Role) -> String {
    let mut out = vec![];
    if name != old_name {
        out.push(format!("название → «{name}»"))
    }
    if before.kind != r.kind {
        out.push(format!("вид: {} → {}", kind(before), kind(r)))
    }
    for (a, b, sign) in [(r, before, "+"), (before, r, "−")] {
        for &right in a.rights() {
            if !b.rights().contains(&right) {
                out.push(format!("{sign} {}", title(right)))
            }
        }
    }
    if before.deals != r.deals {
        out.push(format!("видимость: {} → {}", deals(before), deals(r)))
    }
    if before.all_pipelines != r.all_pipelines {
        out.push(format!("воронки: {} → {}", pipes(before), pipes(r)))
    }
    out.join(", ")
}
/// Имена в журнале доступа разделены только перед следующим знаком изменения.
/// В самом названии воронки может быть запятая.
pub fn mask_pipelines(event: &str, names: Option<&[String]>) -> String {
    let Some(names) = names else {
        return event.to_owned();
    };
    let label = "воронки: ";
    let at = if event.starts_with(label) {
        0
    } else if let Some(i) = event.find(": воронки: ") {
        i + 2
    } else {
        return event.to_owned();
    };
    let (head, mut tail) = event.split_at(at + label.len());
    let mut result = head.to_owned();
    loop {
        let end = [", + ", ", − "]
            .iter()
            .filter_map(|s| tail.find(s))
            .min()
            .unwrap_or(tail.len());
        let part = &tail[..end];
        if let Some(name) = part.strip_prefix("+ ").or_else(|| part.strip_prefix("− ")) {
            result.push_str(&part[..part.len() - name.len()]);
            result.push_str(if names.iter().any(|n| n == name) {
                name
            } else {
                "скрытая воронка"
            });
        } else {
            result.push_str("скрытая воронка")
        }
        if end == tail.len() {
            break;
        }
        tail = &tail[end + 2..];
        result.push_str(", ");
    }
    result
}
