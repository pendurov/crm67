// CRM 67 — изменённая версия today CRM, 2027-01-02.
//! The global integration key and employee credentials have different visibility.
//! Do not run global SQL for sessions or personal tokens.
use super::*;
mod aggregate;
mod communications;
mod fields;
mod nested;
mod records;
mod report;
mod scoped;
const BAD: &str = "Проверьте параметры API v4";
const MISSING: &str = "Запись не найдена";
type Reply = (u16, Value);
fn number(s: &str) -> Result<i64> {
    Ok(s.parse::<i64>().ok().filter(|id| *id > 0).ok_or(BAD)?)
}
fn kind(area: &str) -> Result<Kind> {
    Ok(match area {
        "leads" => Kind::Deal,
        "companies" => Kind::Company,
        "contacts" => Kind::Contact,
        _ => return Err(MISSING.into()),
    })
}
fn dictionary(key: &str, rows: Vec<Value>) -> Reply {
    if rows.is_empty() {
        (204, Value::Null)
    } else {
        (
            200,
            json!({"_total_items":rows.len(),"_embedded":{(key):rows}}),
        )
    }
}

impl Accounts {
    pub async fn version_four(
        &self,
        h: &HeaderMap,
        m: &Method,
        path: &str,
        q: &[(String, String)],
        b: &Value,
        ip: &str,
    ) -> Result<Reply> {
        let write = m == Method::PATCH;
        if !write && m != Method::GET {
            return Err(MISSING.into());
        }
        let scope = if write { "fields:write" } else { "crm:read" };
        let route = Declaration::api_key(scope, &[]).with_handler(());
        let mut r = self.request(h, m, path, ip, &route).await?;
        if let Some(rate) = &r.authentication.rate
            && self.api_rate.take(&rate.bucket) > 0.0
        {
            return Ok((429, json!({"detail":"Слишком много запросов"})));
        }
        let key = match &r.authentication.outcome {
            Ok(Principal::Integration { key_id }) => *key_id,
            Ok(Principal::Employee {
                via: Some(Via::Api | Via::Mcp),
                ..
            }) if !write
                && path == "/api/v4/account"
                && !q
                    .iter()
                    .any(|(key, value)| key == "with" && !value.is_empty()) =>
            {
                return r.v4_read(&["account"], q).await;
            }
            Ok(Principal::Employee {
                via: Some(Via::Api),
                key_id: Some(_),
                ..
            }) if !write && path == "/api/v4/leads" => return r.employee_leads(q).await,
            Err(e) => return Ok((e.status, serde_json::from_str(&e.body)?)),
            _ => return Err("Нет прав".into()),
        };
        let label:String=query_scalar("SELECT name FROM api_keys WHERE id=$1 AND kind='integration' AND revoked_at IS NULL AND NOT EXISTS(SELECT FROM integration_links WHERE api_key_id=$1)").bind(key).fetch_optional(&mut *r.tx).await?.ok_or("Нет прав")?;
        self.v4_dispatch(r, key, path, q, write.then_some((b, label)))
            .await
    }

    pub async fn mcp_read(
        &self,
        h: &HeaderMap,
        path: &str,
        q: &[(String, String)],
    ) -> Result<Reply> {
        let route = Declaration::api_key("crm:read", &[API_MCP]).with_handler(());
        let mut r = self
            .request(h, &Method::GET, "/api/mcp", "local", &route)
            .await?;
        let key = match &r.authentication.outcome {
            Ok(Principal::Employee {
                user,
                via: Some(Via::Mcp),
                key_id: Some(id),
            }) if user.role_kind == "owner" && user.pipeline_ids.is_none() => *id,
            Ok(Principal::Employee {
                via: Some(Via::Mcp),
                key_id: Some(_),
                ..
            }) if path == "/api/v4/leads" => return r.employee_leads(q).await,
            _ => return Err("Нет прав".into()),
        };
        self.v4_dispatch(r, key, path, q, None).await
    }

    async fn v4_dispatch(
        &self,
        mut r: Request,
        key: i64,
        path: &str,
        q: &[(String, String)],
        patch: Option<(&Value, String)>,
    ) -> Result<Reply> {
        let write = patch.is_some();
        let parts = path
            .trim_start_matches("/api/v4/")
            .split('/')
            .collect::<Vec<_>>();
        let mut next = None;
        let out = if let Some((b, label)) = patch {
            let (area, id) = match parts.as_slice() {
                [area] => (*area, None),
                [area, n] => (*area, Some(number(n)?)),
                _ => return Err(MISSING.into()),
            };
            let v = r.write_fields(area, id, b, &label).await?;
            if v.0 >= 400 {
                return Ok(v);
            }
            query("UPDATE api_keys SET last_used_at=now() WHERE id=$1")
                .bind(key)
                .execute(&mut *r.tx)
                .await?;
            v
        } else if matches!(parts.as_slice(), ["today" | "opencrm", "communications"]) {
            let (out, continuation) = r.communication_feed(key, path, q).await?;
            next = continuation;
            out
        } else if matches!(parts.as_slice(),["leads",n] if n.parse::<i64>().is_ok())
            && q.iter()
                .any(|(k, v)| k == "with" && v.split(',').any(|s| s == "communications"))
        {
            let mut basic = q.to_vec();
            for (k, v) in &mut basic {
                if k == "with" {
                    *v = v
                        .split(',')
                        .filter(|s| *s != "communications")
                        .collect::<Vec<_>>()
                        .join(",")
                }
            }
            let (status, mut data) = r.v4_read(&parts, &basic).await?;
            let ((_, feed), _) = r
                .communication_feed(
                    key,
                    "/api/v4/today/communications",
                    &[
                        ("filter[lead_id]".into(), parts[1].to_owned()),
                        ("limit".into(), "30".into()),
                    ],
                )
                .await?;
            data["_embedded"]["communications"] = feed["_embedded"]
                .get("communications")
                .cloned()
                .unwrap_or(json!([]));
            data["communications_next_before_id"] = feed["_page"]["next_before_id"].clone();
            (status, data)
        } else {
            r.v4_read(&parts, q).await?
        };
        r.tx.commit().await?;
        if let Some(cursor) = next {
            query("WITH expired AS (DELETE FROM crm67_cursors WHERE expires_at<=now()) INSERT INTO crm67_cursors(token_hash,key_id,filter_hash,message_id) VALUES($1,$2,$3,$4)").bind(auth::hash(&cursor.token)).bind(key).bind(cursor.filter).bind(cursor.id).execute(&self.pool).await?;
        }
        if !write {
            query("UPDATE api_keys SET last_used_at=now() WHERE id=$1 AND revoked_at IS NULL AND (last_used_at IS NULL OR last_used_at<now()-interval '1 minute')").bind(key).execute(&self.pool).await?;
        }
        Ok(out)
    }
}

impl Request {
    async fn v4_read(&mut self, path: &[&str], q: &[(String, String)]) -> Result<Reply> {
        let arg = |key: &str| q.iter().find(|p| p.0 == key).map_or("", |p| p.1.as_str());
        let mut exact = None;
        let mut entity = "";
        let (key, sql) = match path {
            ["leads", "pipelines"]
            | ["leads", "pipelines", _]
            | ["leads", "pipelines", _, "statuses"] => {
                let one = path.get(2).map(|n| number(n)).transpose()?;
                let raw:Vec<String>=query_scalar("SELECT jsonb_build_object('id',p.id,'name',p.name,'sort',p.sort_order,'is_archive',p.archived_at IS NOT NULL,
 'is_main',p.id IS NOT DISTINCT FROM (SELECT id FROM pipelines WHERE archived_at IS NULL ORDER BY sort_order,id LIMIT 1),'is_unsorted_on',true,
 '_embedded',jsonb_build_object('statuses',coalesce((SELECT jsonb_agg(jsonb_build_object('id',s.id,'name',s.name,'kind',s.kind,'color',s.color,'type',0,'sort',s.sort_order,'pipeline_id',s.pipeline_id,'is_editable',true) ORDER BY sort_order,id) FROM stages s WHERE s.pipeline_id=p.id),'[]')))::text FROM pipelines p WHERE $1::bigint IS NULL OR p.id=$1 ORDER BY sort_order,id").bind(one).fetch_all(&mut *self.tx).await?;
                let mut rows = raw
                    .iter()
                    .map(|s| serde_json::from_str::<Value>(s))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                if one.is_none() {
                    return Ok(dictionary("pipelines", rows));
                }
                let row = rows.pop().ok_or(MISSING)?;
                return Ok(if path.len() == 4 {
                    dictionary(
                        "statuses",
                        row["_embedded"]["statuses"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default(),
                    )
                } else {
                    (200, row)
                });
            }
            ["account"] => {
                let name: Option<String> =
                    query_scalar("SELECT value FROM app_settings WHERE key='name'")
                        .fetch_optional(&mut *self.tx)
                        .await?;
                let mut data = json!({});
                for extra in arg("with").split(',') {
                    match extra {
                        "users_groups" => {
                            let raw:String=query_scalar("SELECT coalesce(jsonb_agg(jsonb_build_object('id',id,'name',name) ORDER BY id),'[]')::text FROM user_groups").fetch_one(&mut *self.tx).await?;
                            data["users_groups"] = serde_json::from_str(&raw)?;
                        }
                        "task_types" => {
                            let types:Vec<String>=query_scalar("SELECT DISTINCT task_type FROM tasks WHERE deleted_at IS NULL ORDER BY task_type").fetch_all(&mut *self.tx).await?;
                            data["task_types"] = json!(
                                types
                                    .iter()
                                    .enumerate()
                                    .map(|(i, n)| json!({"id":i+1,"name":n}))
                                    .collect::<Vec<_>>()
                            );
                        }
                        "" => {}
                        _ => return Err(BAD.into()),
                    }
                }
                return Ok((
                    200,
                    json!({"id":1,"name":name.unwrap_or_else(||"CRM 67".into()),"subdomain":null,"currency":"RUB","country":"RU","is_today_crm":true,"_embedded":data}),
                ));
            }
            ["users"] | ["users", _] => {
                exact = path.get(1).map(|s| number(s)).transpose()?;
                (
                    "users",
                    "SELECT u.id,u.name,u.email,jsonb_build_object('is_admin',r.kind='owner','group_id',u.group_id,'is_active',true) rights FROM users u JOIN roles r ON r.id=u.role_id WHERE u.disabled_at IS NULL AND r.kind<>'guest' AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now())) AND ($1::bigint IS NULL OR u.id=$1) ORDER BY u.id",
                )
            }
            ["leads", "loss_reasons"] => (
                "loss_reasons",
                "SELECT id,name,row_number() OVER(ORDER BY position,id) sort,hidden=1 is_hidden FROM loss_reasons ORDER BY position,id",
            ),
            [area, "custom_fields"] => {
                entity = kind(area)?.names().1;
                ("custom_fields","SELECT id,name,field_type AS type,sort_order sort,NULL::text code,api_only=1 is_api_only,
 CASE WHEN field_type='select' THEN (SELECT jsonb_agg(jsonb_build_object('id',ord,'value',v,'sort',ord-1) ORDER BY ord) FROM jsonb_array_elements_text(options_json) WITH ORDINALITY items(v,ord)) END enums FROM custom_fields WHERE entity_type=$2 ORDER BY sort_order,id")
            }
            [area, "tags"] => {
                let (table, _) = kind(area)?.names();
                let raw:Vec<String>=query_scalar(&format!("SELECT min(trim(tag)) FROM {table} CROSS JOIN LATERAL unnest(string_to_array(tags,',')) tag WHERE deleted_at IS NULL AND trim(tag)<>'' AND strpos(crm67_lower(tag),crm67_lower($1))>0 GROUP BY crm67_lower(trim(tag)) ORDER BY min(trim(tag)) COLLATE \"ru-x-icu\"")).bind(arg("query")).fetch_all(&mut *self.tx).await?;
                return Ok(dictionary(
                    "tags",
                    raw.iter()
                        .map(|name| json!({"id":null,"name":name,"color":null}))
                        .collect(),
                ));
            }
            [
                "today" | "opencrm",
                tab @ ("stage_times" | "reaction" | "report"),
            ] => return self.integration_report(tab, q).await,
            ["today" | "opencrm", "report", "compare"] => {
                return self.integration_report("compare", q).await;
            }
            _ => return self.records(path, q).await,
        };
        if q.iter().any(|(k, _)| k.starts_with("filter")) {
            return Err(BAD.into());
        }
        let raw: Vec<String> = query_scalar(&format!(
            "WITH args AS (SELECT $1::bigint,$2::text) SELECT to_jsonb(x)::text FROM ({sql}) x"
        ))
        .bind(exact)
        .bind(entity)
        .fetch_all(&mut *self.tx)
        .await?;
        let mut rows = raw
            .iter()
            .map(|s| serde_json::from_str::<Value>(s))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(if exact.is_some() {
            (200, rows.pop().ok_or(MISSING)?)
        } else {
            dictionary(key, rows)
        })
    }
}
