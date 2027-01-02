// CRM 67 — изменённая версия today CRM, 2027-01-02.
//! Convert the common amoCRM / Bitrix24 export format into a credential-free import plan.
use super::{
    error::{Error, Result},
    js,
};
use crm_core::{
    import_input::sheet::{cut, lower},
    migration_csv::*,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn text(v: &Value) -> String {
    if v.is_string() || v.is_number() {
        js::string(v).replace('\0', "").trim().to_owned()
    } else {
        String::new()
    }
}
fn id(v: &Value) -> Option<String> {
    Some(text(v)).filter(|s| !s.is_empty() && s != "0")
}
fn owner(v: &Value) -> Option<String> {
    id(&v["responsible_user_id"])
}
fn link(v: &Value, k: &str) -> Option<String> {
    let rows = list(&v["_embedded"][k]);
    rows.iter()
        .find(|r| r["is_main"] == true)
        .or(rows.first())
        .and_then(|r| id(&r["id"]))
}
fn time(v: &Value) -> Option<i64> {
    text(v)
        .parse()
        .ok()
        .filter(|n| (1..=253402300799).contains(n))
}
fn contact_fields(v: &Value, code: &str) -> Vec<(String, bool)> {
    list(&v["custom_fields_values"])
        .iter()
        .filter(|f| f["field_code"] == code)
        .flat_map(|f| list(&f["values"]))
        .filter_map(|r| Some((id(&r["value"])?, r["enum_code"] == "MOB")))
        .collect()
}
fn field(v: &Value, code: &str) -> String {
    contact_fields(v, code)
        .into_iter()
        .map(|x| x.0)
        .next()
        .unwrap_or_default()
}
fn mails(v: &Value) -> Vec<String> {
    contact_fields(v, "EMAIL")
        .into_iter()
        .map(|x| x.0)
        .collect()
}
fn index(v: &Value) -> BTreeMap<String, &Value> {
    list(v)
        .iter()
        .filter_map(|r| Some((id(&r["id"])?, r)))
        .collect()
}
fn required(v: &Value) -> Result<String> {
    id(v).ok_or_else(|| Error::source("В выгрузке пропущен номер записи"))
}

fn fields(data: &Value) -> Vec<RemoteField> {
    let mut out = vec![];
    for (collection, kind) in [
        ("leads", "deal"),
        ("contacts", "contact"),
        ("companies", "company"),
    ] {
        let mut defs = BTreeMap::new();
        for f in list(&data["custom_fields"][collection]) {
            if f["type"] == "tracking_data"
                || matches!(
                    (kind, f["code"].as_str()),
                    ("contact", Some("PHONE" | "EMAIL" | "POSITION"))
                        | ("company", Some("PHONE" | "EMAIL" | "WEB" | "ADDRESS"))
                )
            {
                continue;
            }
            let Some(source) = id(&f["id"]) else { continue };
            let name = cut(&text(&f["name"]), 120);
            if name.is_empty() {
                continue;
            }
            let ty = text(&f["type"]);
            let options = if ty == "checkbox" {
                vec!["да".to_owned(), "нет".to_owned()]
            } else {
                list(&f["enums"])
                    .iter()
                    .map(|e| text(&e["value"]))
                    .filter(|v| !v.is_empty())
                    .collect()
            };
            let target = match ty.as_str() {
                "numeric" => "number",
                "date" | "birthday" | "date_time" => "date",
                "url" => "url",
                "select" | "radiobutton" | "checkbox" if !options.is_empty() => "select",
                _ => "text",
            };
            defs.insert(
                source.clone(),
                (
                    ty,
                    RemoteField {
                        source,
                        name,
                        kind: kind.into(),
                        ty: target.into(),
                        options,
                        values: Default::default(),
                    },
                ),
            );
        }
        for row in list(&data[collection]) {
            let Some(record) = id(&row["id"]) else {
                continue;
            };
            for f in list(&row["custom_fields_values"]) {
                let Some((ty, def)) = defs.get_mut(&text(&f["field_id"])) else {
                    continue;
                };
                let mut parts = list(&f["values"])
                    .iter()
                    .map(|x| &x["value"])
                    .filter(|v| !v.is_null() && **v != "");
                let Some(one) = parts.next() else { continue };
                let value = if ty == "checkbox" {
                    if *one == true || *one == 1 || *one == "1" || *one == "true" {
                        "да".to_owned()
                    } else {
                        "нет".to_owned()
                    }
                } else if def.ty == "date" {
                    let raw = text(one);
                    raw.parse::<i64>()
                        .ok()
                        .and_then(|n| chrono::DateTime::from_timestamp(n.checked_add(10800)?, 0))
                        .map_or_else(|| cut(&raw, 10), |at| at.format("%Y-%m-%d").to_string())
                } else {
                    std::iter::once(one)
                        .chain(parts)
                        .map(|v| js::string(v).trim().replace('\0', ""))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                if !value.is_empty() {
                    def.values.insert(record.clone(), value);
                }
            }
        }
        out.extend(
            defs.into_values()
                .map(|(_, def)| def)
                .filter(|f| !f.values.is_empty()),
        );
    }
    out
}

fn history(
    raw: Vec<crm_core::migration_events::Event>,
    stages: &BTreeMap<String, String>,
    deal: &Value,
    current: &str,
) -> Vec<RemoteStep> {
    let mut out: Vec<RemoteStep> = vec![];
    let local = |(here, id): &(bool, Option<String>)| {
        id.as_ref()
            .filter(|_| *here)
            .and_then(|k| stages.get(k))
            .cloned()
    };
    for event in crm_core::migration_events::ordered(raw) {
        let Some(to) = local(&event.after) else {
            continue;
        };
        if event.added && !out.is_empty() {
            continue;
        }
        if out.is_empty()
            && !event.added
            && let Some(from) = local(&event.before)
        {
            out.push(RemoteStep {
                stage: from,
                at: time(&deal["created_at"]),
                by: None,
            });
        }
        if out.last().is_none_or(|s| s.stage != to) {
            out.push(RemoteStep {
                stage: to,
                at: time(&event.time),
                by: id(&event.by),
            });
        }
    }
    if out.last().is_some_and(|s| s.stage != current) {
        out.push(RemoteStep {
            stage: current.to_owned(),
            at: time(&deal["updated_at"]),
            by: None,
        });
    }
    out
}

fn contact_card(id: String, v: &Value) -> ContactCard {
    ContactCard {
        id,
        name: text(&v["name"]),
        owner: owner(v),
        phones: contact_fields(v, "PHONE"),
        emails: mails(v),
        position: field(v, "POSITION"),
        company: link(v, "companies"),
    }
}
fn company_card(id: String, v: &Value) -> CompanyCard {
    CompanyCard {
        id,
        name: text(&v["name"]),
        owner: owner(v),
        phones: contact_fields(v, "PHONE"),
        emails: mails(v),
        website: field(v, "WEB"),
        address: field(v, "ADDRESS"),
    }
}
fn task_types(data: &Value) -> BTreeMap<String, String> {
    list(&data["account"]["task_types"])
        .iter()
        .map(|t| (text(&t["id"]), cut(&text(&t["name"]), 120)))
        .collect()
}
fn task(t: &Value, types: &BTreeMap<String, String>) -> Result<RemoteTask> {
    let created = time(&t["created_at"]);
    Ok(RemoteTask {
        by: id(&t["created_by"]),
        task_type: types
            .get(&text(&t["task_type_id"]))
            .cloned()
            .unwrap_or_default(),
        minutes: (js::number(&t["duration"]) / 60.0)
            .floor()
            .clamp(0.0, i32::MAX as f64) as i64,
        id: required(&t["id"])?,
        text: cut(&text(&t["text"]), 500),
        owner: owner(t),
        created,
        due: time(&t["complete_till"]),
        completed: if t["is_completed"] == true {
            time(&t["updated_at"]).or(created).or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs() as i64)
            })
        } else {
            None
        },
        result: cut(&text(&t["result"]["text"]), 2000),
    })
}
pub fn activity(data: &Value) -> Result<BTreeMap<String, CardActivity>> {
    let mut out = BTreeMap::new();
    let types = task_types(data);
    for (kind, company) in [("contacts", false), ("companies", true)] {
        for n in list(&data["notes"][kind]) {
            let body = cut(&text(&n["params"]["text"]), 10000);
            if body.is_empty() || n["note_type"] == "attachment" {
                continue;
            }
            let key = format!("{kind}:note:{}", required(&n["id"])?);
            out.insert(
                key,
                CardActivity {
                    company,
                    target: required(&n["entity_id"])?,
                    event: CardEvent::Note {
                        body,
                        by: id(&n["created_by"]),
                        created: time(&n["created_at"]),
                    },
                },
            );
        }
        for t in list(&data["tasks"])
            .iter()
            .filter(|v| v["entity_type"] == kind)
        {
            let tsk = task(t, &types)?;
            let key = format!("{kind}:task:{}", tsk.id);
            out.insert(
                key,
                CardActivity {
                    company,
                    target: required(&t["entity_id"])?,
                    event: CardEvent::Task(tsk),
                },
            );
        }
    }
    Ok(out)
}

pub fn directory(data: &Value) -> DirectoryRows {
    DirectoryRows {
        contacts: index(&data["contacts"])
            .into_iter()
            .map(|(id, v)| contact_card(id, v))
            .collect(),
        companies: index(&data["companies"])
            .into_iter()
            .map(|(id, v)| company_card(id, v))
            .collect(),
        fields: fields(data),
    }
}

pub fn pipeline(
    origin: &str,
    source_id: usize,
    data: &Value,
    seen: &mut BTreeSet<String>,
) -> Result<PipelineRows> {
    let p = &data["pipeline"];
    let mut pipe = PipelineRows {
        source_id,
        fields: fields(data),
        key: format!("{origin}/pipeline/{source_id}"),
        name: cut(&text(&p["name"]), 100),
        stages: Default::default(),
        deals: vec![],
    };
    let mut stages = BTreeMap::new();
    for s in list(&p["_embedded"]["statuses"]) {
        let sid = required(&s["id"])?;
        let name = cut(&text(&s["name"]), 100);
        let k = match s["kind"].as_str() {
            Some("won") => "успешно реализовано".into(),
            Some("lost") => "закрыто и не реализовано".into(),
            _ if sid == "142" && s["kind"].is_null() => "успешно реализовано".into(),
            _ if sid == "143" && s["kind"].is_null() => "закрыто и не реализовано".into(),
            _ => lower(&name),
        };
        pipe.stages.insert(k.clone(), name);
        stages.insert(sid, k);
    }
    let mut events: BTreeMap<String, Vec<crm_core::migration_events::Event>> = BTreeMap::new();
    for e in list(&data["events"]) {
        let Some(deal) = id(&e["entity_id"]) else {
            continue;
        };
        let status = |k: &str| {
            let row = &e[k][0]["lead_status"];
            (row["pipeline_id"] == source_id, id(&row["id"]))
        };
        events
            .entry(deal)
            .or_default()
            .push(crm_core::migration_events::Event {
                added: e["type"] == "lead_added",
                at: js::number(&e["created_at"]),
                time: e["created_at"].clone(),
                by: e["created_by"].clone(),
                before: status("value_before"),
                after: status("value_after"),
            });
    }
    let people = index(&data["contacts"]);
    let firms = index(&data["companies"]);
    let mut notes: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut metadata: BTreeMap<String, BTreeMap<String, RemoteNote>> = BTreeMap::new();
    for n in list(&data["notes"]["leads"]) {
        if n["note_type"] == "attachment" {
            continue;
        }
        let p = &n["params"];
        let meta = RemoteNote {
            by: id(&n["created_by"]),
            at: time(&n["created_at"]),
            kind: text(&n["note_type"]),
            duration: text(&p["duration"]).parse().ok().filter(|v| *v >= 0),
            subject: cut(&text(&p["subject"]), 500),
        };
        let mut body = text(&p["text"]);
        if body.is_empty() {
            body = match meta.communication() {
                Some(("call", _)) => format!("Звонок, {} с", meta.duration.unwrap_or_default()),
                Some(("email", _)) => meta.subject.clone(),
                _ => text(&p["service"]),
            };
        }
        if body.is_empty() {
            continue;
        }
        let deal = required(&n["entity_id"])?;
        let key = required(&n["id"])?;
        let limit = if meta.communication().is_some() {
            10000
        } else {
            50000
        };
        if metadata
            .entry(deal.clone())
            .or_default()
            .insert(key.clone(), meta)
            .is_none()
        {
            notes
                .entry(deal)
                .or_default()
                .push((key, cut(&body, limit)));
        }
    }
    let types = task_types(data);
    let mut tasks: BTreeMap<String, Vec<RemoteTask>> = BTreeMap::new();
    for t in list(&data["tasks"])
        .iter()
        .filter(|v| v["entity_type"] == "leads")
    {
        tasks
            .entry(required(&t["entity_id"])?)
            .or_default()
            .push(task(t, &types)?);
    }
    for d in list(&data["leads"]) {
        let key = required(&d["id"])?;
        if !seen.insert(key.clone()) {
            continue;
        }
        let mut linked = BTreeSet::new();
        let mut cards = link(d, "contacts")
            .into_iter()
            .chain(
                list(&d["_embedded"]["contacts"])
                    .iter()
                    .filter_map(|r| id(&r["id"])),
            )
            .filter(|key| linked.insert(key.clone()))
            .filter_map(|id| Some((id.clone(), *people.get(&id)?)))
            .map(|(id, v)| contact_card(id, v));
        let contact = cards.next();
        let contacts: Vec<_> = cards.collect();
        let company = link(d, "companies");
        let mut companies = vec![];
        for key in company
            .iter()
            .chain(
                contact
                    .iter()
                    .chain(&contacts)
                    .filter_map(|p| p.company.as_ref()),
            )
            .collect::<BTreeSet<_>>()
        {
            if let Some(v) = firms.get(key) {
                companies.push(company_card(key.clone(), v));
            }
        }
        let stage = stages
            .get(&required(&d["status_id"])?)
            .ok_or_else(|| Error::source("Нет этапа для сделки"))?
            .clone();
        let mut messages = notes.remove(&key).unwrap_or_default();
        let extra_fields = list(&d["custom_fields_values"])
            .iter()
            .filter(|v| {
                !pipe
                    .fields
                    .iter()
                    .any(|f| f.kind == "deal" && f.source == text(&v["field_id"]))
            })
            .filter_map(|f| {
                let values = list(&f["values"])
                    .iter()
                    .filter_map(|v| id(&v["value"]))
                    .collect::<Vec<_>>()
                    .join(", ");
                (!values.is_empty()).then(|| format!("{}: {values}", text(&f["field_name"])))
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !extra_fields.is_empty() {
            messages.push((
                note_id(&json!([origin, key, "extra"])),
                cut(&extra_fields, 50000),
            ))
        }
        pipe.deals.push(DealRow {
            id: key.clone(),
            name: cut(&text(&d["name"]), 255),
            price: js::number(&d["price"]).trunc() as i64,
            stage: Some(stage.clone()),
            owner: owner(d),
            created: time(&d["created_at"]),
            updated: time(&d["updated_at"]),
            tags: list(&d["_embedded"]["tags"])
                .iter()
                .map(|t| text(&t["name"]))
                .collect(),
            contact,
            company,
            companies,
            notes: messages,
            extra: Some(Box::new(RemoteDeal {
                contacts,
                note_meta: metadata.remove(&key).unwrap_or_default(),
                history: history(events.remove(&key).unwrap_or_default(), &stages, d, &stage),
                description: text(&d["description"]),
                source: text(&d["source"]),
                tasks: tasks.remove(&key).unwrap_or_default(),
            })),
        });
    }
    Ok(pipe)
}

#[test]
fn portal_pipeline_roundtrip() {
    let mut seen = BTreeSet::new();
    for (host, deal, won) in [
        ("https://a.amocrm.ru", json!(19), json!(142)),
        (
            "https://b.bitrix24.ru",
            json!("b.bitrix24.ru:deal:19"),
            json!("C7:WON"),
        ),
    ] {
        let raw = json!({"pipeline":{"name":"Pipeline","_embedded":{"statuses":[{"id":won,"name":"Выиграно","kind":if won.is_string(){json!("won")}else{Value::Null}}]}},
 "leads":[{"id":deal,"name":"Order","price":"14.50","status_id":won,"responsible_user_id":52,"_embedded":{"contacts":[{"id":41},{"id":42,"is_main":true}],"companies":[{"id":12}]}}],
 "contacts":[{"id":42,"name":"Alex","custom_fields_values":[{"field_code":"PHONE","values":[{"value":"+79000000000","enum_code":"MOB"}]}]}],
 "companies":[{"id":12,"name":"Test"}],
 "notes":{"leads":[{"entity_id":deal,"id":18,"params":{"text":"Hello"}}]},
 "tasks":[{"entity_type":"leads","entity_id":deal,"id":11,"text":"Call","created_at":12345,"is_completed":true}]});
        let p = pipeline(host, 73, &raw, &mut seen).unwrap();
        let p: PipelineRows = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        let d = &p.deals[0];
        assert_eq!(p.source_id, 73);
        assert!(
            stages(&p)
                .iter()
                .any(|s| s["id"] == d.stage.as_deref().unwrap() && s["kind"] == "won")
        );
        assert_eq!(
            d.contact.as_ref().unwrap().phones[0],
            ("+79000000000".into(), true)
        );
        assert_eq!(d.companies[0].name, "Test");
        assert_eq!(d.notes[0].1, "Hello");
        assert_eq!(d.extra.as_ref().unwrap().tasks[0].completed, Some(12345));
        assert!(
            pipeline(host, 73, &raw, &mut seen)
                .unwrap()
                .deals
                .is_empty()
        );
    }
}
