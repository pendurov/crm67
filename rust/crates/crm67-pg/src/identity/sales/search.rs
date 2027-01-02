// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;
use filters::Params;

#[derive(Default)]
pub(super) struct Search {
    pub(super) digit_variants: bool,
    pipelines: Vec<i64>,
    owners: Vec<i64>,
    company: Option<i64>,
    states: Vec<String>,
    days: i64,
    from: Option<String>,
    to: Option<String>,
}

impl Search {
    fn parse(q: &Params) -> Self {
        let field = |key| q.get(key).map_or("", String::as_str);
        let ids = |key| {
            field(key)
                .split(',')
                .filter_map(|s| s.trim().parse::<i64>().ok())
                .filter(|id| *id > 0)
                .take(500)
                .collect::<Vec<_>>()
        };
        let day = |key| {
            let raw = field(key);
            (raw.len() == 10
                && raw.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 4 | 7) {
                        b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                }))
            .then(|| raw.to_owned())
        };
        Self {
            digit_variants: false,
            pipelines: ids("pipelines"),
            owners: ids("owners"),
            company: ids("company").first().copied(),
            states: field("states")
                .split(',')
                .filter(|s| matches!(*s, "active" | "won" | "lost"))
                .map(str::to_owned)
                .collect(),
            days: field("days")
                .parse::<i64>()
                .unwrap_or_default()
                .clamp(0, 3650),
            from: day("from"),
            to: day("to"),
        }
    }

    fn scoped(&self) -> bool {
        !self.pipelines.is_empty() || !self.states.is_empty() || self.company.is_some()
    }

    // Only fixed column names and parsed integers are interpolated. Text values use $10.
    pub(super) fn apply(&self, kind: Kind, sql: &mut String, doc: &mut String) {
        *doc=json!({"from":self.from,"to":self.to,"owners":self.owners,"states":self.states,"pipelines":self.pipelines}).to_string();
        if self.scoped() {
            let mut scope = String::new();
            if !self.pipelines.is_empty() {
                scope.push_str(" AND gs.pipeline_id IN (SELECT jsonb_array_elements_text($10::jsonb->'pipelines')::bigint)");
            }
            if !self.states.is_empty() {
                scope.push_str(
                    " AND gs.kind IN (SELECT jsonb_array_elements_text($10::jsonb->'states'))",
                );
            }
            if let Some(id) = self.company {
                scope.push_str(&format!(" AND gd.company_id={id}"));
            }
            let link = match kind {
                Kind::Deal => "gd.id=e.id",
                Kind::Company => "gd.company_id=e.id",
                Kind::Contact => {
                    "(gd.contact_id=e.id OR EXISTS(SELECT FROM deal_contacts dc WHERE dc.deal_id=gd.id AND dc.contact_id=e.id))"
                }
            };
            sql.push_str(&format!(" AND EXISTS(SELECT FROM visible gd JOIN stages gs ON gs.id=gd.stage_id WHERE {link}{scope})"));
        }
        if !self.owners.is_empty() {
            sql.push_str(" AND e.owner_id IN (SELECT jsonb_array_elements_text($10::jsonb->'owners')::bigint)");
        }
        let col = if kind == Kind::Deal {
            "e.updated_at"
        } else {
            "e.created_at"
        };
        if self.days > 0 {
            sql.push_str(&format!(" AND {col}>=now()-interval '{} days'", self.days));
        }
        for (key, op, shift, day) in [("from", ">=", 0, &self.from), ("to", "<", 1, &self.to)] {
            if day.is_some() {
                let date = format!("($10::jsonb->>'{key}')");
                sql.push_str(&format!(" AND CASE WHEN pg_input_is_valid({date},'date') THEN {col}{op}(({date}::date+{shift})::timestamp AT TIME ZONE 'Europe/Moscow') ELSE true END"));
            }
        }
    }
}

impl Request {
    pub async fn search(&mut self, q: &Params) -> Result<Value> {
        let mut result = json!({"deals":[],"contacts":[],"companies":[],"totals":{"deals":0,"contacts":0,"companies":0}});
        let mut filter = Search::parse(q);
        let text = q.get("q").map_or("", String::as_str).trim();
        if text.encode_utf16().count() > 120
            || (!text.is_empty()
                && (text.encode_utf16().count() < 2 || !text.chars().any(char::is_alphanumeric)))
            || (text.is_empty()
                && !q.get("browse").is_some_and(|s| s == "1")
                && !filter.scoped()
                && filter.owners.is_empty()
                && filter.days == 0
                && filter.from.is_none()
                && filter.to.is_none())
        {
            return Ok(result);
        }
        let number = |key| q.get(key).and_then(|v| v.parse::<i64>().ok());
        // An address containing digits must first match as an address (see crm-core Terms::typos).
        if text.contains('@')
            && text
                .as_bytes()
                .windows(4)
                .any(|w| w.iter().all(u8::is_ascii_digit))
        {
            for kind in [Kind::Deal, Kind::Contact, Kind::Company] {
                if q.get("kind")
                    .is_some_and(|s| !s.is_empty() && s != kind.names().0)
                {
                    continue;
                }
                let (rows, _) = self
                    .select_sales(
                        kind,
                        Selection {
                            search: text,
                            global: Some(&filter),
                            limit: 1,
                            count: true,
                            ..Default::default()
                        },
                    )
                    .await?;
                if !rows.is_empty() {
                    filter.digit_variants = true;
                    break;
                }
            }
        }
        for kind in [Kind::Deal, Kind::Contact, Kind::Company] {
            let key = kind.names().0;
            if q.get("kind").is_some_and(|s| !s.is_empty() && s != key) {
                continue;
            }
            let page = Selection {
                search: text,
                global: Some(&filter),
                limit: number("limit").unwrap_or(8).clamp(1, 50) as u16,
                offset: number("offset").unwrap_or(0).max(0),
                count: true,
                ..Default::default()
            };
            let (rows, mut total) = self.select_sales(kind, page).await?;
            if page.offset > 0 && rows.is_empty() {
                total = self
                    .select_sales(
                        kind,
                        Selection {
                            offset: 0,
                            limit: 1,
                            ..page
                        },
                    )
                    .await?
                    .1;
            }
            result[key] = Value::Array(rows);
            result["totals"][key] = json!(total);
        }
        if !text.is_empty()
            && result["totals"]
                .as_object()
                .is_some_and(|totals| totals.values().all(|v| v == 0))
        {
            self.similar_names(q, &filter, &mut result).await?;
        }
        Ok(result)
    }
}
