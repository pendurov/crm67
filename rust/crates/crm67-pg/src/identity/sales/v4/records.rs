// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;

const DEALS:&str="SELECT d.*,s.pipeline_id,s.kind stage_kind,
 (SELECT id FROM loss_reasons WHERE crm67_lower(trim(name))=crm67_lower(nullif(trim(d.loss_reason),'')) ORDER BY position,id LIMIT 1) reason,
 (SELECT created_at FROM deal_stage_history WHERE deal_id=d.id ORDER BY id DESC LIMIT 1) entered
 FROM deals d JOIN stages s ON s.id=d.stage_id";
const TASKS:&str="SELECT t.*,coalesce(deal_id,contact_id,company_id) entity_id,
 CASE WHEN deal_id IS NOT NULL THEN 'leads' WHEN contact_id IS NOT NULL THEN 'contacts' WHEN company_id IS NOT NULL THEN 'companies' END entity_type,
 (SELECT count(DISTINCT task_type) FROM tasks WHERE deleted_at IS NULL AND task_type<=t.task_type) type_id FROM tasks t";
const INBOX: &str = "SELECT * FROM inbox_leads";
const FIELDS:&str="(SELECT jsonb_agg(jsonb_build_object('field_id',f.id,'field_name',f.name,'field_type',f.field_type,'field_code',NULL,'values',jsonb_build_array(jsonb_build_object('value',v.value))) ORDER BY f.sort_order,f.id)
 FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id WHERE f.entity_type=$5 AND v.entity_id=x.id AND v.value<>'') custom_values";

fn epoch(column: &str) -> String {
    format!("floor(extract(epoch FROM {column}))::bigint")
}
fn nonempty(v: &Value) -> Value {
    if v == "" { Value::Null } else { v.clone() }
}
pub(super) fn basic(row: &Value, area: &str, with: &[&str]) -> Value {
    let id = &row["id"];
    let tags = row["tags"]
        .as_str()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|name| json!({"name":name,"id":null,"color":null}))
        .collect::<Vec<_>>();
    let mut out = json!({"id":id,"name":row["name"],"account_id":1,"responsible_user_id":row["owner_id"],"group_id":0,"created_at":row["created"],"updated_at":row["modified"],
 "created_by":row["created_by"].as_i64().unwrap_or_default(),"updated_by":row["updated_by"].as_i64().unwrap_or_default(),"is_deleted":!row["deleted_at"].is_null(),
 "_links":{"self":{"href":format!("/api/v4/{area}/{id}")}},"_embedded":{"tags":tags}});
    let embed = &mut out["_embedded"];
    if area != "companies" {
        embed["companies"] = if row["company"].is_null() {
            json!([])
        } else {
            json!([{"id":row["company"]}])
        }
    }
    let mut fields = vec![];
    if area == "leads" {
        if with.contains(&"contacts") {
            let mut links = row["links"].clone();
            if let Some(items) = links.as_array_mut()
                && !items.iter().any(|c| c["is_main"] == true)
            {
                if let Some(first) = items.first_mut() {
                    first["is_main"] = json!(true);
                } else if let Some(id) = row["fallback_contact"].as_i64() {
                    items.push(json!({"id":id,"is_main":true}));
                }
            }
            embed["contacts"] = links;
        }
        if with.contains(&"loss_reason") {
            embed["loss_reason"] = if nonempty(&row["loss_reason"]).is_null() {
                json!([])
            } else {
                json!([{"id":row["reason"],"name":row["loss_reason"],"_links":{"self":{"href":"/api/v4/leads/loss_reasons"}}}])
            }
        }
        out["price"] = row["price"].clone();
        out["status_id"] = row["stage_id"].clone();
        out["status_kind"] = row["stage_kind"].clone();
        out["pipeline_id"] = row["pipeline_id"].clone();
        out["loss_reason_id"] = row["reason"].clone();
        out["status_entered_at"] = if row["entered_at"].is_null() {
            row["created"].clone()
        } else {
            row["entered_at"].clone()
        };
        out["closed_at"] = if row["stage_kind"] == "active" {
            Value::Null
        } else {
            row["entered_at"].clone()
        };
        out["closest_task_at"] = row["closest"].clone();
        out["score"] = Value::Null;
        for key in ["loss_reason", "source", "description"] {
            out[key] = nonempty(&row[key]);
        }
    } else {
        if with.contains(&"leads") {
            embed["leads"] = row["links"].clone()
        }
        if area == "contacts" {
            out["first_name"] = row["first_name"].clone();
            out["last_name"] = row["last_name"].clone()
        }
        for (code, name, ty, keys) in [
            (
                "PHONE",
                "Телефон",
                "multitext",
                &["phone", "work_phone"][..],
            ),
            (
                "EMAIL",
                "Email",
                "multitext",
                &["email", "email2", "email3"][..],
            ),
            ("WEB", "Сайт", "url", &["website"][..]),
            ("POSITION", "Должность", "text", &["position"][..]),
            ("ADDRESS", "Адрес", "text", &["address"][..]),
        ] {
            let mut values = vec![];
            for k in keys {
                if let Some(raw) = row[k].as_str().filter(|s| !s.is_empty()) {
                    let mut v = json!({"value":raw});
                    if ty == "multitext" {
                        v["enum_code"] = json!(if *k == "phone" && area == "contacts" {
                            "MOB"
                        } else {
                            "WORK"
                        })
                    }
                    values.push(v)
                }
            }
            if !values.is_empty() {
                fields.push(json!({"field_id":null,"field_name":name,"field_type":ty,"field_code":code,"values":values}))
            }
        }
    }
    if let Some(custom) = row["custom_values"].as_array() {
        fields.extend(custom.iter().cloned())
    }
    out["custom_fields_values"] = if fields.is_empty() {
        Value::Null
    } else {
        json!(fields)
    };
    out
}

fn present(area: &str, r: &Value, with: &[&str]) -> Value {
    match area {
        "events" => {
            json!({"id":r["event_id"],"type":r["event_type"],"entity_id":r["entity_id"],"entity_type":"lead","created_by":r["created_by"],"created_at":r["created"],"account_id":1,"value_before":r["value_before"],"value_after":r["value_after"],"_links":{"self":{"href":format!("/api/v4/events/{}",r["event_id"].as_str().unwrap_or_default())}}})
        }
        "history" => {
            let label = match r["entity_type"].as_str() {
                Some("leads") => "lead",
                Some("contacts") => "contact",
                _ => "company",
            };
            json!({"id":format!("{}:{}",label,r["id"]),"entity_type":label,"entity_id":r["entity_id"],"entity_name":r["entity_name"],"pipeline_id":r["pipeline_id"],"created_by":r["created_by"],"created_at":r["created"],"text":r["event"]})
        }
        "tasks" => {
            let done = !r["completed_at"].is_null();
            let mut v = json!({"id":r["id"],"created_by":r["created_by"],"updated_by":r["created_by"],"created_at":r["created"],"updated_at":r["modified"],
 "responsible_user_id":r["owner_id"],"group_id":0,"entity_id":r["entity_id"],"entity_type":r["entity_type"],
 "duration":r["duration_minutes"].as_i64().unwrap_or_default().saturating_mul(60),"is_completed":done,"task_type_id":r["type_id"],"task_type_name":r["task_type"],"text":r["title"],
 "result":if done{json!({"text":r["completion_result"]})}else{json!([])},"complete_till":r["due"],"completed_at":r["completed"],
 "all_day":r["all_day"]==1,"is_important":r["important"]==1,"account_id":1});
            if with.contains(&"checklist") {
                v["_embedded"] = json!({"checklist":r["checks"]})
            }
            v
        }
        "notes" => {
            let author = r["created_by"].as_i64().unwrap_or_default();
            let mut item = json!({"id":r["id"],"entity_id":r["entity_id"],"created_by":author,"updated_by":author,"responsible_user_id":author,"group_id":0,"created_at":r["created"],"updated_at":r["modified"],"account_id":1,"note_type":r["note_type"],"params":{"text":r["body"]}});
            if r["note_type"] == "attachment" {
                item["params"] =
                    json!({"text":"","original_name":r["body"],"file_size":r["file_size"]});
            } else {
                if let Some(flag) = r["flag"].as_i64() {
                    item[if r["note_type"] == "common" {
                        "is_pinned"
                    } else {
                        "is_important"
                    }] = json!(flag != 0);
                }
                if !nonempty(&r["subject"]).is_null() {
                    item["params"]["subject"] = r["subject"].clone();
                }
                if r["files"].is_array() {
                    item["params"]["attachments"] = r["files"].clone();
                }
            }
            item
        }
        "unsorted" => {
            json!({"id":r["id"],"uid":r["id"].to_string(),"source_uid":null,"source_name":nonempty(&r["source"]),"category":"forms","pipeline_id":r["pipeline_id"],"status":r["status"],"suspicious":nonempty(&r["suspicious"]),"repeats":r["repeats"],"created_at":r["created"],"created_by":r["created_by"],"resolved_at":r["resolved"],"resolved_by":r["resolved_by"],
 "metadata":{"title":r["title"],"contact_name":r["contact_name"],"company_name":r["company_name"],"phone":r["phone"],"email":r["email"],"website":r["website"],"message":r["message"]},"account_id":1,"_embedded":{"leads":if r["deal_id"].is_null(){json!([])}else{json!([{"id":r["deal_id"]}])},"contacts":[],"companies":[]}})
        }
        _ => basic(r, area, with),
    }
}

impl Request {
    pub(super) async fn records(
        &mut self,
        path: &[&str],
        args: &[(String, String)],
    ) -> Result<Reply> {
        let normalized = super::nested::lists(args);
        let args = normalized.as_slice();
        let arg = |k: &str| args.iter().find(|p| p.0 == k).map_or("", |p| p.1.as_str());
        let get = |k: &str, default: i64| {
            if arg(k).is_empty() {
                Ok(default)
            } else {
                number(arg(k))
            }
        };
        let page = get("page", 1)?;
        let limit = get("limit", 50)?.min(if path == ["events"] { 100 } else { 250 });
        let offset = (page - 1)
            .checked_mul(limit)
            .filter(|v| *v <= i32::MAX as i64)
            .ok_or(BAD)?;
        let with = arg("with")
            .split(',')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let mut exact = None;
        let mut parent = None;
        let aggregate = matches!(path, ["today" | "opencrm", "aggregate"]);
        let area = match path {
            ["today" | "opencrm", "history"] => "history",
            ["today" | "opencrm", "aggregate"] => match arg("entity") {
                s @ ("leads" | "contacts" | "companies" | "tasks" | "unsorted") => s,
                _ => return Err(BAD.into()),
            },
            ["leads", "unsorted"] => "unsorted",
            [a, "notes"] | [a, _, "notes"] => {
                kind(a)?;
                if path.len() == 3 {
                    parent = Some(number(path[1])?)
                }
                "notes"
            }
            [a, n] => {
                kind(a)?;
                exact = Some(number(n)?);
                *a
            }
            [a] => *a,
            _ => return Err(MISSING.into()),
        };
        let entity = kind(path[0]).map_or("", |k| k.names().1);
        let people = matches!(area, "contacts" | "companies");
        let cards = people || area == "leads";
        if with.iter().any(|s| {
            !matches!(
                (area, *s),
                ("tasks", "checklist")
                    | ("leads", "loss_reason" | "contacts" | "stage_times")
                    | ("contacts" | "companies", "leads")
                    | ("tasks" | "leads" | "companies" | "contacts", "only_deleted")
            )
        }) {
            return Err(BAD.into());
        }
        let source = match area {
            "history" => include_str!("history.sql"),
            "events" => include_str!("events.sql"),
            "leads" => DEALS,
            "contacts" => "SELECT * FROM contacts",
            "companies" => "SELECT * FROM companies",
            "tasks" => TASKS,
            "unsorted" => INBOX,
            "notes" => include_str!("notes.sql"),
            _ => return Err(MISSING.into()),
        };
        let created = if matches!(area, "tasks" | "unsorted") {
            "crm67_due(x.created_at)"
        } else {
            "x.created_at"
        };
        let modified = match area {
            "leads" => "x.updated_at",
            "tasks" => "crm67_due(coalesce(x.completed_at,x.created_at))",
            _ => created,
        };
        let mut extra = format!("{} created,{} modified", epoch(created), epoch(modified));
        if area == "notes" {
            extra.push_str(",(SELECT jsonb_agg(jsonb_build_object('id',a.id,'original_name',a.filename,'file_size',a.byte_size,'mime_type',a.mime_type) ORDER BY f.pos)
               FROM jsonb_array_elements_text(x.attachments_json) WITH ORDINALITY AS f(value,pos)
               JOIN attachments a ON a.id=f.value::bigint AND a.entity_type=$5 AND a.entity_id=x.entity_id) files");
        }
        if cards {
            extra.push(',');
            extra.push_str(FIELDS)
        }
        if matches!(area, "leads" | "contacts") {
            extra.push_str(
                ",(SELECT id FROM companies WHERE id=x.company_id AND deleted_at IS NULL) company",
            )
        }
        match area{
 "leads"=>extra.push_str(",floor(extract(epoch FROM x.entered))::bigint entered_at,
 (SELECT floor(extract(epoch FROM min(crm67_due(due_at))))::bigint FROM tasks WHERE deal_id=x.id AND deleted_at IS NULL AND completed_at IS NULL) closest,
 (SELECT id FROM contacts WHERE id=x.contact_id AND deleted_at IS NULL) fallback_contact,
 ARRAY(SELECT jsonb_build_object('id',c.id,'is_main',c.id IS NOT DISTINCT FROM x.contact_id) FROM deal_contacts l JOIN contacts c ON c.id=l.contact_id WHERE l.deal_id=x.id AND c.deleted_at IS NULL ORDER BY l.created_at,c.id) links"),
 "contacts"=>extra.push_str(",ARRAY(SELECT jsonb_build_object('id',d.id) FROM deal_contacts l JOIN deals d ON d.id=l.deal_id WHERE l.contact_id=x.id AND d.deleted_at IS NULL ORDER BY d.id) links"),
 "companies"=>extra.push_str(",ARRAY(SELECT jsonb_build_object('id',d.id) FROM deals d WHERE d.company_id=x.id AND d.deleted_at IS NULL ORDER BY d.id) links"),
 "tasks"=>extra.push_str(",floor(extract(epoch FROM crm67_due(x.due_at)))::bigint due,floor(extract(epoch FROM crm67_due(x.completed_at)))::bigint completed,ARRAY(SELECT jsonb_build_object('id',c.id,'text',c.text,'is_done',c.done_at IS NOT NULL,'done_at',floor(extract(epoch FROM crm67_due(c.done_at))),'done_by',c.done_by) FROM task_checklist_items c WHERE c.task_id=x.id AND x.deleted_at IS NULL ORDER BY c.sort_order,c.id) checks"),
 "unsorted"=>extra.push_str(",floor(extract(epoch FROM crm67_due(x.resolved_at)))::bigint resolved"),
 _=>{}
 }
        let mut conditions = vec!["($2::bigint IS NULL OR x.id=$2)".to_owned()];
        if cards || area == "tasks" {
            conditions.push(
                if with.contains(&"only_deleted") {
                    "x.deleted_at IS NOT NULL"
                } else {
                    "x.deleted_at IS NULL"
                }
                .into(),
            )
        }
        if parent.is_some() {
            conditions.push("x.entity_id=$6".into())
        }
        if area == "unsorted" {
            conditions.push(
                match arg("filter[state]") {
                    "pending" | "" => "x.status='pending'",
                    "accepted" => "x.status='accepted'",
                    "rejected" => "x.status='rejected'",
                    "suspicious" => "x.status='pending' AND x.suspicious<>''",
                    "all" => "true",
                    _ => return Err(BAD.into()),
                }
                .into(),
            );
        }
        let mut filters = std::collections::BTreeMap::<String, Vec<String>>::new();
        let mut order = if area == "events" {
            "x.created_at DESC,x.event_id DESC"
        } else if area == "notes" {
            "x.created_at,x.id"
        } else if area == "history" {
            "x.created_at DESC,x.entity_type,x.id DESC"
        } else {
            "x.id"
        }
        .to_owned();
        let mut nested = super::nested::Nested::default();
        for (key, v) in args {
            if nested.take(area, key, v)? {
                continue;
            }
            let k = key.strip_suffix("[]").unwrap_or(key);
            let col = match k {
                "page" | "limit" | "with_total" | "with" => continue,
                "entity" | "group_by" | "tz_offset" if aggregate => continue,
                "filter[preset]" if people => {
                    conditions.push(super::nested::people_preset(area, v)?);
                    continue;
                }
                "filter[name]" if area == "leads" => {
                    conditions.push("strpos(crm67_lower(x.name),crm67_lower($1::text::jsonb->'filter[name]'->>0))>0".into());
                    filters.insert(k.into(), vec![v.clone()]);
                    continue;
                }
                "filter[tasks]" | "filter[preset]"
                    if area == "leads"
                        && (k == "filter[tasks]"
                            || matches!(v.as_str(), "noTasks" | "overdue")) =>
                {
                    let (neg, due) = match v.as_str() {
                        "noTasks" | "none" => ("NOT ", ""),
                        "open" => ("", ""),
                        "overdue" => ("", " AND crm67_due(t.due_at)<now()"),
                        _ => return Err(BAD.into()),
                    };
                    conditions.push(format!("{neg}EXISTS(SELECT FROM tasks t WHERE t.deal_id=x.id AND t.deleted_at IS NULL AND t.completed_at IS NULL{due})"));
                    continue;
                }
                "filter[preset]" if area == "leads" => {
                    conditions.push(
                        match v.as_str() {
                            "won" => "x.stage_kind='won'",
                            "lost" => "x.stage_kind='lost'",
                            "open" => "x.stage_kind='active'",
                            _ => return Err(BAD.into()),
                        }
                        .into(),
                    );
                    continue;
                }
                "filter[state]" if area == "unsorted" => continue,
                "filter[entity]" if area == "events" => {
                    if v != "lead" {
                        conditions.push("false".to_owned());
                    }
                    continue;
                }
                "filter[type]" if area == "events" => "x.event_type",
                "filter[entity_id]" if area == "events" => "x.entity_id",
                "filter[pipeline_id]" if area == "events" => "x.pipeline_id",
                "filter[id]" => "x.id",
                "filter[responsible_user_id]" if cards || area == "tasks" => {
                    "coalesce(x.owner_id::text,'unassigned')"
                }
                "filter[pipeline_id]" if matches!(area, "leads" | "unsorted" | "history") => {
                    "x.pipeline_id"
                }
                "filter[status_id]" if area == "leads" => "x.stage_id",
                "filter[entity_id]"
                    if area == "tasks"
                        && !args.iter().any(|(k, _)| {
                            matches!(k.as_str(), "filter[entity_type]" | "filter[entity_type][]")
                        }) =>
                {
                    "x.deal_id"
                }
                "filter[entity_id]" if matches!(area, "tasks" | "notes" | "history") => {
                    "x.entity_id"
                }
                "filter[entity_type]" if matches!(area, "tasks" | "history") => "x.entity_type",
                "filter[task_type]" if area == "tasks" => "x.task_type",
                "filter[is_important]" if area == "tasks" => "x.important",
                "filter[status_id]" if area == "tasks" => {
                    "(SELECT stage_id FROM deals WHERE id=x.deal_id)"
                }
                "filter[pipeline_id]" if area == "tasks" => {
                    "(SELECT s.pipeline_id FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.id=x.deal_id)"
                }
                "filter[state]" if area == "tasks" => {
                    if !with.contains(&"only_deleted") {
                        conditions.push(
                            match v.as_str() {
                                "all" => "true",
                                "done" => "x.completed_at IS NOT NULL",
                                "open" => "x.completed_at IS NULL",
                                "overdue" => "x.completed_at IS NULL AND crm67_due(x.due_at)<now()",
                                _ => return Err(BAD.into()),
                            }
                            .into(),
                        )
                    }
                    continue;
                }
                "filter[is_completed]" if area == "tasks" => {
                    if !arg("filter[state]").is_empty() || with.contains(&"only_deleted") {
                        continue;
                    }
                    conditions.push(
                        match v.as_str() {
                            "true" | "1" => "x.completed_at IS NOT NULL",
                            "false" | "0" => "x.completed_at IS NULL",
                            _ => return Err(BAD.into()),
                        }
                        .into(),
                    );
                    continue;
                }
                "filter[created_by]" if !people => "x.created_by",
                "filter[updated_by]" if area == "leads" => "x.updated_by",
                "filter[sources]" if area == "leads" => "x.source",
                "filter[source]" if matches!(area, "leads" | "unsorted") => "x.source",
                "filter[tags]" if cards => "tag",
                "filter[note_type]" if area == "notes" => "x.note_type",
                "query" => {
                    let columns = match area {
                        "tasks" => "x.title",
                        "leads" => "x.name,x.source,x.tags,x.id",
                        "notes" => "x.body",
                        "history" => "x.event",
                        "unsorted" => {
                            "x.title,x.contact_name,x.company_name,x.phone,x.email,x.message"
                        }
                        _ => "x.name,x.email,x.phone,x.tags",
                    };
                    let digits = v.chars().filter(char::is_ascii_digit).collect::<String>();
                    let mut condition = format!(
                        "strpos(crm67_lower(concat_ws(' ',{columns})),crm67_lower($1::text::jsonb->>'query'))>0"
                    );
                    if matches!(area, "contacts" | "companies")
                        && digits.len() >= 7
                        && v.chars().all(|c| c.is_ascii_digit() || "+ ()-".contains(c))
                    {
                        let number = if digits.len() == 11 && digits.starts_with(['7', '8']) {
                            &digits[1..]
                        } else {
                            &digits
                        };
                        let phones = if area == "contacts" {
                            "x.phone,x.work_phone"
                        } else {
                            "x.phone"
                        };
                        condition = format!(
                            "({condition} OR EXISTS(SELECT FROM unnest(ARRAY[{phones}]) ph WHERE strpos(regexp_replace(ph,'[^0-9]','','g'),'{number}')>0))"
                        );
                    }
                    conditions.push(condition);
                    filters.insert("query".into(), vec![v.clone()]);
                    continue;
                }
                "order[id]" | "order[created_at]" | "order[updated_at]" | "order[price]"
                    if matches!(v.as_str(), "asc" | "desc") =>
                {
                    let by = match k {
                        "order[created_at]" => created,
                        "order[updated_at]" => modified,
                        "order[price]" if area == "leads" => "x.price",
                        "order[id]" => "x.id",
                        _ => return Err(BAD.into()),
                    };
                    order = format!("{by} {v},x.id {v}");
                    if area == "events" {
                        order.push_str(",x.event_id")
                    }
                    if area == "history" {
                        order.push_str(",x.entity_type")
                    }
                    continue;
                }
                _ => {
                    let (base, op) = if let Some(s) = k.strip_suffix("[from]") {
                        (s, ">=")
                    } else if let Some(s) = k.strip_suffix("[to]") {
                        (s, "<=")
                    } else {
                        return Err(BAD.into());
                    };
                    let col = match base {
                        "filter[complete_till]" if area == "tasks" => epoch("crm67_due(x.due_at)"),
                        "filter[completed_at]" if area == "tasks" => {
                            epoch("crm67_due(x.completed_at)")
                        }
                        "filter[price]" if area == "leads" => "x.price".into(),
                        "filter[created_at]" => epoch(created),
                        "filter[updated_at]" => epoch(modified),
                        "filter[closed_at]" if area == "leads" => {
                            epoch("CASE WHEN x.stage_kind<>'active' THEN x.entered END")
                        }
                        "filter[resolved_at]" if area == "unsorted" => {
                            epoch("crm67_due(x.resolved_at)")
                        }
                        _ => return Err(BAD.into()),
                    };
                    let n = v.parse::<i64>().map_err(|_| BAD)?;
                    conditions.push(format!("{col}{op}{n}"));
                    continue;
                }
            };
            if !filters.contains_key(k) {
                let values = format!("SELECT jsonb_array_elements_text($1::text::jsonb->'{k}')");
                conditions.push(if col=="tag"{format!("EXISTS(SELECT FROM unnest(string_to_array(x.tags,',')) t WHERE crm67_lower(trim(t)) IN(SELECT crm67_lower(trim(val)) FROM ({values}) AS tags(val)))")}else{format!("({col})::text IN({values})")});
            }
            filters.entry(k.into()).or_default().push(v.clone());
        }
        let mut data = json!(filters);
        nested.apply(&mut data, &mut conditions);
        data["query"] = json!(arg("query"));
        let total = matches!(area, "unsorted" | "history") || arg("with_total") == "1";
        let count = if total {
            "count(*) OVER()"
        } else {
            "0::bigint"
        };
        let predicate = conditions.join(" AND ");
        if aggregate {
            let sql = super::aggregate::grouped_sql(area, source, &predicate, args)?;
            let raw: String = query_scalar(&sql)
                .bind(data.to_string())
                .bind(exact)
                .bind(limit)
                .bind(offset)
                .bind(entity)
                .bind(parent)
                .fetch_one(&mut *self.tx)
                .await?;
            let mut result: Value = serde_json::from_str(&raw)?;
            result["_page"] = json!(page);
            return Ok((200, result));
        }
        let sql=format!("WITH args AS (SELECT $1::text,$5::text,$6::bigint)
 SELECT to_jsonb(t)::text FROM (SELECT x.*,{extra},{count} full_count FROM ({source}) x WHERE {predicate} ORDER BY {order} LIMIT $3 OFFSET $4) t");
        let raw: Vec<String> = query_scalar(&sql)
            .bind(data.to_string())
            .bind(exact)
            .bind(limit + 1)
            .bind(offset)
            .bind(entity)
            .bind(parent)
            .fetch_all(&mut *self.tx)
            .await?;
        if raw.is_empty() {
            return if exact.is_some() {
                Err(MISSING.into())
            } else {
                Ok((204, Value::Null))
            };
        }
        let more = raw.len() > limit as usize;
        let mut rows = Vec::new();
        let mut n = Value::Null;
        for text in raw.into_iter().take(limit as usize) {
            let row: Value = serde_json::from_str(&text)?;
            n = row["full_count"].clone();
            rows.push(present(area, &row, &with))
        }
        if area == "leads" && with.contains(&"stage_times") {
            let settings = self.report_options().await?;
            let mut positions = std::collections::BTreeMap::new();
            for (i, row) in rows.iter_mut().enumerate() {
                positions.insert(row["id"].as_i64().ok_or(BAD)?, i);
                row["_embedded"]["stage_times"] = json!([]);
                row["_embedded"]["stage_path"] = json!([]);
            }
            let visits: Vec<(i64, String)> = query_as(include_str!("lead_path.sql"))
                .bind(positions.keys().copied().collect::<Vec<_>>())
                .bind(settings.to_string())
                .fetch_all(&mut *self.tx)
                .await?;
            let mut seen = std::collections::BTreeMap::new();
            for (lead, raw) in visits {
                let step: Value = serde_json::from_str(&raw)?;
                let status = step["status_id"].as_i64().ok_or(BAD)?;
                let embedded = &mut rows[positions[&lead]]["_embedded"];
                let totals = embedded["stage_times"].as_array_mut().ok_or(BAD)?;
                let index=*seen.entry((lead,status)).or_insert_with(||{
                    totals.push(json!({"status_id":status,"pipeline_id":step["pipeline_id"],"name":step["name"],"first_entered_at":step["entered_at"],"seconds":0,"business_seconds":0,"visits":0}));
                    totals.len()-1
                });
                let total = &mut totals[index];
                for key in ["seconds", "business_seconds", "visits"] {
                    let n = if key == "visits" {
                        1
                    } else {
                        step[key].as_i64().ok_or(BAD)?
                    };
                    total[key] = json!(total[key].as_i64().ok_or(BAD)? + n);
                }
                embedded["stage_path"].as_array_mut().ok_or(BAD)?.push(step);
            }
        }
        if exact.is_some() {
            return Ok((200, rows.remove(0)));
        }
        let link = |p: i64| {
            let mut s = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in args {
                if k != "page" && k != "limit" {
                    s.append_pair(k, v);
                }
            }
            s.append_pair("page", &p.to_string())
                .append_pair("limit", &limit.to_string());
            json!({"href":format!("/api/v4/{}?{}",path.join("/"),s.finish())})
        };
        let mut out = json!({"_page":page,"_links":{"self":link(page)},"_embedded":{(area):rows}});
        if total {
            out["_total_items"] = n
        }
        if more {
            out["_links"]["next"] = link(page + 1)
        }
        if page > 1 {
            out["_links"]["prev"] = link(page - 1)
        }
        Ok((200, out))
    }
}
