// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::access::Record;

// Порядок и подсказки из COMPARE_METRICS определяют тело и ETag.
use crm_core::report_values::METRICS;
pub(super) struct Event {
    user: i64,
    at: i64,
    key: &'static str,
    order: Option<(String, i64)>,
    timely: Option<bool>,
}
impl Event {
    pub fn new(user: i64, at: i64, key: &'static str) -> Self {
        Self {
            user,
            at,
            key,
            order: None,
            timely: None,
        }
    }
    pub fn ordered(
        user: Option<i64>,
        at: i64,
        key: &'static str,
        date: &str,
        id: i64,
        drill: &str,
    ) -> Self {
        Self {
            order: (!drill.is_empty()).then(|| (date.into(), id)),
            ..Self::new(user.unwrap(), at, key)
        }
    }
    pub fn task(user: Option<i64>, at: i64, due: &str) -> Self {
        Self {
            timely: (!due.is_empty()).then(|| at <= ts(due).unwrap_or_default() + 60000),
            ..Self::new(user.unwrap(), at, "tasks_done")
        }
    }
}

#[derive(Default)]
struct Period {
    counts: HashMap<&'static str, usize>,
    converted: [usize; 4],
    revenue: f64,
    reaction: Vec<i64>,
    due: usize,
    timely: usize,
    checks: usize,
    exists: bool,
}
const STEPS: [&str; 3] = ["replied", "proposal", "meeting"];
const RATES: [&str; 4] = ["replied_pct", "proposal_pct", "meeting_pct", "won_pct"];
impl Period {
    fn add(&mut self, key: &'static str) {
        *self.counts.entry(key).or_default() += 1;
    }
    fn count(&self, k: &str) -> usize {
        self.counts.get(k).copied().unwrap_or_default()
    }
    fn value(&mut self, k: &str) -> Value {
        match k {
            "revenue" => json!(self.revenue),
            "avg_check" if !self.exists => json!(0),
            "avg_check" => {
                json!((self.checks > 0).then(|| js_round(self.revenue / self.checks as f64)))
            }
            "reaction_min" => {
                json!(summary::median(&mut self.reaction).map(|v| js_round(v / 60000.)))
            }
            "on_time_pct" => json!(pct(self.timely, self.due)),
            _ => {
                if let Some(i) = RATES.iter().position(|&s| s == k) {
                    json!(pct(self.converted[i], self.count("first_touches")))
                } else {
                    json!(self.count(k))
                }
            }
        }
    }
}

pub(super) fn compute(
    db: &Connection,
    p: &Policy<'_>,
    c: Context<'_>,
    (chosen, (from, to)): (bool, (&str, &str)),
) -> Result<Answer> {
    // Два МиБ на номера и позиции. Сортировка всех строк в SQLite
    // не укладывалась в бюджет базы при проверке с CRM_JOB_MB=12.
    compute_batch(db, p, c, (chosen, (from, to)), 131_072)
}

fn compute_batch(
    db: &Connection,
    p: &Policy<'_>,
    c: Context<'_>,
    (chosen, (from, to)): (bool, (&str, &str)),
    batch_size: usize,
) -> Result<Answer> {
    let mut metrics: Vec<Value> = serde_json::from_str(METRICS).unwrap();
    let mut parts = c.drill.split('.');
    let kind = parts.next();
    let who = parts.next().unwrap_or_default();
    if let Some(id) = int(who)
        && !p.may_view_person(id)
    {
        return Ok(Err(error(404, "Сотрудник не найден")));
    }
    let cell = number(who).unwrap_or_default();
    let key = parts.next().unwrap_or_default();
    let title = metrics
        .iter()
        .find(|m| m["key"] == key)
        .and_then(|m| m["title"].as_str());
    if !c.drill.is_empty() && (kind != Some("c") || title.is_none() || cell == 0. || cell.is_nan())
    {
        return Ok(Err(error(400, "Неизвестная цифра отчёта")));
    }
    let period = |t| {
        if c.current(t) {
            Some(0)
        } else if c.previous(t) {
            Some(1)
        } else {
            None
        }
    };
    let mut totals: HashMap<i64, [Period; 2]> = HashMap::new();
    let mut selected = vec![];
    // Сумма дробных цен зависит от порядка сложения в Number. Для каждой
    // порции восстанавливаем порядок доски только у оплаченных побед.
    let mut sales = Vec::new();
    let mut batch = 0;
    let flush = |sales: &mut Vec<(usize, i64, usize, f64)>,
                 totals: &mut HashMap<i64, [Period; 2]>| {
        sales.sort_unstable_by_key(|s| s.0);
        for (_, id, i, price) in sales.drain(..) {
            totals.get_mut(&id).unwrap()[i].revenue += price;
        }
    };
    deals::each_batch(db, &c, batch_size, |position, d| {
        if batch != position / batch_size {
            flush(&mut sales, &mut totals);
            batch = position / batch_size;
        }
        let mut matched = false;
        let mut order = None;
        let mut mark = |user: i64, k: &str, event: Option<&Event>| {
            if user as f64 == cell && k == key {
                matched = true;
                if let Some(o) = event.and_then(|e| e.order.as_ref())
                    && order.as_ref().is_none_or(|old| o < old)
                {
                    order = Some(o.clone());
                }
            }
        };
        for e in &d.events {
            if e.key == "overdue" {
                totals.entry(e.user).or_default()[0].add(e.key);
                mark(e.user, e.key, None);
                continue;
            }
            let Some(i) = period(Some(e.at)) else {
                continue;
            };
            let s = &mut totals.entry(e.user).or_default()[i];
            s.exists = true;
            s.add(e.key);
            if i == 0 {
                mark(e.user, e.key, Some(e))
            }
            if let Some(timely) = e.timely {
                s.due += 1;
                s.timely += usize::from(timely);
                if i == 0 {
                    mark(e.user, "on_time_pct", None)
                }
            }
        }
        if let Some(id) = d.owner {
            let stats = totals.entry(id).or_default();
            for s in &mut *stats {
                s.exists = true;
            }
            if let Some(i) = period(d.touch) {
                let s = &mut stats[i];
                s.add("first_touches");
                if i == 0 {
                    mark(id, "first_touches", None)
                }
                for (j, hit) in [d.replied, d.proposal, d.meeting, d.won]
                    .into_iter()
                    .enumerate()
                {
                    if hit {
                        s.converted[j] += 1;
                        if i == 0 {
                            mark(id, RATES[j], None)
                        }
                    }
                }
            }
            for (step, at) in STEPS.into_iter().zip(d.reached) {
                if let Some(i) = period(at) {
                    stats[i].add(step);
                    if i == 0 {
                        mark(id, step, None)
                    }
                }
            }
            if d.won
                && let Some(i) = period(d.closed)
            {
                let s = &mut stats[i];
                s.add("won");
                if i == 0 {
                    mark(id, "won", None)
                }
                if let Some(price) = d.price.filter(|&v| v > 0.) {
                    if c.drill.is_empty() {
                        sales.push((position, id, i, price));
                    }
                    s.checks += 1;
                    if i == 0 {
                        mark(id, "revenue", None);
                        mark(id, "avg_check", None)
                    }
                }
            }
            if let (Some(i), Some(t), Some(start)) = (period(d.created), d.touch, d.created)
                && (d.outbound || c.working(start))
            {
                stats[i].reaction.push(t - start);
                if i == 0 {
                    mark(id, "reaction_min", None)
                }
            }
            if !d.won && !d.lost {
                for (k, hit) in [
                    ("open", true),
                    ("no_task", d.no_task),
                    ("abandoned", d.abandoned),
                ] {
                    if hit {
                        stats[0].add(k);
                        mark(id, k, None)
                    }
                }
            }
        }
        if matched {
            selected.push((
                d.id,
                d.date.to_owned(),
                (order, position),
                lists::encode(&json!({
                    "id":d.id,"name":d.name,"owner":c.owner(d.owner),"stage":text(&d.stage.name),
                    "price":d.price.unwrap_or_default(),"created_at":d.date
                })),
            ));
        }
    })?;
    let mut out = Payload::default();
    if let Some(title) = title {
        // События равных дат упорядочены по первому событию, задачи — по номеру сделки.
        let tasks = matches!(key, "tasks_done" | "overdue" | "on_time_pct");
        selected.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| if tasks { a.0.cmp(&b.0) } else { a.2.cmp(&b.2) })
        });
        let mut stmt = db.prepare(&format!(
            "SELECT 1 FROM deals d WHERE d.id=?1 AND {}",
            p.row_sql(Record::Deal, "d")
        ))?;
        p.bind(&mut stmt)?;
        let mut rows = vec![];
        for (id, _, _, bytes) in selected {
            stmt.raw_bind_parameter(1, id)?;
            if stmt.raw_query().next()?.is_some() {
                rows.push((id, bytes))
            }
        }
        let title = format!("{} · {}", c.owner(int(who)), cards::tr(c.lang, title));
        out.extend_from_slice(&crm_core::json_bytes(json!({"key":c.drill,"title":title})));
        out.pop();
        out.extend_from_slice(b",\"deals\":");
        out.list(rows);
        out.push(b'}');
        return Ok(Ok(out));
    }
    flush(&mut sales, &mut totals);
    let filter = chosen || matches!(p.people(), Some([_]));
    let mut managers = vec![];
    let mut stmt = db.prepare("SELECT id,name FROM users")?;
    let mut users = stmt.query([])?;
    while let Some(u) = users.next()? {
        let id: i64 = u.get(0)?;
        if !p.may_view_person(id) {
            continue;
        }
        let [cur, prev] = totals.entry(id).or_default();
        let mut values = json!({});
        let mut data = false;
        for m in &metrics {
            let k = m["key"].as_str().unwrap();
            let now = m["now"] == true;
            let v = cur.value(k);
            data |= (!now || k == "open") && v.as_f64().is_some_and(|x| x > 0.);
            values[k] = json!({"v":v,"prev":(!now).then(||prev.value(k))});
        }
        if if filter {
            !c.bounds.owner_ids.contains(&id)
        } else {
            !data || c.service.contains(&id)
        } {
            continue;
        }
        managers.push(json!({"id":id,"name":u.get::<_,String>(1)?,"values":values,"cohort":cur.count("first_touches"),"due_closed":cur.due}));
    }
    managers.sort_by_key(|m| {
        std::cmp::Reverse(
            m["values"]["first_touches"]["v"].as_u64().unwrap()
                + m["values"]["open"]["v"].as_u64().unwrap(),
        )
    });
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM deal_communications WHERE id>0)",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        metrics.retain(|m| m["key"] != "messages");
    }
    out.extend_from_slice(&crm_core::json_bytes(json!({"period":{"from":from,"to":to,"working_days":c.days},"settings":c.settings,"metrics":metrics,"managers":managers})));
    Ok(Ok(out))
}

#[cfg(test)]
mod previous;
