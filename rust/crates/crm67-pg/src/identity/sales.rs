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
        let short_list =
            exact.is_none() && restricted && kind != Kind::Deal && !can(user, SECTION_BASE);
        let source = if kind == Kind::Deal { "visible" } else { table };
        let materialize = if short_list {
            "MATERIALIZED"
        } else {
            "NOT MATERIALIZED"
        };
        let projection = if short_list {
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
                    "SELECT id FROM {table} WHERE owner_id=$3 AND deleted_at IS NULL"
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
        let fields = if exact.is_some() {
            "to_jsonb(e)::text"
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
        let sql = format!(
            "WITH visible AS {materialize} (SELECT {projection} FROM deals d {join} WHERE d.deleted_at IS NULL {owners}),
            types AS (SELECT $1::bigint[], $2::bigint[], $3::bigint)
            SELECT {fields} FROM {source} e WHERE {range} AND e.deleted_at IS NULL AND {predicate}
            ORDER BY e.id LIMIT $5"
        );
        let raw: Vec<String> = query_scalar(&sql)
            .bind(people)
            .bind(pipes)
            .bind(user.id)
            .bind(exact.unwrap_or(after))
            .bind(i64::from(limit.min(200)))
            .fetch_all(&mut *self.tx)
            .await?;
        raw.into_iter()
            .map(|text| {
                let mut row: Value = serde_json::from_str(&text)?;
                if !details {
                    for key in ["phone", "work_phone", "email", "email2", "email3"] {
                        if row.get(key).is_some() {
                            row[key] = json!("");
                        }
                    }
                    for key in [
                        "name",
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
                if !notes && row.get("notes").is_some() {
                    row["notes"] = json!("")
                }
                Ok(row)
            })
            .collect()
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
            let contacts: Vec<i64> = query_scalar(
                "SELECT c.id FROM deal_contacts l JOIN contacts c ON c.id=l.contact_id
                WHERE l.deal_id=$1 AND c.deleted_at IS NULL ORDER BY l.created_at,c.id",
            )
            .bind(id)
            .fetch_all(&mut *self.tx)
            .await?;
            row["contact_ids"] = json!(contacts);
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
        if h.contains_key(http::header::AUTHORIZATION)
            || !(0..9_007_199_254_740_992).contains(&price)
        {
            return Err("Недопустимый запрос".into());
        }
        let route = Declaration::need(&[DEALS_EDIT]).with_handler(());
        let mut req = self
            .request(
                h,
                &Method::PATCH,
                &format!("/api/deals/{id}"),
                "local",
                &route,
            )
            .await?;
        let user = req.user().ok_or("Недостаточно прав")?;
        let actor = user.id;
        let pipes = user.pipeline_ids.clone();
        if req.sales_rows(Kind::Deal, 0, 1, Some(id)).await?.is_empty() {
            return Err("Сделка не найдена".into());
        }
        let kind:String=query_scalar("SELECT s.kind FROM stages s JOIN pipelines p ON s.pipeline_id=p.id
            WHERE s.id=$1 AND p.archived_at IS NULL AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2)) FOR SHARE OF s,p")
            .bind(stage).bind(pipes).fetch_optional(&mut *req.tx).await?.ok_or("Этап не найден")?;
        let reason = if kind == "lost" {
            let text = reason.trim_matches(crm_core::space);
            if text.is_empty() || text == "Без причины" || text.encode_utf16().count() > 120
            {
                return Err("Укажите причину отказа".into());
            }
            text
        } else {
            ""
        };
        query("SELECT set_config('crm67.actor',$1,true)")
            .bind(actor.to_string())
            .execute(&mut *req.tx)
            .await?;
        query(
            "UPDATE deals SET stage_id=$1,price=$2,loss_reason=$3,
            board_position=CASE WHEN stage_id=$1 THEN board_position ELSE NULL END WHERE id=$4",
        )
        .bind(stage)
        .bind(price)
        .bind(reason)
        .bind(id)
        .execute(&mut *req.tx)
        .await?;
        req.tx.commit().await?;
        Ok(())
    }
}
