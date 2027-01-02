// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Request {
    pub async fn profile(&mut self) -> Result<Value> {
        let mut v = serde_json::to_value(self.user().ok_or("Нужен вход")?)?;
        v["chats"]=json!(can(self.user().ok_or("Нет прав")?,SEE_NOTES) && query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM comms_chats) OR EXISTS(SELECT FROM integration_links WHERE kind='messaging' AND active=1)").fetch_one(&mut *self.tx).await?);
        v["comms"] = json!({"call":false,"channels":[],"mail":[]});
        let user = self.user().ok_or("Нет прав")?;
        if can(user, DEALS_EDIT) && std::env::var("CRM67_WEBHOOKS").as_deref() == Ok("1") {
            let raw:String=query_scalar("WITH links AS (SELECT l.*,
                CASE WHEN l.daily_limit IS NOT NULL THEN greatest(0,l.daily_limit-coalesce(d.sent,0)) END AS remaining
                FROM integration_links l JOIN webhook_endpoints w ON w.id=l.webhook_endpoint_id
                LEFT JOIN messenger_daily d ON d.integration_id=l.id AND d.day=to_char(now() AT TIME ZONE 'Europe/Moscow','YYYY-MM-DD')
                WHERE w.active=1 AND l.active=1 AND (NOT EXISTS(SELECT FROM messenger_senders WHERE integration_id=l.id)
                    OR EXISTS(SELECT FROM messenger_senders WHERE integration_id=l.id AND user_id=$1)))
                SELECT jsonb_build_object('call',EXISTS(SELECT FROM links WHERE kind='telephony'),'mail',coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'name',name,'mailbox',mailbox) ORDER BY id)
                    FROM links WHERE kind='mail' AND mailbox IS NOT NULL AND (mail_personal=0 OR mail_owner_id=$1) AND $2
                    AND EXISTS(SELECT FROM webhook_endpoints w WHERE w.id=links.webhook_endpoint_id AND w.events_json?'message.send')),'[]'::jsonb),
                  'channels',coalesce((SELECT jsonb_agg((CASE WHEN jsonb_typeof(item)='string' THEN jsonb_build_object('code',item,'title',item) ELSE item END)
                  ||jsonb_build_object('daily_limit',daily_limit,'remaining',remaining) ORDER BY id)
                  FROM links CROSS JOIN LATERAL jsonb_array_elements(channels_json) item WHERE kind='messaging' AND $2),'[]'))::text")
                .bind(user.id).bind(can(user,SEE_NOTES)).fetch_one(&mut *self.tx).await?;
            v["comms"] = serde_json::from_str(&raw)?;
        }
        Ok(v)
    }

    pub async fn directory(
        &mut self,
        resource: &str,
        pipeline: Option<i64>,
    ) -> Result<Option<Value>> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нужен вход")?;
        let id = u.id;
        let details = can(u, SEE_CONTACT_DETAILS);
        let pipes = u.pipeline_ids.clone();
        // Preserve the usual abbreviated directory for colleagues outside the
        // administrator's remit. Never include their assignment or email.
        if resource == "users"
            && u.role_kind != "owner"
            && can(u, SETTINGS_USERS)
            && !self.personal_key()
        {
            let mine = u.group_id;
            let scope = u.deal_scope.clone();
            let rights = serde_json::to_string(&u.rights)?;
            let raw:Vec<String>=query_scalar("WITH staff AS (
                SELECT u.id,u.name,u.group_id,g.name AS group_name,u.email,u.disabled_at,u.access_until,
                    u.role_id,r.name AS role_name,r.kind AS role_kind,
                    ARRAY(SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id ORDER BY pipeline_id) AS pipeline_ids,
                    (u.id=$1 OR (r.kind='staff' AND r.rights_json <@ $2::jsonb
                    AND ($3='all' OR (u.group_id IS NOT DISTINCT FROM $4 AND (r.deal_scope='own' OR r.deal_scope=$3)))
                    AND ($5::bigint[] IS NULL OR (r.pipeline_scope='assigned' AND NOT EXISTS(
                        SELECT FROM user_pipelines WHERE user_id=u.id AND NOT pipeline_id=ANY($5)))))) AS manageable
                FROM users u JOIN roles r ON r.id=u.role_id LEFT JOIN user_groups g ON u.group_id=g.id)
                SELECT (CASE WHEN manageable THEN to_jsonb(s)-'manageable' ELSE
                    jsonb_build_object('id',id,'name',name,'group_id',group_id,'email','','disabled_at',disabled_at) END)::text
                FROM staff s WHERE manageable OR $6::bigint[] IS NULL OR id=ANY($6) ORDER BY id")
                .bind(id).bind(rights).bind(scope).bind(mine).bind(pipes).bind(people).fetch_all(&mut *self.tx).await?;
            return Ok(Some(Value::Array(
                raw.into_iter()
                    .map(|s| serde_json::from_str(&s))
                    .collect::<serde_json::Result<_>>()?,
            )));
        }
        let sql = match resource {
            "loss-reasons" if can(u,SETTINGS_PIPELINES) => {
 "SELECT r.id,r.name,r.position,r.hidden,coalesce(c.deals,0) deals FROM loss_reasons r LEFT JOIN
 (SELECT crm67_lower(loss_reason) name,count(*) deals FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.deleted_at IS NULL AND d.loss_reason<>'' AND ($2 IS NULL OR s.pipeline_id=ANY($2)) AND ($4 IS NULL OR d.owner_id=ANY($4)) GROUP BY crm67_lower(loss_reason)) c ON crm67_lower(r.name)=c.name ORDER BY r.position,r.id"
}
"loss-reasons" => {
                "SELECT id,name,position,hidden FROM loss_reasons ORDER BY position,id"
            }
            "roles" if can(u,SETTINGS_USERS)||can(u,SETTINGS_ROLES) => {
                "SELECT r.id,r.name,r.kind,r.builtin,r.rights_json AS rights,r.deal_scope,r.pipeline_scope,(SELECT count(*) FROM users WHERE role_id=r.id AND disabled_at IS NULL) AS users FROM roles r ORDER BY id"
            }
            "users" if u.role_kind == "owner" => {
                "SELECT u.id,u.name,u.group_id,(SELECT name FROM user_groups WHERE id=u.group_id) AS group_name,u.email,u.disabled_at,u.access_until,u.role_id,r.name AS role_name,r.kind AS role_kind,ARRAY(SELECT pipeline_id FROM user_pipelines WHERE user_id=u.id ORDER BY pipeline_id) AS pipeline_ids FROM users u JOIN roles r ON r.id=u.role_id ORDER BY u.id"
            }
            "pipelines" => {
                "SELECT * FROM pipelines WHERE $2 IS NULL OR id=ANY($2) ORDER BY sort_order,id"
            }
            "active-stages" => {
                "SELECT s.* FROM stages s JOIN pipelines p ON p.id=s.pipeline_id WHERE p.archived_at IS NULL AND ($2 IS NULL OR p.id=ANY($2)) ORDER BY p.sort_order,p.id,s.sort_order,s.id"
            }
            "stages" => {
                "SELECT * FROM stages WHERE ($2 IS NULL OR pipeline_id=ANY($2)) AND ($3 IS NULL OR pipeline_id=$3) ORDER BY sort_order,id"
            }
            "pipeline-groups" => {
                "SELECT * FROM pipeline_groups WHERE $2 IS NULL OR id IN(SELECT group_id FROM pipelines WHERE id=ANY($2)) ORDER BY sort_order,id"
            }
            "pipeline-favorites" => {
                "SELECT pipeline_id FROM pipeline_favorites WHERE user_id=$1 AND ($2 IS NULL OR pipeline_id=ANY($2)) ORDER BY sort_order"
            }
            "users" => {
                "SELECT id,name,group_id,CASE WHEN id=$1 OR $5 THEN email ELSE '' END AS email,disabled_at FROM users WHERE id=$1 OR ($4 IS NULL OR id=ANY($4)) AND NOT $6 ORDER BY id"
            }
            "user-groups" => {
                "SELECT id,name FROM user_groups WHERE NOT $6 AND ($4 IS NULL OR id IN(SELECT group_id FROM users WHERE id=ANY($4))) ORDER BY id"
            }
            "custom-fields" => {
                "SELECT id,name,entity_type,field_type,options_json::text AS options_json,sort_order,api_only FROM custom_fields WHERE api_only=0 OR $5 ORDER BY sort_order,id"
            }
            "me/deal-filters" => {
                "SELECT id,name,filter_json AS filter FROM deal_saved_filters WHERE user_id=$1 ORDER BY id"
            }
            "me/reports" => {
                "SELECT id,name,tab,filters_json AS filters FROM saved_reports WHERE user_id=$1 ORDER BY crm67_lower(name),id"
            }
            "card-layout" => {
                "SELECT p.id AS pipeline_id,coalesce(l.fields_json,'[\"client\",\"updated\",\"tags\",\"task\"]') AS fields,coalesce(l.show_avatar,0)=1 AS show_avatar FROM pipelines p LEFT JOIN deal_card_layouts l ON l.pipeline_id=p.id WHERE p.id=$3 AND ($2 IS NULL OR p.id=ANY($2))"
            }
            _ => return Ok(None),
        };
        let guest = u.role_kind == "guest";
        let owner = u.role_kind == "owner";
        let query = format!(
            "WITH args AS (SELECT $1::bigint,$2::bigint[],$3::bigint,$4::bigint[],$5::boolean,$6::boolean) SELECT to_jsonb(row_data)::text FROM ({sql}) row_data"
        );
        let raw: Vec<String> = query_scalar(&query)
            .bind(id)
            .bind(pipes)
            .bind(pipeline)
            .bind(people)
            .bind(owner)
            .bind(guest)
            .fetch_all(&mut *self.tx)
            .await?;
        let mut data = Vec::new();
        for r in raw {
            let v: Value = serde_json::from_str(&r)?;
            if resource == "custom-fields"
                && !details
                && crm_core::access::messenger(v["name"].as_str().unwrap_or_default())
            {
                continue;
            }
            if resource == "card-layout" {
                return Ok(Some(v));
            }
            data.push(if resource == "pipeline-favorites" {
                v["pipeline_id"].clone()
            } else {
                v
            });
        }
        Ok(if resource == "card-layout" {
            None
        } else {
            Some(Value::Array(data))
        })
    }

    pub async fn board(
        &mut self,
        pipeline: Option<i64>,
        per: u16,
        q: &filters::Params,
    ) -> Result<Value> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нужен вход")?;
        let pipes = u.pipeline_ids.clone();
        let details = can(u, SEE_CONTACT_DETAILS);
        let (cond, doc) = filters::compile(q, u)?;
        let cond = cond.replace("FILTER_DOC", "($5::text::jsonb)");
        let raw:Vec<String>=query_scalar(&format!(
            "SELECT jsonb_build_object('id',st.id,'pipeline_id',st.pipeline_id,'count',cards.n,
             'amount',cards.amount,'items',cards.items)::text
             FROM stages st JOIN pipelines p ON p.id=st.pipeline_id CROSS JOIN LATERAL (
                 SELECT count(*) n,coalesce(sum(x.price),0) amount,
                 coalesce(jsonb_agg(to_jsonb(x)-'rn' ORDER BY rn) FILTER(WHERE rn<=$4),'[]') items
                 FROM (SELECT e.id,e.name,e.price,e.owner_id,e.stage_id,st.pipeline_id,st.color AS stage_color,
                    e.board_position,e.contact_id,e.company_id,e.source,e.tags,e.loss_reason,e.updated_at,e.created_at,
                    row_number() OVER(ORDER BY coalesce(e.board_position,-e.id),e.updated_at DESC,e.id DESC) rn
                    FROM deals e LEFT JOIN contacts c ON c.id=e.contact_id AND c.deleted_at IS NULL LEFT JOIN companies co ON co.id=e.company_id AND co.deleted_at IS NULL WHERE stage_id=st.id AND e.deleted_at IS NULL AND ($1::bigint[] IS NULL OR e.owner_id=ANY($1)) {cond}) x
             ) cards WHERE ($2::bigint[] IS NULL OR st.pipeline_id=ANY($2)) AND ($3::bigint IS NULL OR st.pipeline_id=$3)
             ORDER BY st.pipeline_id,st.sort_order,st.id"))
            .bind(people).bind(pipes).bind(pipeline).bind(i64::from(per.min(200))).bind(doc).fetch_all(&mut *self.tx).await?;
        let mut stages = Vec::new();
        let mut pipelines = std::collections::BTreeSet::new();
        let (mut count, mut amount) = (0i64, 0i64);
        for r in raw {
            let mut s: Value = serde_json::from_str(&r)?;
            count += s["count"].as_i64().ok_or("Количество")?;
            amount = amount
                .checked_add(s["amount"].as_i64().ok_or("Сумма")?)
                .ok_or("Сумма")?;
            pipelines.insert(s["pipeline_id"].as_i64().ok_or("Воронка")?);
            if !details && let Some(items) = s["items"].as_array_mut() {
                for row in items {
                    for key in ["name", "tags", "source", "loss_reason"] {
                        if let Some(v) = row[key].as_str() {
                            row[key] = json!(crm_core::sql::mask(v));
                        }
                    }
                }
            }
            stages.push(s);
        }
        Ok(json!({"count":count,"amount":amount,"pipelines":pipelines,"stages":stages}))
    }
}

impl Accounts {
    pub async fn preference(&self, h: &HeaderMap, resource: &str, b: &Value) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::personal().with_handler(());
        let mut req = self
            .request(h, &Method::POST, "/api/me", "local", &route)
            .await?;
        let me = req.user().ok_or("Нет прав")?.id;
        let result = if resource == "me/entity-columns" {
            let kind = b["kind"]
                .as_str()
                .filter(|s| matches!(*s, "contact" | "company" | "all"))
                .ok_or("Проверьте список")?;
            let columns = b["columns"]
                .as_array()
                .filter(|a| {
                    !a.is_empty()
                        && a.len() <= 100
                        && a.iter().all(|v| v.as_str().is_some_and(|s| s.len() <= 120))
                })
                .ok_or("Проверьте столбцы")?;
            let mut allowed:std::collections::BTreeSet<String>=query_scalar("SELECT 'field:'||id FROM custom_fields WHERE entity_type=$1 AND (api_only=0 OR $2)").bind(kind).bind(req.user().is_some_and(|u|u.role_kind=="owner")).fetch_all(&mut *req.tx).await?.into_iter().collect();
            allowed.extend(
                [
                    "name", "company", "position", "owner", "phone", "email", "website", "tags",
                    "created",
                ]
                .map(String::from),
            );
            if !columns
                .iter()
                .all(|v| v.as_str().is_some_and(|s| allowed.remove(s)))
                || allowed.contains("name")
            {
                return Err("Проверьте столбцы".into());
            }
            query("INSERT INTO entity_list_columns(user_id,kind,columns_json) VALUES($1,$2,$3::jsonb) ON CONFLICT(user_id,kind) DO UPDATE SET columns_json=excluded.columns_json")
                .bind(me).bind(kind).bind(serde_json::to_string(columns)?).execute(&mut *req.tx).await?;
            json!({"columns":columns})
        } else if resource == "me/report-prefs" {
            if !b["state"].is_object() {
                return Err("Проверьте фильтры отчётов".into());
            }
            query("INSERT INTO report_prefs(user_id,state_json) VALUES($1,$2::jsonb) ON CONFLICT(user_id) DO UPDATE SET state_json=excluded.state_json")
            .bind(me).bind(b["state"].to_string()).execute(&mut *req.tx).await?;
            json!({"ok":true})
        } else if resource == "me/ping-days" {
            let days = b["days"]
                .as_f64()
                .filter(|n| n.fract() == 0. && (1.0..=30.0).contains(n))
                .ok_or("Шаг пинга — от 1 до 30 рабочих дней")? as i64;
            query("UPDATE users SET ping_days=$1 WHERE id=$2")
                .bind(days)
                .bind(me)
                .execute(&mut *req.tx)
                .await?;
            json!({"days":days})
        } else if resource == "me/presence" {
            query("INSERT INTO user_presence(user_id,minute) VALUES($1,to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI')) ON CONFLICT DO NOTHING").bind(me).execute(&mut *req.tx).await?;
            json!({"ok":true})
        } else {
            let (field, choices): (&str, &[&str]) = match resource {
                "me/theme" => ("theme", &["", "auto", "light", "graphite"]),
                "me/lang" => ("lang", &["", "ru", "en", "sr"]),
                "me/skin" => ("skin", &["", "winxp", "gta6", "barbie", "newyear"]),
                _ => return Err("Проверьте настройку".into()),
            };
            let v = if b[field].is_null() {
                ""
            } else {
                b[field].as_str().ok_or("Проверьте настройку")?
            };
            if field == "skin" && v == "custom" {
                query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
                    .bind(me)
                    .execute(&mut *req.tx)
                    .await?;
                if !query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM user_skins WHERE user_id=$1)",
                )
                .bind(me)
                .fetch_one(&mut *req.tx)
                .await?
                {
                    return Err("Проверьте настройку".into());
                }
            } else if !choices.contains(&v) {
                return Err("Проверьте настройку".into());
            }
            query(&format!("UPDATE users SET {field}=$1 WHERE id=$2"))
                .bind(v)
                .bind(me)
                .execute(&mut *req.tx)
                .await?;
            json!({(field):v})
        };
        req.tx.commit().await?;
        Ok(result)
    }
}
impl Request {
    pub async fn preferences(&mut self, resource: &str) -> Result<Value> {
        let u = self.user().ok_or("Нет прав")?;
        match resource {
            "deals/next-number" if can(u, DEALS_CREATE) => {
                let n:i64=query_scalar("SELECT coalesce(pg_sequence_last_value(pg_get_serial_sequence('deals','id')::regclass)+1,(SELECT coalesce(max(id),0)+1 FROM deals))").fetch_one(&mut *self.tx).await?;
                Ok(json!({"number":n}))
            }
            "me/custom-skin" => {
                let me = u.id;
                let raw: Option<String> =
                    query_scalar("SELECT skin_json::text FROM user_skins WHERE user_id=$1")
                        .bind(me)
                        .fetch_optional(&mut *self.tx)
                        .await?;
                Ok(json!({"skin":raw.map(|s|serde_json::from_str::<Value>(&s)).transpose()?}))
            }
            "me/report-prefs" => {
                let me = u.id;
                let state: Option<String> =
                    query_scalar("SELECT state_json::text FROM report_prefs WHERE user_id=$1")
                        .bind(me)
                        .fetch_optional(&mut *self.tx)
                        .await?;
                Ok(json!({"state":state.map(|s|serde_json::from_str::<Value>(&s)).transpose()?}))
            }
            "settings" => {
                let raw:String=query_scalar("SELECT coalesce(jsonb_object_agg(key,value),'{}')::text FROM app_settings WHERE key IN ('name','lang','currency')").fetch_one(&mut *self.tx).await?;
                let data: Value = serde_json::from_str(&raw)?;
                let (lang, currency) = match data["lang"].as_str() {
                    Some("en") => ("en", "USD"),
                    Some("sr") => ("sr", "RSD"),
                    _ => ("ru", "RUB"),
                };
                Ok(
                    json!({"lang":lang,"currency":data["currency"].as_str().filter(|s|matches!(*s,"RUB"|"EUR"|"RSD"|"USD")).unwrap_or(currency),
                    "name":data["name"].as_str().filter(|s|!s.is_empty()).unwrap_or("CRM 67"),
                    "public_url":std::env::var("CRM67_PUBLIC_URL").unwrap_or_default().trim_end_matches('/'),"guests":std::env::var("TODAY_CRM_GUESTS").as_deref()==Ok("1")}),
                )
            }
            "deal-field-order" | "deal-fields-shown" => {
                let raw: Option<String> =
                    query_scalar("SELECT value FROM app_settings WHERE key=$1")
                        .bind(resource.replace('-', "_"))
                        .fetch_optional(&mut *self.tx)
                        .await?;
                let keys = raw.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok());
                Ok(if resource == "deal-field-order" {
                    json!(keys.unwrap_or_default())
                } else {
                    json!(keys)
                })
            }
            "tag-colors" | "colors/used" => {
                let guest = u.role_kind == "guest";
                let base = can(u, SECTION_BASE);
                let pipes = u.pipeline_ids.clone();
                let people = self.people().await?;
                let raw:String=query_scalar(
                    "WITH tags AS (SELECT d.tags FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.deleted_at IS NULL
                     AND ($1::bigint[] IS NULL OR d.owner_id=ANY($1)) AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2))
                     UNION ALL SELECT tags FROM companies WHERE $3 AND deleted_at IS NULL
                     UNION ALL SELECT tags FROM contacts WHERE $3 AND deleted_at IS NULL)
                     SELECT coalesce(jsonb_object_agg(tag_key,color),'{}')::text FROM tag_colors
                     WHERE ($1 IS NULL AND $2 IS NULL AND $3) OR tag_key IN(SELECT crm67_lower(trim(t)) FROM tags CROSS JOIN LATERAL unnest(string_to_array(tags.tags,',')) t)")
                     .bind(people).bind(&pipes).bind(base).fetch_one(&mut *self.tx).await?;
                if resource == "colors/used" {
                    let tags: Value = serde_json::from_str(&raw)?;
                    let mut colors:Vec<String>=query_scalar("SELECT DISTINCT lower(color) FROM stages WHERE NOT $1 OR pipeline_id=ANY($2) UNION SELECT color FROM tag_colors WHERE NOT $1")
                        .bind(guest).bind(pipes).fetch_all(&mut *self.tx).await?;
                    if let Some(obj) = tags.as_object() {
                        colors.extend(obj.values().filter_map(Value::as_str).map(str::to_owned));
                    }
                    colors.retain(|s| settings::valid_color(s));
                    colors.sort();
                    colors.dedup();
                    return Ok(json!(colors));
                }
                Ok(serde_json::from_str(&raw)?)
            }
            "notifications" => {
                let mut out = Vec::new();
                if can(u, SECTION_INBOX) {
                    let pipes = u.pipeline_ids.clone();
                    let n:i64=query_scalar("SELECT count(*) FROM inbox_leads WHERE suspicious<>'' AND status='pending' AND ($1::bigint[] IS NULL OR pipeline_id=ANY($1))")
                        .bind(pipes).fetch_one(&mut *self.tx).await?;
                    if n > 0 {
                        out.push(json!({"id":"suspicious","title":"Подозрительные заявки","text":"Проверьте заявки во входящих.","count":n}))
                    }
                }
                out.extend(self.admin_notices().await?);
                Ok(Value::Array(out))
            }
            _ => Err("Проверьте настройку".into()),
        }
    }
}

impl Accounts {
    pub async fn skin_inventory(&self) -> Result<Vec<(i64, String)>> {
        Ok(query_as("SELECT user_id,files_json::text FROM user_skins")
            .fetch_all(&self.pool)
            .await?)
    }
    pub async fn skin_user(&self, h: &HeaderMap, method: &Method) -> Result<i64> {
        let route = Declaration::signed_in().with_handler(());
        let r = self
            .request(h, method, "/api/me/custom-skin", "local", &route)
            .await?;
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        if let Err(e) = &r.authentication().outcome
            && e.status == 403
        {
            return Err("Нет прав".into());
        }
        Ok(r.user().ok_or("Нужен вход")?.id)
    }
    pub async fn skin_file(&self, h: &HeaderMap, name: &str) -> Result<(i64, String)> {
        let id = self.skin_user(h, &Method::GET).await?;
        let file: String = query_scalar(
            "SELECT files_json->>$2::text FROM user_skins WHERE user_id=$1 AND files_json ? $2",
        )
        .bind(id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await?
        .ok_or("Запись не найдена")?;
        Ok((id, file))
    }
    pub async fn replace_skin(
        &self,
        h: &HeaderMap,
        id: i64,
        skin: Option<&Value>,
        files: &Value,
    ) -> Result<Value> {
        let method = if skin.is_some() {
            Method::PUT
        } else {
            Method::DELETE
        };
        let route = Declaration::signed_in().with_handler(());
        let mut r = self
            .request(h, &method, "/api/me/custom-skin", "local", &route)
            .await?;
        if h.contains_key(http::header::AUTHORIZATION) || r.user().is_none_or(|u| u.id != id) {
            return Err("Нет прав".into());
        }
        query("SELECT id FROM users WHERE id=$1 FOR UPDATE")
            .bind(id)
            .execute(&mut *r.tx)
            .await?;
        let old: Option<String> =
            query_scalar("SELECT files_json::text FROM user_skins WHERE user_id=$1")
                .bind(id)
                .fetch_optional(&mut *r.tx)
                .await?;
        if let Some(skin) = skin {
            query("INSERT INTO user_skins(user_id,skin_json,files_json) VALUES($1,$2::jsonb,$3::jsonb)
                   ON CONFLICT(user_id) DO UPDATE SET skin_json=excluded.skin_json,files_json=excluded.files_json,updated_at=excluded.updated_at")
             .bind(id).bind(skin.to_string()).bind(files.to_string()).execute(&mut *r.tx).await?;
        } else {
            query("DELETE FROM user_skins WHERE user_id=$1")
                .bind(id)
                .execute(&mut *r.tx)
                .await?;
            query("UPDATE users SET skin='' WHERE id=$1 AND skin='custom'")
                .bind(id)
                .execute(&mut *r.tx)
                .await?;
        }
        r.tx.commit().await?;
        Ok(serde_json::from_str(old.as_deref().unwrap_or("{}"))?)
    }
}
