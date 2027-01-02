// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::sales_values::Schedule;

use std::collections::HashMap;
type Params = HashMap<String, String>;

fn ids(q: &Params, key: &str) -> Result<Option<Vec<i64>>> {
    let Some(raw) = q.get(key).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let ids = raw
        .split(',')
        .map(str::parse)
        .collect::<std::result::Result<Vec<i64>, _>>()
        .map_err(|_| "Проверьте фильтр задач")?;
    Ok(Some(ids))
}

impl Request {
    pub(super) async fn task_rows(
        &mut self,
        exact: Option<i64>,
        after: i64,
        limit: u16,
        pending: bool,
        q: &Params,
    ) -> Result<(Vec<Value>, i64)> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нужен вход")?;
        let guest = u.role_kind == "guest";
        let details = can(u, SEE_CONTACT_DETAILS);
        let notes = can(u, SEE_NOTES);
        let owners = if guest {
            Some(vec![])
        } else if notes {
            people.clone().or_else(|| Some(vec![u.id]))
        } else {
            Some(vec![u.id])
        };
        let all = notes && people.is_none() && u.pipeline_ids.is_none();
        let pipes = u.pipeline_ids.clone();
        let state = q.get("state").map_or("all", String::as_str);
        if !matches!(
            state,
            "all" | "open" | "overdue" | "today" | "done" | "deleted"
        ) {
            return Err("Проверьте состояние задачи".into());
        }
        let (start, end) = q
            .get(if state == "today" { "today" } else { "due" })
            .and_then(|s| s.split_once('~'))
            .unwrap_or(("", ""));
        let offset = q
            .get("offset")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or_default()
            .max(0);
        let filter_owners = ids(q, "owners")?;
        let authors = ids(q, "authors")?;
        let search = q.get("q").map_or("", String::as_str);
        if !details && !search.is_empty() {
            return Err("Нет прав".into());
        }
        let contact = q.get("contact_id").and_then(|s| s.parse::<i64>().ok());
        let company = q.get("company_id").and_then(|s| s.parse::<i64>().ok());
        for (kind, filter) in [
            (Kind::Contact, contact),
            (Kind::Company, company),
            (Kind::Deal, q.get("deal_id").and_then(|s| s.parse().ok())),
        ] {
            if let Some(id) = filter {
                self.require_visible(kind, id).await?;
            }
        }
        let (total,raw):(i64,String)=query_as(
            "WITH selected AS MATERIALIZED (
             SELECT t.id FROM tasks t WHERE (t.deleted_at IS NOT NULL)=($14='deleted') AND t.id>$1 AND ($2::bigint IS NULL OR t.id=$2)
             AND NOT EXISTS(SELECT FROM deals dd WHERE dd.id=t.deal_id AND dd.deleted_at IS NOT NULL)
             AND NOT EXISTS(SELECT FROM contacts cc WHERE cc.id=t.contact_id AND cc.deleted_at IS NOT NULL)
             AND NOT EXISTS(SELECT FROM companies co WHERE co.id=t.company_id AND co.deleted_at IS NOT NULL)
             AND (NOT $3 OR (t.completed_at IS NULL AND t.due_at IS NOT NULL))
             AND ($4 OR t.owner_id=ANY($5) OR ($6 AND EXISTS(
                 SELECT FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.id=t.deal_id AND d.deleted_at IS NULL
                 AND ($7::bigint[] IS NULL OR d.owner_id=ANY($7)) AND ($8::bigint[] IS NULL OR s.pipeline_id=ANY($8)))))
             AND ($11::bigint[] IS NULL OR t.owner_id=ANY($11))
             AND ($12::bigint[] IS NULL OR t.created_by=ANY($12))
             AND (NOT $13 OR t.important=1)
             AND ($14 IN ('all','deleted') OR (t.completed_at IS NULL)=($14<>'done'))
             AND ($14<>'overdue' OR crm67_due(t.due_at)<now())
             AND ($15='' OR crm67_due(t.due_at)>=crm67_due($15))
             AND ($16='' OR crm67_due(t.due_at)<=crm67_due($16))
             AND ($14<>'today' OR $15<>'' OR (crm67_due(t.due_at) AT TIME ZONE 'UTC')::date=(now() AT TIME ZONE 'UTC')::date)
             AND ($17='' OR strpos(crm67_lower(t.title),crm67_lower($17))>0)
             AND ($18='' OR t.task_type=$18)
             AND ($19::bigint IS NULL OR t.deal_id=$19)
             AND ($20::bigint IS NULL OR t.contact_id=$20 OR EXISTS(
                 SELECT FROM deal_contacts dc JOIN deals dd ON dd.id=dc.deal_id JOIN stages ds ON ds.id=dd.stage_id
                 WHERE dc.contact_id=$20 AND dc.deal_id=t.deal_id AND ($7 IS NULL OR dd.owner_id=ANY($7)) AND ($8 IS NULL OR ds.pipeline_id=ANY($8))))
             AND ($21::bigint IS NULL OR t.company_id=$21 OR EXISTS(
                 SELECT FROM deals dd JOIN stages ds ON ds.id=dd.stage_id WHERE dd.company_id=$21 AND dd.id=t.deal_id
                 AND ($7 IS NULL OR dd.owner_id=ANY($7)) AND ($8 IS NULL OR ds.pipeline_id=ANY($8))))),
             page AS (SELECT id FROM selected ORDER BY id LIMIT $9 OFFSET $10)
             SELECT (SELECT count(*) FROM selected),coalesce(jsonb_agg(
                (to_jsonb(t) || jsonb_build_object('owner_name',(SELECT name FROM users WHERE id=t.owner_id),
                'stage_name',(SELECT s.name FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.id=t.deal_id),
                'checklist',coalesce(
                (SELECT jsonb_agg(to_jsonb(c) || jsonb_build_object('done_by_name',u.name) ORDER BY c.sort_order,c.id) FROM task_checklist_items c LEFT JOIN users u ON u.id=c.done_by WHERE c.task_id=t.id),'[]'))) ORDER BY t.id),'[]')::text
             FROM tasks t JOIN page USING(id)")
            .bind(after).bind(exact).bind(pending).bind(all).bind(owners).bind(notes).bind(people).bind(pipes)
            .bind(i64::from(limit.clamp(1,200))).bind(offset).bind(filter_owners).bind(authors)
            .bind(q.get("important").is_some_and(|s|s=="1")).bind(state).bind(start).bind(end).bind(search)
            .bind(q.get("type").map_or("",String::as_str)).bind(q.get("deal_id").and_then(|s|s.parse::<i64>().ok())).bind(contact).bind(company)
            .fetch_one(&mut *self.tx).await?;
        let rows: Vec<Value> = serde_json::from_str(&raw)?;
        let mut out = Vec::new();
        for mut item in rows {
            if !notes {
                item["checklist"] = json!([]);
            }
            if let Some(items) = item["checklist"].as_array() {
                let total = items.len();
                let done = items.iter().filter(|v| !v["done_at"].is_null()).count();
                item["checklist_total"] = json!(total);
                item["checklist_done"] = json!(done);
            }
            if !details {
                for key in ["title", "task_type", "completion_result"] {
                    if let Some(s) = item[key].as_str() {
                        item[key] = json!(crm_core::sql::mask(s))
                    }
                }
                if let Some(items) = item["checklist"].as_array_mut() {
                    for entry in items {
                        if let Some(s) = entry["text"].as_str() {
                            entry["text"] = json!(crm_core::sql::mask(s))
                        }
                    }
                }
            }
            for (key, kind) in LINKS {
                if let Some(n) = item[key].as_i64() {
                    if let Some(link) = self.sales_rows(kind, 0, 1, Some(n)).await?.pop() {
                        item[format!("{}_name", kind.names().1)] = link["name"].clone();
                    } else {
                        item[key] = Value::Null;
                        if kind == Kind::Deal {
                            item["stage_name"] = Value::Null;
                        }
                    }
                }
            }
            let files = if notes
                && item["attachments_json"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
                && let Some((kind, id)) = file_parent(&item)
            {
                self.files(kind, id).await?
            } else {
                Value::Null
            };
            files::expand(&mut item, &files);
            out.push(item)
        }
        Ok((out, total))
    }
    pub async fn task_detail(&mut self, id: i64) -> Result<Value> {
        Ok(self
            .task_rows(Some(id), 0, 1, false, &Params::new())
            .await?
            .0
            .pop()
            .ok_or("Задача не найдена")?)
    }
    pub async fn task_page(
        &mut self,
        after: i64,
        limit: u16,
        q: &Params,
    ) -> Result<(Vec<Value>, i64)> {
        self.task_rows(None, after, limit, false, q).await
    }
    pub async fn task_counts(&mut self, q: &Params) -> Result<Value> {
        let mut args = q.clone();
        let mut counts = json!({});
        for state in ["open", "overdue", "today", "done"] {
            args.insert("state".into(), state.into());
            counts[state] = json!(self.task_page(0, 1, &args).await?.1);
        }
        Ok(counts)
    }
    /// Pending mode returns open, scheduled tasks for the calendar.
    pub async fn tasks(&mut self, after: i64, limit: u16, pending: bool) -> Result<Vec<Value>> {
        Ok(self
            .task_rows(None, after, limit, pending, &Params::new())
            .await?
            .0)
    }
}
fn file_parent(row: &Value) -> Option<(Kind, i64)> {
    LINKS
        .into_iter()
        .find_map(|(key, kind)| row[key].as_i64().map(|id| (kind, id)))
}
const LINKS: [(&str, Kind); 3] = [
    ("deal_id", Kind::Deal),
    ("contact_id", Kind::Contact),
    ("company_id", Kind::Company),
];

impl Accounts {
    pub async fn save_task(&self, h: &HeaderMap, id: Option<i64>, b: &Value) -> Result<i64> {
        Ok(self.save_task_action(h, id, b).await?.0)
    }
    pub async fn save_task_action(
        &self,
        h: &HeaderMap,
        id: Option<i64>,
        b: &Value,
    ) -> Result<(i64, Value)> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нужен вход через браузер".into());
        }
        let delete = b["deleted"] == true;
        let right = if delete {
            TASKS_DELETE
        } else if id.is_none() {
            TASKS_CREATE
        } else {
            TASKS_EDIT
        };
        let route = Declaration::need(&[right]).with_handler(());
        let mut req = self
            .request(h, &Method::POST, "/api/tasks", "local", &route)
            .await?;
        let before = if let Some(n) = id {
            req.watch("tasks", n).await?
        } else {
            Value::Null
        };
        let saved = req.task_write(id, b).await?;
        let undo = req
            .single_undo(
                "tasks",
                before,
                if delete {
                    "Задача удалена"
                } else {
                    "Задача изменена"
                },
            )
            .await?;
        req.tx.commit().await?;
        Ok((saved, undo))
    }
}
impl Request {
    pub(super) async fn task_write(&mut self, id: Option<i64>, b: &Value) -> Result<i64> {
        let req = self;
        let input = b.as_object().ok_or("Проверьте задачу")?;
        if input.is_empty()
            || input.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "title"
                        | "task_type"
                        | "due_at"
                        | "duration_minutes"
                        | "all_day"
                        | "important"
                        | "owner_id"
                        | "deal_id"
                        | "contact_id"
                        | "company_id"
                        | "completed"
                        | "result"
                        | "checklist"
                        | "attachment_ids"
                        | "deleted"
                )
            })
        {
            return Err("Проверьте поля задачи".into());
        }
        let delete = b["deleted"] == true;
        if input.contains_key("deleted") && (!delete || id.is_none() || input.len() != 1) {
            return Err("Проверьте удаление".into());
        }
        let u = req.user().ok_or("Нет прав")?;
        let me = u.id;
        let items =
            crm_core::sales_values::checklist_items(&b["checklist"]).ok_or("Проверьте чек-лист")?;
        if !items.is_empty() && (id.is_some() || !can(u, SEE_NOTES)) {
            return Err("Нет прав".into());
        }
        let admin = u.role_kind == "owner";
        let details = can(u, SEE_CONTACT_DETAILS);
        let old: Value = if let Some(n) = id {
            if req
                .task_rows(Some(n), 0, 1, false, &Params::new())
                .await?
                .0
                .is_empty()
            {
                return Err("Задача не найдена".into());
            }
            let raw:String=query_scalar("SELECT to_jsonb(t)::text FROM tasks t WHERE id=$1 AND deleted_at IS NULL FOR UPDATE").bind(n).fetch_one(&mut *req.tx).await?;
            if delete {
                query("UPDATE tasks SET deleted_at=to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS'),deleted_by=$1 WHERE id=$2").bind(me).bind(n).execute(&mut *req.tx).await?;

                return Ok(n);
            }
            serde_json::from_str(&raw)?
        } else {
            json!({"owner_id":me,"task_type":"Связаться","title":"","created_by":me,"important":0,"completion_result":""})
        };
        let plan = Schedule::parse(b, &old).ok_or("Проверьте срок")?;
        let mut row = old.clone();
        for (k, v) in input {
            row[k] = v.clone()
        }
        row["due_at"] = json!(plan.due);
        row["duration_minutes"] = json!(plan.duration);
        row["all_day"] = json!(i64::from(plan.all_day));
        let rescheduled = id.is_some()
            && ["due_at", "duration_minutes", "all_day"]
                .iter()
                .any(|k| row[*k] != old[*k]);
        let reassigned = id.is_some() && row["owner_id"] != old["owner_id"];
        if id.is_some()
            && !admin
            && old["owner_id"] != me
            && (rescheduled
                || reassigned
                || (b["completed"] == false && !old["completed_at"].is_null()))
        {
            return Err("Нет прав".into());
        }
        if id.is_none() || row["owner_id"] != old["owner_id"] {
            let owner = row["owner_id"].as_i64().ok_or("Укажите исполнителя")?;
            req.check_owner(Kind::Deal, Some(owner)).await?;
        }
        for (key, kind) in LINKS {
            if row[key] != old[key] {
                if let Some(previous) = old[key].as_i64()
                    && req.sales_rows(kind, 0, 1, Some(previous)).await?.is_empty()
                {
                    if !row[key].is_null() {
                        return Err("Проверьте связь".into());
                    }
                    row[key] = old[key].clone();
                    continue;
                }
                {
                    let value = &row[key];
                    if !value.is_null()
                        && req
                            .sales_rows(kind, 0, 1, Some(value.as_i64().ok_or("Проверьте связь")?))
                            .await?
                            .is_empty()
                    {
                        return Err("Проверьте связь".into());
                    }
                }
            }
        }
        if !row["company_id"].is_null()
            && (!row["deal_id"].is_null() || !row["contact_id"].is_null())
        {
            return Err("Проверьте связи".into());
        }
        for (key, max) in [
            ("title", 500),
            ("task_type", 50),
            ("completion_result", 5000),
        ] {
            let src = if key == "completion_result" {
                "result"
            } else {
                key
            };
            if let Some(v) = b.get(src) {
                let s = v.as_str().ok_or("Ожидается строка")?.trim();
                if s.encode_utf16().count() > max {
                    return Err("Слишком длинное значение".into());
                }
                if !details
                    && let Some(prev) = old[key].as_str()
                    && crm_core::sql::mask(prev) != prev
                {
                    return Err("Поле скрыто".into());
                }
                row[key] = json!(s);
            }
        }
        if row["task_type"] == "" {
            row["task_type"] = json!("Связаться")
        }
        if row["title"] == ""
            && !matches!(row["task_type"].as_str(), Some("пинг" | "Встреча" | "КП"))
        {
            return Err("Укажите задачу".into());
        }
        if b.get("result").is_some() && b["completed"] != true {
            return Err("Сначала завершите задачу".into());
        }
        if let Some(v) = b.get("completed") {
            if v.as_bool().ok_or("Проверьте статус")? {
                if old["completed_at"].is_null() {
                    row["completed_at"] = json!(crm_core::sales_values::now_iso());
                }
            } else {
                row["completed_at"] = Value::Null;
                row["completion_result"] = json!("");
            }
        }
        if let Some(v) = b.get("important") {
            row["important"] = json!(i64::from(v.as_bool().ok_or("Проверьте важность")?))
        }

        if b.get("attachment_ids").is_some()
            || id.is_none()
            || file_parent(&row) != file_parent(&old)
        {
            row["attachments_json"] = req
                .attachment_ids(file_parent(&row), &b["attachment_ids"])
                .await?;
        }
        let cols = "attachments_json,title,task_type,deal_id,contact_id,company_id,owner_id,created_by,due_at,duration_minutes,all_day,important,completed_at,completion_result";
        let select = format!("SELECT {cols} FROM jsonb_populate_record(NULL::tasks,$1::jsonb)");
        let saved = if let Some(n) = id {
            query_scalar(&format!(
                "UPDATE tasks SET ({cols})=({select}) WHERE id=$2 RETURNING id"
            ))
            .bind(row.to_string())
            .bind(n)
            .fetch_one(&mut *req.tx)
            .await?
        } else {
            query_scalar(&format!("INSERT INTO tasks({cols}) {select} RETURNING id"))
                .bind(row.to_string())
                .fetch_one(&mut *req.tx)
                .await?
        };
        if let Some(deal) = row["deal_id"].as_i64() {
            let mut events = Vec::new();
            if rescheduled {
                events.push("Срок задачи изменён".to_owned());
            }
            if reassigned {
                let owner: String = query_scalar("SELECT name FROM users WHERE id=$1")
                    .bind(row["owner_id"].as_i64())
                    .fetch_one(&mut *req.tx)
                    .await?;
                events.push(format!("Исполнитель задачи: {owner}"));
            }
            if b["completed"] == true
                && (old["completed_at"].is_null()
                    || row["completion_result"] != old["completion_result"])
            {
                events.push(format!(
                    "Задача выполнена: {}",
                    row["completion_result"].as_str().unwrap_or_default()
                ));
            }
            if !events.is_empty() {
                query(
                    "INSERT INTO activity(deal_id,user_id,event) SELECT $1,$2,unnest($3::text[])",
                )
                .bind(deal)
                .bind(me)
                .bind(events)
                .execute(&mut *req.tx)
                .await?;
            }
        }
        if !items.is_empty() {
            query("INSERT INTO task_checklist_items(task_id,text,sort_order,created_by) SELECT $1,label,n,$2 FROM unnest($3::text[]) WITH ORDINALITY AS entry(label,n)")
                .bind(saved).bind(me).bind(items).execute(&mut *req.tx).await?;
        }
        Ok(saved)
    }
}

impl Accounts {
    pub async fn restore_task(&self, h: &HeaderMap, id: i64) -> Result<()> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[TASKS_CREATE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/tasks", "local", &route)
            .await?;
        let args = Params::from([("state".into(), "deleted".into())]);
        if r.task_rows(Some(id), 0, 1, false, &args)
            .await?
            .0
            .is_empty()
        {
            return Err("Задача не найдена".into());
        }
        let result=query("UPDATE tasks t SET deleted_at=NULL,deleted_by=NULL WHERE t.id=$1 AND t.deleted_at IS NOT NULL
            AND NOT EXISTS(SELECT FROM deals WHERE id=t.deal_id AND deleted_at IS NOT NULL)
            AND NOT EXISTS(SELECT FROM contacts WHERE id=t.contact_id AND deleted_at IS NOT NULL)
            AND NOT EXISTS(SELECT FROM companies WHERE id=t.company_id AND deleted_at IS NOT NULL)")
            .bind(id).execute(&mut *r.tx).await?;
        if result.rows_affected() != 1 {
            return Err("Проверьте связанные записи".into());
        }
        r.tx.commit().await?;
        Ok(())
    }
}

impl Accounts {
    pub async fn checklist(
        &self,
        h: &HeaderMap,
        task: i64,
        item: Option<i64>,
        m: &Method,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = if m == Method::GET {
            Declaration::signed_in()
        } else {
            Declaration::need(&[TASKS_EDIT])
        }
        .with_handler(());
        let mut r = self.request(h, m, "/api/tasks", "local", &route).await?;
        let u = r.user().ok_or("Нет прав")?;
        let me = u.id;
        let details = can(u, SEE_CONTACT_DETAILS);
        if m != Method::GET && !can(u, SEE_NOTES) {
            return Err("Нет прав".into());
        }
        let before = r
            .task_rows(Some(task), 0, 1, false, &Params::new())
            .await?
            .0
            .pop()
            .ok_or("Задача не найдена")?;
        if m == Method::GET {
            return Ok(json!({"items":before["checklist"]}));
        }
        if !before["completed_at"].is_null() {
            return Err("Задача выполнена".into());
        }
        query("SELECT id FROM tasks WHERE id=$1 FOR UPDATE")
            .bind(task)
            .fetch_one(&mut *r.tx)
            .await?;
        let label = || {
            crm_core::sales_values::checklist_item(&b["text"]).ok_or("Проверьте пункт чек-листа")
        };
        let affected = match (m, item) {
            (&Method::POST, None) => {
                if before["checklist_total"].as_i64().unwrap_or(0) >= 50 {
                    return Err("Проверьте число пунктов".into());
                }
                query("INSERT INTO task_checklist_items(task_id,text,created_by,sort_order) SELECT $1,$2,$3,coalesce(max(sort_order),0)+1 FROM task_checklist_items WHERE task_id=$1")
                    .bind(task).bind(label()?).bind(me).execute(&mut *r.tx).await?
            }
            (&Method::PATCH, Some(n)) => {
                let text = b.get("text").map(|_| label()).transpose()?;
                let done = b
                    .get("done")
                    .map(|v| v.as_bool().ok_or("Проверьте отметку"))
                    .transpose()?;
                if text.is_none() && done.is_none() {
                    return Err("Проверьте пункт".into());
                }
                if text.is_some() && !details {
                    let old: String = query_scalar(
                        "SELECT text FROM task_checklist_items WHERE task_id=$1 AND id=$2",
                    )
                    .bind(task)
                    .bind(n)
                    .fetch_optional(&mut *r.tx)
                    .await?
                    .ok_or("Запись не найдена")?;
                    if crm_core::sql::mask(&old) != old {
                        return Err("Нет прав".into());
                    }
                }
                query("UPDATE task_checklist_items SET text=coalesce($3,text),
                       done_at=CASE WHEN $4::boolean IS NULL THEN done_at WHEN $4 THEN $5 ELSE NULL END,
                       done_by=CASE WHEN $4 IS NULL THEN done_by WHEN $4 THEN $6 ELSE NULL END WHERE task_id=$1 AND id=$2")
                    .bind(task).bind(n).bind(text).bind(done).bind(crm_core::sales_values::now_iso()).bind(me).execute(&mut *r.tx).await?
            }
            (&Method::DELETE, Some(n)) => {
                query("DELETE FROM task_checklist_items WHERE task_id=$1 AND id=$2")
                    .bind(task)
                    .bind(n)
                    .execute(&mut *r.tx)
                    .await?
            }
            _ => return Err("Проверьте пункт".into()),
        };
        if affected.rows_affected() != 1 {
            return Err("Запись не найдена".into());
        }
        let updated = r
            .task_rows(Some(task), 0, 1, false, &Params::new())
            .await?
            .0
            .pop()
            .ok_or("Задача не найдена")?;
        r.tx.commit().await?;
        Ok(json!({"items":updated["checklist"]}))
    }
}

impl Request {
    pub async fn result_hints(&mut self, ty: &str) -> Result<Value> {
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_NOTES) || !can(u, SEE_CONTACT_DETAILS) {
            return Ok(json!({"hints":[]}));
        }
        let rows:Vec<String>=query_scalar("WITH own AS (SELECT crm67_lower(trim(completion_result)) k,trim(completion_result) result,crm67_due(completed_at) at_time,coalesce(nullif(task_type,''),'Связаться') kind FROM tasks WHERE owner_id=$1 AND deleted_at IS NULL AND completed_at IS NOT NULL AND trim(completion_result)<>'')
 SELECT (SELECT result FROM own x WHERE x.k=t.k ORDER BY at_time DESC NULLS LAST,result LIMIT 1)
 FROM own t WHERE kind=$2 AND at_time>=now()-interval '90 days' GROUP BY k HAVING count(*)>=2 ORDER BY count(*) DESC,max(at_time) DESC,k LIMIT 3").bind(u.id).bind(if ty.is_empty(){"Связаться"}else{ty}).fetch_all(&mut *self.tx).await?;
        Ok(json!({"hints":rows}))
    }
}
