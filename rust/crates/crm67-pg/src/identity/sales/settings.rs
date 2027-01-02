// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use crm_core::sales_values as values;
use crm_core::sales_values::{NEW_STAGES, field_options};

fn title(b: &Value) -> Result<&str> {
    b["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| (1..=120).contains(&s.encode_utf16().count()))
        .ok_or_else(|| "Укажите название".into())
}
impl Accounts {
    pub async fn update_settings(&self, h: &HeaderMap, b: &Value) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_MAINTENANCE]).with_handler(());
        let mut r = self
            .request(h, &Method::PATCH, "/api/settings", "local", &route)
            .await?;
        for (key, v) in b.as_object().ok_or("Проверьте настройки")? {
            let value = v.as_str().unwrap_or("").trim();
            match (key.as_str(), value) {
                ("name", _) => {
                    title(b)?;
                }
                ("currency", "RUB" | "USD" | "EUR" | "RSD") | ("lang", "ru" | "en" | "sr") => {}
                _ => return Err("Проверьте настройки".into()),
            }
            query("INSERT INTO app_settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value").bind(key).bind(value).execute(&mut *r.tx).await?;
        }
        let result = r.preferences("settings").await?;
        r.tx.commit().await?;
        Ok(result)
    }

    pub async fn configure(
        &self,
        h: &HeaderMap,
        area: &str,
        id: Option<i64>,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_PIPELINES]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/pipelines", "local", &route)
            .await?;
        if r.user().is_none_or(|u| u.pipeline_ids.is_some()) {
            return Err("Нет прав".into());
        }
        let actor = r.user().ok_or("Нет прав")?.id;
        let db = &mut *r.tx;
        if area == "custom-fields" {
            query("LOCK TABLE custom_fields IN SHARE ROW EXCLUSIVE MODE")
                .execute(&mut *db)
                .await?;
        }
        if matches!(
            area,
            "pipelines" | "drop-pipeline" | "pipeline-groups" | "drop-group" | "pipeline-order"
        ) {
            query("LOCK TABLE pipelines,pipeline_groups IN SHARE ROW EXCLUSIVE MODE")
                .execute(&mut *db)
                .await?;
        }
        let result = match (area, id) {
            ("pipeline-groups", None) => {
                let name = title(b)?;
                let id:i64=query_scalar("INSERT INTO pipeline_groups(name,sort_order) SELECT $1,greatest(coalesce(max(sort_order),0),coalesce((SELECT max(sort_order) FROM pipelines),0))+1 FROM pipeline_groups RETURNING id").bind(name).fetch_one(&mut *db).await?;
                json!({"id":id,"name":name})
            }
            ("pipeline-groups", Some(n)) => {
                let name = title(b)?;
                if query("UPDATE pipeline_groups SET name=$1 WHERE id=$2")
                    .bind(name)
                    .bind(n)
                    .execute(&mut *db)
                    .await?
                    .rows_affected()
                    != 1
                {
                    return Err("Запись не найдена".into());
                }
                json!({"id":n,"name":name})
            }
            ("drop-pipeline", Some(n)) => {
                // Serialize deletions so concurrent requests cannot remove the last pipeline.
                let ids: Vec<i64> = query_scalar("SELECT id FROM pipelines ORDER BY id FOR UPDATE")
                    .fetch_all(&mut *db)
                    .await?;
                if !ids.contains(&n) {
                    return Err("Запись не найдена".into());
                }
                query("SELECT id FROM stages WHERE pipeline_id=$1 ORDER BY id FOR UPDATE")
                    .bind(n)
                    .fetch_all(&mut *db)
                    .await?;
                let conflict: Option<String> = query_scalar("SELECT CASE
                    WHEN EXISTS(SELECT FROM deals d JOIN stages s ON s.id=d.stage_id WHERE s.pipeline_id=$1) THEN 'В воронке есть сделки'
                    WHEN EXISTS(SELECT FROM inbox_leads WHERE pipeline_id=$1) THEN 'В воронке есть неразобранные заявки'
                    WHEN EXISTS(SELECT FROM lead_forms WHERE pipeline_id=$1) THEN 'К воронке привязаны формы заявок'
                    WHEN EXISTS(SELECT FROM chat_rooms WHERE pipeline_id=$1) THEN 'К воронке привязаны переписки'
                    END").bind(n).fetch_one(&mut *db).await?;
                if let Some(message) = conflict {
                    return Err(message.into());
                }
                if ids.len() <= 1 {
                    return Err("Последнюю воронку удалить нельзя".into());
                }
                query("DELETE FROM pipelines WHERE id=$1")
                    .bind(n)
                    .execute(&mut *db)
                    .await?;
                json!({"ok":true})
            }
            ("drop-group", Some(n)) => {
                if query("DELETE FROM pipeline_groups WHERE id=$1")
                    .bind(n)
                    .execute(&mut *db)
                    .await?
                    .rows_affected()
                    != 1
                {
                    return Err("Запись не найдена".into());
                }
                json!({"ok":true})
            }
            ("pipeline-order", None) => menu_order(db, &b["items"]).await?,
            ("card-layout" | "deal-field-order" | "deal-fields-shown", _) => {
                layout(db, area, id, b).await?
            }
            ("pipelines", None) => {
                let name = title(b)?;
                let n:i64=query_scalar("INSERT INTO pipelines(name,sort_order) SELECT $1,coalesce(max(sort_order),-1)+1 FROM pipelines RETURNING id")
                    .bind(name).fetch_one(&mut *db).await?;
                for (i, (stage, color, kind)) in NEW_STAGES.iter().enumerate() {
                    query("INSERT INTO stages(pipeline_id,name,color,kind,sort_order) VALUES($1,$2,$3,$4,$5)").bind(n).bind(stage).bind(color).bind(kind).bind(i as i64).execute(&mut *db).await?;
                }
                json!({"id":n,"name":name})
            }
            ("pipelines", Some(n)) => {
                let name = b.get("name").map(|_| title(b)).transpose()?;
                let archived = b
                    .get("archived")
                    .map(|v| v.as_bool().ok_or("Проверьте архив"))
                    .transpose()?;
                if name.is_none() && archived.is_none() {
                    return Err("Проверьте воронку".into());
                }
                let raw:String=query_scalar("UPDATE pipelines p SET name=coalesce($1,name),archived_at=CASE WHEN $2::boolean IS NULL THEN archived_at WHEN $2 THEN now() ELSE NULL END WHERE id=$3 RETURNING to_jsonb(p)::text")
                    .bind(name).bind(archived).bind(n).fetch_optional(&mut *db).await?.ok_or("Запись не найдена")?;
                if let Some(archive) = archived {
                    if !archive {
                        query("UPDATE pipelines SET sort_order=1000000000 WHERE id=$1")
                            .bind(n)
                            .execute(&mut *db)
                            .await?;
                    }
                    renumber(db).await?;
                    let updated: String =
                        query_scalar("SELECT to_jsonb(p)::text FROM pipelines p WHERE id=$1")
                            .bind(n)
                            .fetch_one(&mut *db)
                            .await?;
                    serde_json::from_str(&updated)?
                } else {
                    serde_json::from_str(&raw)?
                }
            }
            ("stages", Some(n)) => {
                let name = title(b)?;
                let color = b["color"].as_str().unwrap_or("#cbd9ee");
                if !valid_color(color) {
                    return Err("Проверьте цвет".into());
                }
                if query("UPDATE stages SET name=$1,color=$2 WHERE id=$3")
                    .bind(name)
                    .bind(color)
                    .bind(n)
                    .execute(&mut *db)
                    .await?
                    .rows_affected()
                    != 1
                {
                    return Err("Запись не найдена".into());
                }
                json!({"id":n})
            }
            ("stages", None) | ("stage-order", Some(_)) => {
                let pipe = id
                    .or_else(|| b["pipeline_id"].as_i64())
                    .ok_or("Проверьте воронку")?;
                query_scalar::<_, i64>("SELECT id FROM pipelines WHERE id=$1 FOR UPDATE")
                    .bind(pipe)
                    .fetch_optional(&mut *db)
                    .await?
                    .ok_or("Запись не найдена")?;
                let mut ids:Vec<i64>=query_scalar("SELECT id FROM stages WHERE pipeline_id=$1 AND kind='active' ORDER BY sort_order,id FOR UPDATE")
                    .bind(pipe).fetch_all(&mut *db).await?;
                let result = if area == "stages" {
                    let color = b["color"].as_str().unwrap_or("#cbd9ee");
                    if !valid_color(color) {
                        return Err("Проверьте цвет".into());
                    }
                    let pos = b
                        .get("position")
                        .map(|v| v.as_u64().ok_or("Проверьте позицию"))
                        .transpose()?
                        .unwrap_or(ids.len() as u64);
                    if pos > ids.len() as u64 {
                        return Err("Проверьте позицию".into());
                    }
                    let n: i64 = query_scalar(
                        "INSERT INTO stages(pipeline_id,name,color) VALUES($1,$2,$3) RETURNING id",
                    )
                    .bind(pipe)
                    .bind(title(b)?)
                    .bind(color)
                    .fetch_one(&mut *db)
                    .await?;
                    ids.insert(pos as usize, n);
                    json!({"id":n})
                } else {
                    let list: Vec<i64> = serde_json::from_value(b["ids"].clone())
                        .map_err(|_| "Проверьте порядок")?;
                    let mut check = list.clone();
                    check.sort_unstable();
                    ids.sort_unstable();
                    if ids != check {
                        return Err("Проверьте порядок".into());
                    }
                    ids = list;
                    json!({"ok":true})
                };
                query("WITH ordered AS (SELECT id,row_number() OVER(ORDER BY CASE kind WHEN 'active' THEN 0 WHEN 'won' THEN 1 ELSE 2 END,array_position($1::bigint[],id),id)-1 AS pos FROM stages WHERE pipeline_id=$2)
                    UPDATE stages SET sort_order=ordered.pos FROM ordered WHERE stages.id=ordered.id").bind(ids).bind(pipe).execute(&mut *db).await?;
                result
            }
            ("remove-stage", Some(n)) => {
                let pipe:i64=query_scalar("SELECT p.id FROM pipelines p JOIN stages s ON s.pipeline_id=p.id WHERE s.id=$1 FOR UPDATE OF p").bind(n).fetch_optional(&mut *db).await?.ok_or("Запись не найдена")?;
                let stages: Vec<(i64, String, String)> = query_as(
                    "SELECT id,name,kind FROM stages WHERE pipeline_id=$1 ORDER BY id FOR UPDATE",
                )
                .bind(pipe)
                .fetch_all(&mut *db)
                .await?;
                let (_, old, kind) = stages
                    .iter()
                    .find(|s| s.0 == n)
                    .ok_or("Запись не найдена")?;
                if kind != "active" || !stages.iter().any(|s| s.0 != n && s.2 == "active") {
                    return Err("Проверьте этап, в воронке нужен рабочий этап".into());
                }
                let target = b["move_to"]
                    .as_i64()
                    .or_else(|| b["move_to"].as_str()?.parse().ok());
                let moved = if let Some((dest, name, _)) =
                    stages.iter().find(|s| Some(s.0) == target && s.0 != n)
                {
                    query("SELECT set_config('crm67.actor',$1,true)")
                        .bind(actor.to_string())
                        .execute(&mut *db)
                        .await?;
                    query("WITH moved AS (UPDATE deals SET stage_id=$1,updated_at=CURRENT_TIMESTAMP WHERE stage_id=$2 RETURNING id)
                    INSERT INTO activity(deal_id,user_id,event) SELECT id,$3,$4 FROM moved")
                    .bind(dest).bind(n).bind(actor).bind(format!("Этап изменён: {name} · этап «{old}» удалён")).execute(&mut *db).await?.rows_affected()
                } else {
                    if query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM deals WHERE stage_id=$1)")
                        .bind(n)
                        .fetch_one(&mut *db)
                        .await?
                    {
                        return Err("Выберите этап для переноса сделок".into());
                    }
                    0
                };
                query("DELETE FROM stages WHERE id=$1")
                    .bind(n)
                    .execute(&mut *db)
                    .await?;
                json!({"ok":true,"moved":moved})
            }
            ("custom-fields", Some(n)) => {
                let name = title(b)?;
                let (old,kind,ty,stored):(String,String,String,String)=query_as("SELECT name,entity_type,field_type,options_json::text FROM custom_fields WHERE id=$1 FOR UPDATE").bind(n).fetch_optional(&mut *db).await?.ok_or("Запись не найдена")?;
                let options = if ty == "select" && b.get("options").is_some() {
                    let options = field_options(&b["options"]).ok_or("Проверьте варианты")?;
                    let encoded = serde_json::to_string(&options)?;
                    if query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM custom_field_values WHERE field_id=$1 AND value<>'' AND NOT ($2::jsonb ? value))").bind(n).bind(&encoded).fetch_one(&mut *db).await?{
                        return Err("Проверьте варианты, удаляемое значение уже используется".into())
                    }
                    encoded
                } else {
                    stored
                };
                let result:String=query_scalar("UPDATE custom_fields f SET name=$2,options_json=$3::jsonb,api_only=coalesce($4,api_only)
                    WHERE id=$1 AND NOT EXISTS(SELECT FROM custom_fields x WHERE x.id<>$1 AND x.entity_type=f.entity_type AND crm67_lower(x.name)=crm67_lower($2))
                    RETURNING (to_jsonb(f)||jsonb_build_object('options_json',options_json::text))::text")
                    .bind(n).bind(name).bind(options).bind(b["api_only"].as_bool().map(i64::from)).fetch_optional(&mut *db).await?.ok_or("Поле с таким названием уже есть")?;
                if kind != "deal" && values::inn_field(&old) != values::inn_field(name) {
                    rebuild_tax_ids(db, &kind).await?;
                }
                serde_json::from_str(&result)?
            }
            ("custom-fields", None) => {
                let name = title(b)?;
                let kind = b["entity_type"]
                    .as_str()
                    .filter(|t| matches!(*t, "contact" | "company" | "deal"))
                    .ok_or("Проверьте карточку")?;
                let ty = b["field_type"]
                    .as_str()
                    .filter(|t| matches!(*t, "text" | "number" | "date" | "select" | "url"))
                    .ok_or("Проверьте тип")?;
                let options = if ty == "select" {
                    field_options(&b["options"]).ok_or("Проверьте варианты")?
                } else {
                    vec![]
                };
                let n:i64=query_scalar("INSERT INTO custom_fields(name,entity_type,field_type,options_json,api_only,sort_order)
                    SELECT $1,$2,$3,$4::jsonb,$5,coalesce(max(sort_order),-1)+1 FROM custom_fields WHERE entity_type=$2
                    HAVING count(*) FILTER(WHERE crm67_lower(name)=crm67_lower($1))=0 RETURNING id")
                    .bind(name).bind(kind).bind(ty).bind(serde_json::to_string(&options)?).bind(i64::from(b["api_only"]==true))
                    .fetch_optional(&mut *db).await?.ok_or("Проверьте название поля")?;
                json!({"id":n,"name":name,"entity_type":kind,"field_type":ty,"options_json":serde_json::to_string(&options)?})
            }
            _ => return Err("Проверьте настройку".into()),
        };
        r.tx.commit().await?;
        Ok(result)
    }
}
pub(super) fn valid_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|c| c.is_ascii_hexdigit())
}

impl Request {
    pub async fn field_kind(&mut self, id: i64) -> Result<Kind> {
        match query_scalar::<_, String>(
            "SELECT entity_type FROM custom_fields WHERE id=$1 AND api_only=0",
        )
        .bind(id)
        .fetch_optional(&mut *self.tx)
        .await?
        .as_deref()
        {
            Some("deal") => Ok(Kind::Deal),
            Some("contact") => Ok(Kind::Contact),
            Some("company") => Ok(Kind::Company),
            _ => Err("Запись не найдена".into()),
        }
    }
}

async fn renumber(db: &mut sqlx_postgres::PgConnection) -> Result<()> {
    // A group occupies its first member's position, or one slot when empty.
    query("WITH slots AS (
        SELECT g.id gid,p.id pid,g.sort_order top_order,p.sort_order member_order,0 kind
        FROM pipeline_groups g LEFT JOIN pipelines p ON p.group_id=g.id AND p.archived_at IS NULL
        UNION ALL
        SELECT NULL,id,sort_order,sort_order,CASE WHEN archived_at IS NULL THEN 1 ELSE 2 END
        FROM pipelines WHERE group_id IS NULL OR archived_at IS NOT NULL
    ), ranked AS (
        SELECT gid,pid,row_number() OVER (ORDER BY kind=2,top_order,kind,gid,member_order,pid)-1 pos FROM slots
    ), adjusted AS (
        UPDATE pipeline_groups g SET sort_order=r.pos FROM
        (SELECT gid,min(pos) pos FROM ranked GROUP BY gid) r WHERE g.id=r.gid
    ) UPDATE pipelines p SET sort_order=r.pos FROM ranked r WHERE p.id=r.pid")
    .execute(db).await?;
    Ok(())
}

async fn menu_order(db: &mut sqlx_postgres::PgConnection, items: &Value) -> Result<Value> {
    use std::collections::BTreeSet;
    let bad = "Список воронок изменился";
    let mut pipes: BTreeSet<i64> =
        query_scalar("SELECT id FROM pipelines WHERE archived_at IS NULL ORDER BY id FOR UPDATE")
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
    let mut groups: BTreeSet<i64> =
        query_scalar("SELECT id FROM pipeline_groups ORDER BY id FOR UPDATE")
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
    let mut pos = 0i64;
    for item in items.as_array().ok_or("Укажите все рабочие воронки")? {
        let group = item["group"].as_i64();
        let ids = if let Some(n) = group {
            if !groups.remove(&n) || item.get("pipeline").is_some() {
                return Err(bad.into());
            }
            query("UPDATE pipeline_groups SET sort_order=$1 WHERE id=$2")
                .bind(pos)
                .bind(n)
                .execute(&mut *db)
                .await?;
            serde_json::from_value::<Vec<i64>>(item["pipelines"].clone()).map_err(|_| bad)?
        } else {
            vec![item["pipeline"].as_i64().ok_or(bad)?]
        };
        if ids.is_empty() {
            pos += 1;
        }
        for n in ids {
            if !pipes.remove(&n) {
                return Err(bad.into());
            }
            query("UPDATE pipelines SET sort_order=$1,group_id=$2 WHERE id=$3")
                .bind(pos)
                .bind(group)
                .bind(n)
                .execute(&mut *db)
                .await?;
            pos += 1;
        }
    }
    if !pipes.is_empty() || !groups.is_empty() {
        return Err("Список воронок изменился".into());
    }
    query("WITH archived AS (SELECT id,row_number() OVER(ORDER BY sort_order,id) n FROM pipelines WHERE archived_at IS NOT NULL)
     UPDATE pipelines p SET sort_order=$1::bigint+a.n-1 FROM archived a WHERE p.id=a.id").bind(pos).execute(db).await?;
    Ok(json!({"ok":true}))
}

async fn layout(
    db: &mut sqlx_postgres::PgConnection,
    area: &str,
    pipe: Option<i64>,
    b: &Value,
) -> Result<Value> {
    let card = area == "card-layout";
    let bad = "Проверьте поля сделки";
    if area == "deal-fields-shown" && b.get("keys") == Some(&Value::Null) {
        query("DELETE FROM app_settings WHERE key='deal_fields_shown'")
            .execute(db)
            .await?;
        return Ok(Value::Null);
    }
    let keys: Vec<String> =
        serde_json::from_value(b[if card { "fields" } else { "keys" }].clone()).map_err(|_| bad)?;
    let mut allowed: std::collections::BTreeSet<String> =
        query_scalar("SELECT 'field:'||id FROM custom_fields WHERE entity_type='deal'")
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
    let standard = if card {
        [
            "client",
            "updated",
            "owner",
            "price",
            "source",
            "tags",
            "task",
            "last_communication",
        ]
    } else {
        [
            "price",
            "source",
            "tags",
            "description",
            "owner",
            "company",
            "position",
            "contact",
        ]
    };
    allowed.extend(standard.into_iter().map(String::from));
    if !(if card { 1..=7 } else { 0..=300 }).contains(&keys.len())
        || !keys.iter().all(|k| allowed.remove(k))
    {
        return Err(bad.into());
    }
    let raw = json!(keys).to_string();
    if card {
        let show = match b["show_avatar"] {
            Value::Null => true,
            Value::Bool(v) => v,
            _ => return Err(bad.into()),
        };
        query("INSERT INTO deal_card_layouts(pipeline_id,fields_json,show_avatar) SELECT id,$2::jsonb,$3 FROM pipelines WHERE id=$1 ON CONFLICT(pipeline_id) DO UPDATE SET fields_json=excluded.fields_json,show_avatar=excluded.show_avatar RETURNING pipeline_id").bind(pipe).bind(raw).bind(i64::from(show)).fetch_optional(db).await?.ok_or("Запись не найдена")?;
        return Ok(json!({"pipeline_id":pipe,"fields":keys,"show_avatar":show}));
    }
    query("INSERT INTO app_settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value").bind(area.replace('-',"_")).bind(raw).execute(&mut *db).await?;
    if area == "deal-field-order" {
        let ids = keys
            .iter()
            .filter_map(|k| k.strip_prefix("field:")?.parse::<i64>().ok())
            .collect::<Vec<_>>();
        query("UPDATE custom_fields f SET sort_order=a.pos FROM unnest($1::bigint[]) WITH ORDINALITY a(id,pos) WHERE f.id=a.id AND f.entity_type='deal'").bind(ids).execute(db).await?;
    }
    Ok(json!(keys))
}

async fn rebuild_tax_ids(db: &mut sqlx_postgres::PgConnection, kind: &str) -> Result<()> {
    let (table, office) = match kind {
        "contact" => ("contacts", "e.company_id"),
        "company" => ("companies", "NULL::bigint"),
        _ => return Err("Проверьте карточку".into()),
    };
    query("DELETE FROM entity_keys WHERE kind=$1 AND key LIKE 'inn:%'")
        .bind(kind)
        .execute(&mut *db)
        .await?;
    let fields: Vec<(i64, String)> =
        query_as("SELECT id,name FROM custom_fields WHERE entity_type=$1")
            .bind(kind)
            .fetch_all(&mut *db)
            .await?;
    let ids: Vec<i64> = fields
        .into_iter()
        .filter(|(_, name)| values::inn_field(name))
        .map(|(id, _)| id)
        .collect();
    let sql = format!(
        "SELECT e.id,{office},e.name,v.value FROM {table} e JOIN custom_field_values v ON e.id=v.entity_id WHERE v.field_id=ANY($1) AND e.deleted_at IS NULL"
    );
    let mut keys = vec![];
    let mut entities = vec![];
    let mut companies = vec![];
    let mut people = vec![];
    for (id, company, name, value) in query_as::<_, (i64, Option<i64>, String, String)>(&sql)
        .bind(ids)
        .fetch_all(&mut *db)
        .await?
    {
        let inn = values::inn(&value);
        if !inn.is_empty() {
            keys.push(format!("inn:{inn}"));
            entities.push(id);
            companies.push(company);
            people.push(if kind == "contact" {
                values::person_key(&name)
            } else {
                String::new()
            });
        }
    }
    query("INSERT INTO entity_keys(kind,key,entity_id,company_id,person) SELECT DISTINCT $1,k.* FROM unnest($2::text[],$3::bigint[],$4::bigint[],$5::text[]) k")
        .bind(kind).bind(keys).bind(entities).bind(companies).bind(people).execute(db).await?;
    Ok(())
}
