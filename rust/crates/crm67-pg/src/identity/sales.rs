// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Sales reads share the credential snapshot. Only the enum chooses SQL identifiers.
use super::*;
use crm_core::access::{catalog::*, route::Declaration};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Deal,
    Contact,
    Company,
}
impl Kind {
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Deal => ("deals", "deal"),
            Self::Contact => ("contacts", "contact"),
            Self::Company => ("companies", "company"),
        }
    }
}

fn can(user: &User, right: Right) -> bool {
    user.rights.iter().any(|r| r == right.code())
}

mod changes;
mod collision;
pub use collision::DuplicateConflict;
mod matching;
mod search;
#[derive(Default, Clone, Copy)]
struct Selection<'a> {
    exact: Option<i64>,
    after: i64,
    limit: u16,
    offset: i64,
    pipeline: Option<i64>,
    stage: Option<i64>,
    search: &'a str,
    candidates: bool,
    global: Option<&'a search::Search>,
    deleted: bool,
    count: bool,
    params: Option<&'a filters::Params>,
    board: bool,
    export: bool,
}

impl Request {
    /// Keyset pagination, with no arbitrary filter text from callers.
    pub async fn sales_page(&mut self, kind: Kind, after: i64, limit: u16) -> Result<Vec<Value>> {
        self.sales_rows(kind, after, limit, None).await
    }

    async fn sales_rows(
        &mut self,
        kind: Kind,
        after: i64,
        limit: u16,
        exact: Option<i64>,
    ) -> Result<Vec<Value>> {
        Ok(self
            .select_sales(
                kind,
                Selection {
                    exact,
                    after,
                    limit,
                    ..Default::default()
                },
            )
            .await?
            .0)
    }

    pub async fn list_sales(
        &mut self,
        kind: Kind,
        params: &std::collections::HashMap<String, String>,
        deleted: bool,
    ) -> Result<(Vec<Value>, i64)> {
        let number = |key: &str| params.get(key).and_then(|s| s.parse::<i64>().ok());
        self.select_sales(
            kind,
            Selection {
                after: number("after").unwrap_or(0),
                limit: number("limit").unwrap_or(100).clamp(1, 200) as u16,
                offset: number("offset").unwrap_or(0).max(0),
                pipeline: number("pipeline_id"),
                stage: number("stage_id"),
                search: params.get("q").map_or("", String::as_str).trim(),
                deleted,
                count: true,
                params: Some(params),
                board: params.get("order").is_some_and(|s| s == "board"),
                ..Default::default()
            },
        )
        .await
    }

    async fn select_sales(
        &mut self,
        kind: Kind,
        selection: Selection<'_>,
    ) -> Result<(Vec<Value>, i64)> {
        let Selection {
            exact,
            after,
            limit,
            offset,
            pipeline,
            stage,
            search,
            candidates,
            global,
            deleted,
            count,
            params,
            board,
            export,
        } = selection;
        let people = self.people().await?;
        let user = self.user().ok_or("Нужен вход в систему")?;
        let pipes = user.pipeline_ids.clone();
        let details = can(user, SEE_CONTACT_DETAILS);
        let notes = can(user, SEE_NOTES);
        let (table, name) = kind.names();
        let join = if pipes.is_some() {
            "JOIN stages s ON s.id=d.stage_id AND s.pipeline_id=ANY($2::bigint[])"
        } else {
            ""
        };
        let owners = if people.is_some() {
            "AND d.owner_id=ANY($1::bigint[])"
        } else {
            ""
        };
        let restricted = people.is_some() || pipes.is_some();
        let live = match (deleted, kind) {
            (false, _) => "IS NULL",
            (true, Kind::Deal) => "IS NOT NULL",
            _ => "IS NOT NULL AND merged_into IS NULL",
        };
        let deals_live = if kind == Kind::Deal { live } else { "IS NULL" };
        let short_list =
            exact.is_none() && restricted && kind != Kind::Deal && !can(user, SECTION_BASE);
        let source = if kind == Kind::Deal { "visible" } else { table };
        let materialize = if short_list {
            "MATERIALIZED"
        } else {
            "NOT MATERIALIZED"
        };
        let projection = if short_list && global.is_none() {
            "d.id,d.contact_id,d.company_id"
        } else {
            "d.*"
        };
        let predicate = if kind == Kind::Deal || can(user, SECTION_BASE) {
            "true".to_owned()
        } else if short_list {
            // Start from the employee's deals. A lateral lookup avoids scanning every
            // deal/contact link when the authorized set is small.
            let mut ids = vec![format!("SELECT {name}_id FROM visible")];
            if user.role_kind != "guest" {
                ids.push(format!(
                    "SELECT id FROM {table} WHERE owner_id=$3 AND deleted_at {live}"
                ));
            }
            if kind == Kind::Contact {
                ids.push(
                    "SELECT l.contact_id FROM visible v CROSS JOIN LATERAL
                    (SELECT contact_id FROM deal_contacts WHERE deal_id=v.id OFFSET 0) l"
                        .into(),
                );
            }
            format!("e.id IN ({})", ids.join(" UNION "))
        } else {
            let mut parts = vec![format!(
                "EXISTS(SELECT FROM visible v WHERE v.{name}_id=e.id OFFSET 0)"
            )];
            if user.role_kind != "guest" {
                parts.push("e.owner_id=$3".into());
            }
            if kind == Kind::Contact {
                parts.push("EXISTS(SELECT FROM deal_contacts l JOIN visible v ON v.id=l.deal_id WHERE l.contact_id=e.id OFFSET 0)".into());
            }
            format!("({})", parts.join(" OR "))
        };
        let fields = if export {
            match kind {
                Kind::Deal => {
                    "(to_jsonb(e)||jsonb_build_object('stage_name',st.name,'owner_name',u.name,'company_name',co.name,'contact_name',c.name))::text"
                }
                Kind::Contact if can(user, SECTION_BASE) => {
                    "(to_jsonb(e)||jsonb_build_object('owner_name',u.name,'company_name',(SELECT name FROM companies WHERE id=e.company_id AND deleted_at IS NULL)))::text"
                }
                _ => "(to_jsonb(e)||jsonb_build_object('owner_name',u.name))::text",
            }
        } else if deleted {
            "jsonb_build_object('id',e.id,'name',e.name,'deleted_at',e.deleted_at)::text"
        } else if count && kind == Kind::Deal {
            "(to_jsonb(e)||jsonb_build_object('pipeline_id',st.pipeline_id,'stage_name',st.name,'stage_kind',st.kind,'stage_color',st.color,'pipeline_name',p.name,'owner_name',u.name,
              'contact_name',c.name,'company_name',co.name,
              'contact_names',(SELECT string_agg(cc.name,' ' ORDER BY dc.created_at,dc.contact_id) FROM deal_contacts dc JOIN contacts cc ON cc.id=dc.contact_id AND cc.deleted_at IS NULL WHERE dc.deal_id=e.id),
              'contact_count',(SELECT count(*) FROM deal_contacts dc JOIN contacts cc ON cc.id=dc.contact_id AND cc.deleted_at IS NULL WHERE dc.deal_id=e.id),
              'custom_values',CASE WHEN $11 THEN coalesce((SELECT jsonb_object_agg(cv.field_id,cv.value)::text FROM custom_field_values cv JOIN custom_fields cf ON cf.id=cv.field_id AND cf.entity_type='deal' AND cf.api_only=0 WHERE cv.entity_id=e.id),'{}') ELSE '{}' END,
              'last_communication_kind',CASE WHEN $12 THEN (SELECT m.kind FROM deal_communications m WHERE m.deal_id=e.id ORDER BY m.id DESC LIMIT 1) END,
              'last_communication_text',CASE WHEN $12 THEN (SELECT left(coalesce(nullif(m.subject,''),m.body),160) FROM deal_communications m WHERE m.deal_id=e.id ORDER BY m.id DESC LIMIT 1) END))::text"
        } else if count {
            "(to_jsonb(e)-'notes'-'duplicate_ok'-'merged_into')::text"
        } else if exact.is_some() {
            "(to_jsonb(e)||jsonb_build_object('owner_name',(SELECT name FROM users WHERE id=e.owner_id)))::text"
        } else if kind == Kind::Deal {
            "jsonb_build_object('id',e.id,'name',e.name,'stage_id',e.stage_id,'price',e.price,'owner_id',e.owner_id)::text"
        } else {
            "jsonb_build_object('id',e.id,'name',e.name,'owner_id',e.owner_id)::text"
        };
        let range = if exact.is_some() {
            "e.id=$4"
        } else {
            "e.id>$4"
        };
        let mut constraints = String::new();
        let mut extra = "";
        let mut doc = String::new();
        let mut sorted = None;
        if export && kind != Kind::Deal {
            extra = "LEFT JOIN users u ON u.id=e.owner_id";
        }
        if (count || export) && kind == Kind::Deal {
            extra = "JOIN stages st ON st.id=e.stage_id JOIN pipelines p ON p.id=st.pipeline_id LEFT JOIN users u ON u.id=e.owner_id LEFT JOIN contacts c ON c.id=e.contact_id AND c.deleted_at IS NULL LEFT JOIN companies co ON co.id=e.company_id AND co.deleted_at IS NULL";
            if let Some(q) = params {
                let (cond, data) = filters::compile(q, user)?;
                constraints.push_str(&cond.replace("FILTER_DOC", "($10::text::jsonb)"));
                doc = data;
                sorted = filters::order(q, details);
            }
            constraints.push_str(
                " AND ($7 IS NULL OR st.pipeline_id=$7) AND ($8 IS NULL OR e.stage_id=$8)",
            );
        }
        if let Some(filter) = global {
            filter.apply(kind, &mut constraints, &mut doc);
        }
        if candidates {
            let fields = match kind {
                Kind::Deal => "e.name",
                Kind::Contact => {
                    "e.name||' '||e.phone||' '||e.work_phone||' '||e.email||' '||e.email2||' '||e.email3"
                }
                Kind::Company => "e.name||' '||e.phone||' '||e.email||' '||e.email2||' '||e.email3",
            };
            if search.bytes().all(|c| c.is_ascii_digit()) {
                constraints.push_str(match kind {
                    Kind::Contact => " AND (e.phone<>'' OR e.work_phone<>'')",
                    Kind::Company => " AND e.phone<>''",
                    Kind::Deal => " AND false",
                });
            }
            constraints.push_str(&format!(" AND crm67_grams({fields}) && crm67_grams($9)"));
        } else if !search.is_empty() && !(kind == Kind::Deal && params.is_some()) {
            // Hidden phones and email addresses must not become searchable through result counts.
            if !details {
                return Ok((vec![], 0));
            }
            let expression = match kind {
                Kind::Deal => "concat_ws(' ',e.name,e.tags,e.source)",
                Kind::Company => {
                    "concat_ws(' ',e.name,e.phone,e.email,e.email2,e.email3,e.website,e.tags)"
                }
                Kind::Contact if can(user, SECTION_BASE) => {
                    "concat_ws(' ',e.name,e.phone,e.work_phone,e.email,e.email2,e.email3,e.tags,(SELECT name FROM companies WHERE id=e.company_id AND deleted_at IS NULL))"
                }
                Kind::Contact => {
                    "concat_ws(' ',e.name,e.phone,e.work_phone,e.email,e.email2,e.email3,e.tags)"
                }
            };
            let expression = if can(user, SECTION_BASE) || kind == Kind::Deal {
                format!(
                    "concat_ws(' ',{expression},(SELECT string_agg(cv.value,' ') FROM custom_field_values cv JOIN custom_fields cf ON cf.id=cv.field_id WHERE cv.entity_id=e.id AND cf.entity_type='{name}' AND cf.api_only=0))"
                )
            } else {
                expression.to_owned()
            };
            let variants = if global.is_some_and(|g| g.digit_variants) {
                format!(
                    " AND NOT EXISTS(SELECT FROM regexp_matches(w,'[0-9]{{4,}}','g') AS num WHERE strpos({expression},num[1])>0)"
                )
            } else {
                String::new()
            };
            constraints.push_str(&format!(" AND NOT EXISTS(SELECT FROM regexp_split_to_table(replace(crm67_lower($9),'ё','е'),'[[:space:]]+') w WHERE strpos(replace(crm67_lower({expression}),'ё','е'),w)=0 AND (translate(w,'.-@','')='' OR strpos(translate(replace(crm67_lower({expression}),'ё','е'),'.-@',''),translate(w,'.-@',''))=0){variants})"));
        }
        let order = if let Some(ref sort) = sorted {
            sort.as_str()
        } else if global.is_some() && kind == Kind::Deal {
            "st.kind<>'active',e.updated_at DESC,e.id DESC"
        } else if global.is_some() && details {
            "crm67_lower(e.name) COLLATE \"C\",e.id"
        } else if kind == Kind::Deal && board {
            "coalesce(e.board_position,-e.id),e.updated_at DESC,e.id DESC"
        } else {
            "e.id"
        };
        let total = if count && !candidates {
            "count(*) OVER()"
        } else {
            "0::bigint"
        };
        // A contact can belong to another employee's company even when the contact is visible.
        let company_visible = if kind != Kind::Contact || can(user, SECTION_BASE) || deleted {
            "true"
        } else if user.role_kind == "guest" {
            "EXISTS(SELECT FROM visible v WHERE v.company_id=e.company_id)"
        } else {
            "(EXISTS(SELECT FROM companies co WHERE co.id=e.company_id AND co.deleted_at IS NULL AND co.owner_id=$3) OR EXISTS(SELECT FROM visible v WHERE v.company_id=e.company_id))"
        };
        let sql = format!(
            "WITH visible AS {materialize} (SELECT {projection} FROM deals d {join} WHERE d.deleted_at {deals_live} {owners}),
            types AS (SELECT $1::bigint[], $2::bigint[], $3::bigint,$7::bigint,$8::bigint,$9::text,$10::text,$11::boolean,$12::boolean)
            SELECT {fields},{total},{company_visible} FROM {source} e {extra} WHERE {range} AND e.deleted_at {live} AND {predicate} {constraints}
            ORDER BY {order} LIMIT $5 OFFSET $6"
        );
        let raw: Vec<(String, i64, bool)> = query_as(&sql)
            .bind(people)
            .bind(pipes)
            .bind(user.id)
            .bind(exact.unwrap_or(after))
            .bind(i64::from(limit.min(200)))
            .bind(offset)
            .bind(pipeline)
            .bind(stage)
            .bind(search)
            .bind(doc)
            .bind(details)
            .bind(notes)
            .fetch_all(&mut *self.tx)
            .await?;
        let n = raw.first().map_or(0, |r| r.1);
        let rows = raw
            .into_iter()
            .map(|(text, _, company_visible)| -> Result<Value> {
                let mut row: Value = serde_json::from_str(&text)?;
                if !company_visible && row.get("company_id").is_some() {
                    row["company_id"] = Value::Null;
                    row["company_name"] = Value::Null;
                }
                if !details {
                    for key in ["phone", "work_phone", "email", "email2", "email3"] {
                        if row.get(key).is_some() {
                            row[key] = json!("");
                        }
                    }
                    for key in [
                        "name",
                        "company_name",
                        "contact_name",
                        "contact_names",
                        "last_communication_text",
                        "first_name",
                        "last_name",
                        "notes",
                        "description",
                        "address",
                        "website",
                        "position",
                        "tags",
                        "source",
                        "loss_reason",
                    ] {
                        if let Some(s) = row[key].as_str() {
                            row[key] = json!(crm_core::sql::mask(s));
                        }
                    }
                }
                if export && !notes {
                    row["description"] = json!("");
                }
                if !notes && row.get("notes").is_some() {
                    row["notes"] = json!("")
                }
                Ok(row)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok((rows, n))
    }

    /// Missing, deleted and invisible records have the same result.
    pub async fn sales_card(&mut self, kind: Kind, id: i64) -> Result<Option<Value>> {
        let Some(mut row) = self.sales_rows(kind, 0, 1, Some(id)).await?.pop() else {
            return Ok(None);
        };
        let user = self.user().ok_or("Нужен вход в систему")?;
        let details = can(user, SEE_CONTACT_DETAILS);
        let custom:Vec<(i64,String,String)>=query_as(
            "SELECT f.id,f.name,v.value FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id
             WHERE v.entity_id=$1 AND f.entity_type=$2 ORDER BY f.sort_order,f.id")
            .bind(id).bind(kind.names().1).fetch_all(&mut *self.tx).await?;
        row["fields"] = Value::Array(
            custom
                .into_iter()
                .filter(|(_, name, _)| details || !crm_core::access::messenger(name))
                .map(|(field, name, value)| {
                    let value = if details {
                        value
                    } else {
                        crm_core::sql::mask(&value)
                    };
                    json!({"id":field,"name":name,"value":value})
                })
                .collect(),
        );
        if kind == Kind::Deal {
            let mut custom_values = json!({});
            for field in row["fields"].as_array().into_iter().flatten() {
                custom_values[field["id"].to_string()] = field["value"].clone();
            }
            row["custom_values"] = json!(custom_values.to_string());
            let contacts: Vec<i64> = query_scalar(
                "SELECT c.id FROM deal_contacts l JOIN contacts c ON c.id=l.contact_id
                WHERE l.deal_id=$1 AND c.deleted_at IS NULL ORDER BY (c.id=(SELECT contact_id FROM deals WHERE id=$1)) DESC,l.created_at,c.id",
            )
            .bind(id)
            .fetch_all(&mut *self.tx)
            .await?;
            row["contact_ids"] = json!(contacts);
            let (items, n, twin) = self.related_rows(id, 100, 0).await?;
            row["related_deals"] = json!(items);
            row["related_total"] = json!(n);
            row["open_twin"] = twin;
        }
        Ok(Some(row))
    }

    pub async fn field_history(&mut self, deal: i64, before: Option<i64>) -> Result<Vec<Value>> {
        let user = self.user().ok_or("Нужен вход в систему")?;
        if !can(user, SEE_NOTES) {
            return Ok(vec![]);
        }
        let details = can(user, SEE_CONTACT_DETAILS);
        if self
            .sales_rows(Kind::Deal, 0, 1, Some(deal))
            .await?
            .is_empty()
        {
            return Ok(vec![]);
        }
        // A deleted custom field no longer has a name to check for hidden messenger handles.
        let rows: Vec<String> = query_scalar(
            "SELECT to_jsonb(h)::text FROM deal_field_history h
             WHERE deal_id=$1 AND ($2::bigint IS NULL OR id<$2)
             AND ($3 OR field NOT LIKE 'custom:%') ORDER BY id DESC LIMIT 100",
        )
        .bind(deal)
        .bind(before)
        .bind(details)
        .fetch_all(&mut *self.tx)
        .await?;
        rows.iter()
            .map(|text| {
                let mut row: Value = serde_json::from_str(text)?;
                if !details
                    && matches!(row["field"].as_str(), Some("name" | "tags" | "loss_reason"))
                {
                    for key in ["old_value", "new_value"] {
                        if let Some(s) = row[key].as_str() {
                            row[key] = json!(crm_core::sql::mask(s))
                        }
                    }
                }
                Ok(row)
            })
            .collect()
    }

    pub async fn stage_history(&mut self, deal: i64, before: Option<i64>) -> Result<Vec<Value>> {
        let user = self.user().ok_or("Нужен вход в систему")?;
        if !can(user, SEE_NOTES) {
            return Ok(vec![]);
        }
        let pipes = user.pipeline_ids.clone();
        if self
            .sales_rows(Kind::Deal, 0, 1, Some(deal))
            .await?
            .is_empty()
        {
            return Ok(vec![]);
        }
        let raw:Vec<String>=query_scalar("SELECT to_jsonb(h)::text FROM deal_stage_history h
            WHERE deal_id=$1 AND ($2::bigint IS NULL OR id<$2)
            AND ($3::bigint[] IS NULL OR (to_pipeline_id=ANY($3) AND (from_pipeline_id IS NULL OR from_pipeline_id=ANY($3))))
            ORDER BY id DESC LIMIT 100").bind(deal).bind(before).bind(pipes).fetch_all(&mut *self.tx).await?;
        raw.iter().map(|s| Ok(serde_json::from_str(s)?)).collect()
    }
}

impl Accounts {
    /// Browser operation on an existing live deal. The write and its audit entries commit together.
    pub async fn update_deal(
        &self,
        h: &HeaderMap,
        id: i64,
        stage: i64,
        price: i64,
        reason: &str,
    ) -> Result<()> {
        self.save_sales(
            h,
            Kind::Deal,
            Some(id),
            &json!({
                "stage_id":stage,"price":price,"loss_reason":reason
            }),
        )
        .await
        .map(drop)
    }
}

mod bridge;
mod bulk;
mod copy;
mod csv;
mod dialogs;
mod filters;
mod history;
mod inbox;
mod links;
mod mail;
mod mailings;
mod mcp;
mod notices;
mod options;
mod outbound;
mod plans;
mod relocation;
mod send_mail;
mod tags;
mod tasks;
mod templates;
mod timeline;
mod undo;
mod workspace;
mod write;

impl Accounts {
    pub async fn trash_sales(
        &self,
        h: &HeaderMap,
        kind: Kind,
        id: i64,
        restore: bool,
    ) -> Result<()> {
        self.trash_action(h, kind, id, restore, None)
            .await
            .map(|_| ())
    }
    pub async fn trash_action(
        &self,
        h: &HeaderMap,
        kind: Kind,
        id: i64,
        restore: bool,
        reason: Option<&str>,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let right = match (kind, restore) {
            (Kind::Deal, true) => DEALS_CREATE,
            (Kind::Deal, false) => DEALS_DELETE,
            (_, true) => CONTACTS_CREATE,
            (_, false) => CONTACTS_DELETE,
        };
        let route = Declaration::need(&[right]).with_handler(());
        let (table, _) = kind.names();
        let method = if restore {
            Method::POST
        } else {
            Method::DELETE
        };
        let mut r = self
            .request(h, &method, &format!("/api/{table}"), "local", &route)
            .await?;
        r.user().ok_or("Нет прав")?;
        if !restore {
            r.require_visible(kind, id).await?;
        }
        let before = r.watch(table, id).await?;
        if kind == Kind::Deal
            && !restore
            && let Some(reason) = reason
        {
            let reason = reason.trim();
            if reason.is_empty() || reason == "Без причины" || reason.encode_utf16().count() > 255
            {
                return Err("Укажите причину закрытия".into());
            }
            query("SELECT set_config('crm67.actor',$1,true)")
                .bind(r.user().ok_or("Нет прав")?.id.to_string())
                .execute(&mut *r.tx)
                .await?;
            query("UPDATE deals SET loss_reason=$1 WHERE id=$2")
                .bind(reason)
                .bind(id)
                .execute(&mut *r.tx)
                .await?;
        }
        r.trash_record(kind, id, restore).await?;
        let undo = r
            .single_undo(
                table,
                before,
                if restore {
                    "Запись восстановлена из корзины"
                } else {
                    "Запись перемещена в корзину"
                },
            )
            .await?;
        r.tx.commit().await?;
        Ok(json!({"ok":true,"undo":undo}))
    }
}
impl Request {
    async fn trash_record(&mut self, kind: Kind, id: i64, restore: bool) -> Result<()> {
        let r = self;
        let (table, label) = kind.names();
        let me = r.user().ok_or("Нет прав")?.id;
        if r.select_sales(
            kind,
            Selection {
                exact: Some(id),
                deleted: restore,
                limit: 1,
                ..Default::default()
            },
        )
        .await?
        .0
        .is_empty()
        {
            return Err("Запись не найдена".into());
        }
        query("SELECT set_config('crm67.actor',$1,true)")
            .bind(me.to_string())
            .execute(&mut *r.tx)
            .await?;
        let guard = if kind == Kind::Deal {
            ""
        } else {
            "AND merged_into IS NULL"
        };
        let raw:String=query_scalar(&format!("UPDATE {table} e SET deleted_at=CASE WHEN $2 THEN NULL ELSE now() END WHERE id=$1 {guard} RETURNING to_jsonb(e)::text"))
            .bind(id).bind(restore).fetch_optional(&mut *r.tx).await?.ok_or("Запись не найдена")?;
        let event = if restore {
            "Запись восстановлена из корзины"
        } else {
            "Запись перемещена в корзину"
        };
        if kind == Kind::Deal {
            query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
                .bind(id)
                .bind(me)
                .bind(event)
                .execute(&mut *r.tx)
                .await?;
        } else {
            if restore {
                r.index_entity(kind, id, &serde_json::from_str(&raw)?)
                    .await?
            } else {
                query("DELETE FROM entity_keys WHERE kind=$1 AND entity_id=$2")
                    .bind(label)
                    .bind(id)
                    .execute(&mut *r.tx)
                    .await?;
            }
            query("INSERT INTO entity_activity(entity_type,entity_id,user_id,event) VALUES($1,$2,$3,$4)").bind(label).bind(id).bind(me).bind(event).execute(&mut *r.tx).await?;
        }

        Ok(())
    }
}
pub mod files;
mod lists;
mod reports;
mod rules;
mod settings;

mod views;

mod duplicates;

mod forms;

mod v1;
mod v4;

impl Accounts {
    pub async fn export_page(&self, h: &HeaderMap, kind: Kind, after: i64) -> Result<Vec<Value>> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let right = if kind == Kind::Deal {
            DEALS_EXPORT
        } else {
            CONTACTS_EXPORT
        };
        let route = Declaration::need(&[right]).with_handler(());
        let mut r = self
            .request(h, &Method::GET, "/api/export", "local", &route)
            .await?;
        r.user().ok_or("Нет прав")?;
        let (rows, _) = r
            .select_sales(
                kind,
                Selection {
                    after,
                    limit: 200,
                    export: true,
                    ..Default::default()
                },
            )
            .await?;
        Ok(rows)
    }
}
