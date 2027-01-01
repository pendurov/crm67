// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

pub(super) struct Next {
    pub token: String,
    pub filter: String,
    pub id: i64,
}

impl Request {
    pub(super) async fn communication_feed(
        &mut self,
        key: i64,
        path: &str,
        q: &[(String, String)],
    ) -> Result<(Reply, Option<Next>)> {
        let arg = |k: &str| q.iter().find(|p| p.0 == k).map(|p| p.1.as_str());
        let num = |k: &str| arg(k).map(number).transpose();
        let limit = num("limit")?.unwrap_or(50).min(100);
        let mut seen = std::collections::BTreeSet::new();
        for (k, _) in q {
            if !matches!(
                k.as_str(),
                "limit"
                    | "before_id"
                    | "cursor"
                    | "filter[lead_id]"
                    | "filter[contact_id]"
                    | "filter[unsorted_id]"
                    | "filter[created_at][from]"
                    | "filter[created_at][to]"
                    | "filter[kind]"
            ) || !seen.insert(k)
            {
                return Err(BAD.into());
            }
        }
        let (column, id, table) = match (
            num("filter[lead_id]")?,
            num("filter[contact_id]")?,
            num("filter[unsorted_id]")?,
        ) {
            (Some(n), None, None) => ("deal_id", Some(n), "deals"),
            (None, Some(n), None) => ("contact_id", Some(n), "contacts"),
            (None, None, Some(n)) => ("inbox_lead_id", Some(n), "inbox_leads"),
            (None, None, None) => ("deal_id", None, ""),
            _ => return Err(BAD.into()),
        };
        let kind = arg("filter[kind]").unwrap_or("");
        if !matches!(kind, "" | "call" | "message" | "email") {
            return Err(BAD.into());
        }
        let start = num("filter[created_at][from]")?;
        let end = num("filter[created_at][to]")?;
        if id.is_none() {
            let now = SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs() as i64;
            let span = end.unwrap_or(now) - start.ok_or(BAD)?;
            if !(0..=31 * 86400).contains(&span) || arg("before_id").is_some() {
                return Err(BAD.into());
            }
        } else {
            let live = if table == "inbox_leads" {
                ""
            } else {
                " AND deleted_at IS NULL"
            };
            query(&format!("SELECT id FROM {table} WHERE id=$1{live}"))
                .bind(id)
                .fetch_optional(&mut *self.tx)
                .await?
                .ok_or(MISSING)?;
        }
        let fingerprint = auth::hash(&json!([column, id, kind, start, end]).to_string());
        let mut before = num("before_id")?;
        if let Some(token) = arg("cursor") {
            if before.is_some() {
                return Err(BAD.into());
            }
            before=Some(query_scalar("SELECT message_id FROM crm67_cursors WHERE token_hash=$1 AND key_id=$2 AND filter_hash=$3 AND expires_at>now()")
 .bind(auth::hash(token)).bind(key).bind(&fingerprint).fetch_optional(&mut *self.tx).await?.ok_or(BAD)?);
        }
        if let Some(n) = before {
            query(&format!("SELECT id FROM deal_communications WHERE id=$1 AND ($2::bigint IS NULL OR {column}=$2) AND chat_id IS NULL")).bind(n).bind(id).fetch_optional(&mut *self.tx).await?.ok_or(BAD)?;
        }
        let order = if id.is_none() {
            "crm67_due(c.created_at) DESC,c.id DESC"
        } else {
            "c.id DESC"
        };
        let prior = if id.is_none() {
            "(crm67_due(c.created_at),c.id)<((SELECT crm67_due(created_at) FROM deal_communications WHERE id=$3),$3)"
        } else {
            "c.id<$3"
        };
        let raw:Vec<String>=query_scalar(&format!(
 "SELECT jsonb_build_object('id',c.id,'kind',c.kind,'direction',c.direction,'channel',nullif(c.channel,''),'status',c.status,
 'created_at',floor(extract(epoch FROM crm67_due(c.created_at))),'duration_sec',c.duration_sec,'subject',nullif(c.subject,''),'text',c.body,
 'peer',nullif(c.peer,''),'error',nullif(c.error_text,''),'has_recording',coalesce(c.recording_url,'')<>'',
 'files',ARRAY(SELECT jsonb_build_object('name',v->'name','mime',v->'mime','size',v->'size') FROM jsonb_array_elements(c.external_files_json) v
 UNION ALL SELECT jsonb_build_object('name',a.filename,'mime',a.mime_type,'size',a.byte_size)
 FROM jsonb_array_elements_text(c.attachments_json) f JOIN attachments a ON a.id=f.value::bigint
 WHERE a.entity_type='deal' AND a.entity_id=c.deal_id),
 'is_important',c.important=1,'created_by',coalesce(c.user_id,0),'reply_to_id',c.reply_to_id,
 'seen_at',floor(extract(epoch FROM crm67_due(c.seen_at))),'integration_name',l.name,'lead_id',c.deal_id,'unsorted_id',c.inbox_lead_id,'contact_id',c.contact_id)::text
 FROM deal_communications c LEFT JOIN integration_links l ON l.id=c.integration_id
 WHERE c.chat_id IS NULL AND (c.deal_id IS NULL OR EXISTS(SELECT FROM deals d WHERE d.id=c.deal_id AND d.deleted_at IS NULL))
 AND ($1::bigint IS NULL OR c.{column}=$1) AND ($2='' OR c.kind=$2) AND ($3::bigint IS NULL OR {prior})
 AND ($4::bigint IS NULL OR extract(epoch FROM crm67_due(c.created_at))>=$4)
 AND ($5::bigint IS NULL OR extract(epoch FROM crm67_due(c.created_at))<$5+1::numeric)
 ORDER BY {order} LIMIT $6")).bind(id).bind(kind).bind(before).bind(start).bind(end).bind(limit+1).fetch_all(&mut *self.tx).await?;
        if raw.is_empty() {
            return Ok(((204, Value::Null), None));
        }
        let rows = raw
            .iter()
            .take(limit as usize)
            .map(|s| serde_json::from_str::<Value>(s))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let link = |token: Option<&str>| {
            let mut s = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in q {
                if token.is_none() || !matches!(k.as_str(), "before_id" | "cursor") {
                    s.append_pair(k, v);
                }
            }
            if let Some(t) = token {
                s.append_pair("cursor", t);
            }
            json!({"href":format!("{path}?{}",s.finish())})
        };
        let mut page = json!({"limit":limit,"next_cursor":null,"next_before_id":null});
        let mut links = json!({"self":link(None)});
        let mut next = None;
        if raw.len() > limit as usize {
            let n = rows.last().and_then(|v| v["id"].as_i64()).ok_or(BAD)?;
            let token = auth::url_token()?;
            links["next"] = link(Some(&token));
            page["next_cursor"] = json!(token);
            if id.is_some() {
                page["next_before_id"] = json!(n)
            }
            next = Some(Next {
                token,
                filter: fingerprint,
                id: n,
            })
        }
        Ok((
            (
                200,
                json!({"_page":page,"_links":links,"_embedded":{"communications":rows}}),
            ),
            next,
        ))
    }
}
