// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;
use crm_core::sql::fuzzy::{cyrillic, distance, key, swap};

fn digits(s: &str) -> String {
    let mut d = s.chars().filter(char::is_ascii_digit).collect::<String>();
    if d.len() == 11 && d.starts_with(['7', '8']) {
        d.remove(0);
    }
    d
}
fn edits(a: &str, b: &str, limit: usize) -> usize {
    distance(
        &a.encode_utf16().collect::<Vec<_>>(),
        &b.encode_utf16().collect::<Vec<_>>(),
        limit,
    )
}
struct Word {
    raw: String,
    variants: Vec<String>,
    keys: Vec<String>,
}
impl Word {
    fn new(raw: &str) -> Self {
        let mut variants = vec![cyrillic(raw)];
        if let Some(alt) = swap(raw) {
            variants.push(alt);
        }
        let keys = variants
            .iter()
            .map(|s| key(s))
            .filter(|k| k.len() >= 3)
            .collect();
        Self {
            raw: raw.to_owned(),
            variants,
            keys,
        }
    }
    fn score(&self, token: &str) -> Option<usize> {
        if token.starts_with(&self.raw) {
            return Some(0);
        }
        if self.variants.iter().any(|v| token.starts_with(v)) {
            return Some(1);
        }
        let size = self.raw.chars().count();
        if size < 4 {
            return None;
        }
        let max = if size >= 8 { 2 } else { 1 };
        let edit = edits(&self.variants[0], token, max);
        if edit <= max {
            return Some(edit + 1);
        }
        let k = key(token);
        self.keys
            .iter()
            .filter_map(|s| {
                let n = edits(s, &k, 1);
                (n == 0 || (n == 1 && s.len() >= 6)).then_some(4 + n)
            })
            .min()
    }
}
enum Query {
    Phone(String),
    Email(String),
    Name(Vec<Word>),
}
impl Query {
    fn parse(text: &str) -> Option<Self> {
        let lower = text.to_lowercase().replace('ё', "е");
        if lower
            .chars()
            .all(|c| c.is_ascii_digit() || "+- ()".contains(c))
        {
            let phone = digits(&lower);
            return (phone.len() == 10).then_some(Self::Phone(phone));
        }
        if lower.contains('@') {
            return (!lower.starts_with('@') && lower.contains('.')).then_some(Self::Email(lower));
        }
        let words = lower.split_whitespace().map(Word::new).collect::<Vec<_>>();
        (words.len() <= 8 && words.iter().any(|w| w.raw.chars().count() >= 3))
            .then_some(Self::Name(words))
    }
    fn probe(&self) -> String {
        match self {
            Self::Phone(s) | Self::Email(s) => s.clone(),
            Self::Name(words) => words
                .iter()
                .flat_map(|w| w.variants.iter().chain(&w.keys))
                .cloned()
                .collect::<Vec<_>>()
                .join(" "),
        }
    }
    fn score(&self, row: &mut Value) -> Option<usize> {
        match self {
            Self::Name(words) => {
                let name = row["name"].as_str()?.to_lowercase().replace('ё', "е");
                words
                    .iter()
                    .map(|word| {
                        name.split(|c: char| !c.is_alphanumeric())
                            .filter(|s| !s.is_empty())
                            .filter_map(|t| word.score(t))
                            .min()
                    })
                    .sum()
            }
            Self::Phone(target) | Self::Email(target) => {
                for field in ["phone", "work_phone", "email", "email2", "email3"] {
                    let Some(value) = row[field].as_str().filter(|v| !v.is_empty()) else {
                        continue;
                    };
                    let candidate = match self {
                        Self::Phone(_) if field.contains("phone") => digits(value),
                        Self::Email(_) if field.starts_with("email") => value.to_lowercase(),
                        _ => continue,
                    };
                    let n = edits(target, &candidate, 1);
                    if n <= 1 {
                        row["found"] = json!({"field":field,"value":value});
                        return Some(n);
                    }
                }
                None
            }
        }
    }
}

impl Request {
    pub(super) async fn similar_names(
        &mut self,
        q: &filters::Params,
        filter: &search::Search,
        result: &mut Value,
    ) -> Result<()> {
        if !can(self.user().ok_or("Нет прав")?, SEE_CONTACT_DETAILS) {
            return Ok(());
        }
        let Some(query) = q.get("q").and_then(|v| Query::parse(v.trim())) else {
            return Ok(());
        };
        let probe = query.probe();
        let mut matched = Vec::new();
        for kind in [Kind::Deal, Kind::Contact, Kind::Company] {
            let group = kind.names().0;
            if q.get("kind").is_some_and(|s| !s.is_empty() && s != group)
                || (kind == Kind::Deal && !matches!(query, Query::Name(_)))
            {
                continue;
            }
            let (rows, _) = self
                .select_sales(
                    kind,
                    Selection {
                        global: Some(filter),
                        search: &probe,
                        candidates: true,
                        limit: 128,
                        count: true,
                        ..Default::default()
                    },
                )
                .await?;
            for mut row in rows {
                if let Some(score) = query.score(&mut row) {
                    matched.push((group, score, row));
                }
            }
        }
        let Some(best) = matched.iter().map(|r| r.1).min() else {
            return Ok(());
        };
        let limit = q
            .get("limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(8)
            .clamp(1, 50);
        let offset = q
            .get("offset")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_default();
        for group in ["deals", "contacts", "companies"] {
            let mut rows = matched
                .iter()
                .filter(|r| r.0 == group && r.1 == best)
                .map(|r| &r.2)
                .collect::<Vec<_>>();
            rows.sort_by_key(|row| row["name"].as_str().unwrap_or_default().to_lowercase());
            result["totals"][group] = json!(rows.len());
            result[group] = json!(
                rows.into_iter()
                    .skip(offset)
                    .take(limit)
                    .collect::<Vec<_>>()
            );
        }
        if best > 0 {
            result["fuzzy"] = json!(true);
        }
        Ok(())
    }
}
