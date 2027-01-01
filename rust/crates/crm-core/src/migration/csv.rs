// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub use crate::migration_csv::*;
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use std::{
    fs::{self, DirBuilder, OpenOptions, Permissions},
    io::{self, BufWriter, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use std::collections::HashSet;
fn fields(parts: [(&str, Vec<Value>); 4]) -> Vec<Value> {
    parts
        .into_iter()
        .filter(|(_, values)| !values.is_empty())
        .map(|(code, values)| json!({"field_code": code, "values": values}))
        .collect()
}
fn plain(value: &str) -> Vec<Value> {
    if value.is_empty() {
        vec![]
    } else {
        vec![json!({"value": value})]
    }
}

fn company_json(c: &CompanyCard, created: Option<i64>) -> Value {
    let values = |v: &str| json!({"value": v});
    json!({
        "id": c.id,
        "name": c.name,
        "responsible_user_id": c.owner,
        "created_at": created,
        "custom_fields_values": fields([
            ("PHONE", c.phones.iter().map(|(p, _)| values(p)).collect()),
            ("EMAIL", c.emails.iter().map(|e| values(e)).collect()),
            ("WEB", plain(&c.website)),
            ("ADDRESS", plain(&c.address)),
        ]),
    })
}

fn contact_json(c: &ContactCard, created: Option<i64>) -> Value {
    let phone = |(value, mobile): &(String, bool)| {
        // Отмеченному мобильным достаётся поле «Мобильный».
        json!({"value": value, "enum_code": if *mobile { "MOB" } else { "WORK" }})
    };
    json!({
        "id": c.id,
        "name": c.name,
        "responsible_user_id": c.owner,
        "created_at": created,
        "custom_fields_values": fields([
            ("PHONE", c.phones.iter().map(phone).collect()),
            ("EMAIL", c.emails.iter().map(|e| json!({"value": e})).collect()),
            ("POSITION", plain(&c.position)),
            ("", vec![]),
        ]),
        "_embedded": {"companies": links(c.company.as_deref())},
    })
}

fn links(id: Option<&str>) -> Vec<Value> {
    id.map(|id| json!({"id": id})).into_iter().collect()
}

fn deal_json(d: &DealRow) -> Value {
    let contact = d.contact.as_ref();
    json!({
        "id": d.id,
        "name": d.name,
        "price": d.price,
        "status_id": d.stage,
        "responsible_user_id": d.owner,
        "created_at": d.created,
        "updated_at": d.updated,
        "custom_fields_values": [],
        "_embedded": {
            "tags": d.tags.iter().map(|t| json!({"name": t})).collect::<Vec<_>>(),
            "contacts": contact.map(|c| json!({"id": c.id, "is_main": true})).into_iter().collect::<Vec<_>>(),
            "companies": links(d.company.as_deref()),
        },
    })
}

// Файл с персональными данными: права 600, на место встаёт целиком.
fn write(
    dir: &Path,
    name: &str,
    fill: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let file = dir.join(format!("{name}.json"));
    let tmp = dir.join(format!("{name}.json.tmp"));
    let mut out = BufWriter::new(
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?,
    );
    fill(&mut out)?;
    out.into_inner()?;
    fs::rename(tmp, file)
}
fn write_json(dir: &Path, name: &str, value: &Value) -> io::Result<()> {
    write(dir, name, |out| out.write_all(&crate::json_bytes(value)))
}
fn write_list(dir: &Path, name: &str, items: impl Iterator<Item = Value>) -> io::Result<usize> {
    let mut count = 0;
    write(dir, name, |out| {
        out.write_all(b"[")?;
        for item in items {
            if count > 0 {
                out.write_all(b",")?;
            }
            out.write_all(&crate::json_bytes(item))?;
            count += 1;
        }
        out.write_all(b"]")
    })?;
    Ok(count)
}

fn write_pipeline(model: &Model, id: i64, dir: &Path) -> Result<Value, Fail> {
    let pipe = usize::try_from(id - 1)
        .ok()
        .and_then(|i| model.pipelines.get(i));
    let Some(pipe) = pipe else {
        return human(format!("Воронки #{id} нет в файле"));
    };
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir.join("files"))?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))?;

    let deals = &pipe.deals;
    let mut owners = HashSet::new();
    let leads = write_list(
        dir,
        "leads",
        deals.iter().map(|d| {
            owners.extend(&d.owner);
            deal_json(d)
        }),
    )?;
    // Контакт и компания нескольких сделок — одна запись, первая встреченная.
    let mut seen = HashSet::new();
    let contacts = deals
        .iter()
        .filter_map(|d| Some((d.contact.as_ref()?, d.created)))
        .filter(|(c, _)| seen.insert(&c.id));
    let contacts = write_list(
        dir,
        "contacts",
        contacts.map(|(c, created)| {
            owners.extend(&c.owner);
            contact_json(c, created)
        }),
    )?;
    let mut seen = HashSet::new();
    let companies = deals
        .iter()
        .flat_map(|d| d.companies.iter().map(|c| (c, d.created)))
        .filter(|(c, _)| seen.insert(&c.id));
    let companies = write_list(
        dir,
        "companies",
        companies.map(|(c, created)| {
            owners.extend(&c.owner);
            company_json(c, created)
        }),
    )?;
    let mut notes = 0;
    write(dir, "notes", |out| {
        out.write_all(br#"{"leads":["#)?;
        for (d, (id, text)) in deals
            .iter()
            .flat_map(|d| d.notes.iter().map(move |n| (d, n)))
        {
            if notes > 0 {
                out.write_all(b",")?;
            }
            notes += 1;
            out.write_all(&crate::json_bytes(json!({
                "id": id,
                "entity_id": d.id,
                "note_type": "common",
                "created_at": d.created,
                "created_by": null,
                "params": {"text": text},
            })))?;
        }
        out.write_all(br#"],"contacts":[],"companies":[]}"#)
    })?;
    write_json(
        dir,
        "account",
        &json!({"task_types": [], "drive_url": null}),
    )?;
    write_list(
        dir,
        "users",
        model
            .users
            .iter()
            .filter(|u| owners.contains(&u.id))
            .map(user_json),
    )?;
    let none = json!({"leads": [], "contacts": [], "companies": []});
    write_json(dir, "custom_fields", &none)?;
    write_json(
        dir,
        "pipeline",
        &json!({
            "id": format!("{ACCOUNT_PREFIX}{}", pipe.key),
            "name": pipe.name,
            "_embedded": {"statuses": stages(pipe)},
        }),
    )?;
    for name in ["tasks", "events", "files_failed", "files_retry"] {
        write_json(dir, name, &json!([]))?;
    }
    let summary = json!({
        "pipeline_id": id,
        "source": "amo_csv",
        "exported_at": super::now("%Y-%m-%dT%H:%M:%S"),
        "leads": leads,
        "contacts": contacts,
        "companies": companies,
        "notes": {"leads": notes, "contacts": 0, "companies": 0},
        "tasks": 0,
        "events": 0,
        "files": 0,
        "files_failed": 0,
        "files_retry": 0,
        "files_soft": 0,
        "files_version": FILES_VERSION,
        "custom_fields": {"leads": 0, "contacts": 0, "companies": 0},
    });
    write_json(dir, "summary", &summary)?;
    Ok(summary)
}

#[derive(Deserialize, Serialize)]
pub struct CsvJob {
    pub file: PathBuf,
    pub name: String,
    // Нет воронок — нужен только обзор файла.
    pub pipelines: Vec<super::PlanPipeline>,
}

/// Файл → обзор для экрана и папки выбранных воронок с их итогами.
pub fn run(job: &CsvJob) -> Result<Value, Fail> {
    if fs::metadata(&job.file)?.len() > MAX_BYTES {
        return human(TOO_BIG);
    }
    let bytes = fs::read(&job.file)?;
    let model = read(&decode(&bytes))?;
    let mut summaries = serde_json::Map::new();
    for p in &job.pipelines {
        summaries.insert(p.id.to_string(), write_pipeline(&model, p.id, &p.dir)?);
    }
    Ok(json!({"overview": overview(&model, &job.name), "summaries": summaries}))
}

