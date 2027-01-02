// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Request {
    pub async fn deal_tags(&mut self) -> Result<Value> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_CONTACT_DETAILS) {
            return Ok(json!([]));
        }
        let raw:String=query_scalar(
 "WITH tags AS (SELECT d.id,trim(t.name) name,crm67_lower(trim(t.name)) k FROM deals d JOIN stages s ON s.id=d.stage_id CROSS JOIN LATERAL unnest(string_to_array(d.tags,',')) t(name)
 WHERE d.deleted_at IS NULL AND trim(t.name)<>'' AND ($1::bigint[] IS NULL OR d.owner_id=ANY($1)) AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2))),
 stats AS (SELECT k,(array_agg(name ORDER BY id,name))[1] name,count(DISTINCT id) n FROM tags GROUP BY k)
 SELECT coalesce(jsonb_agg(jsonb_build_object('name',name,'count',n,'color',coalesce(c.color,'')) ORDER BY n DESC,k),'[]')::text FROM stats LEFT JOIN tag_colors c ON c.tag_key=k").bind(people).bind(u.pipeline_ids.clone()).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
}

impl Accounts {
    pub async fn change_tags(&self, h: &HeaderMap, remove: bool, b: &Value) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_PIPELINES]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/deal-tags", "local", &route)
            .await?;
        if r.user().is_none() {
            return Err("Нет прав".into());
        }
        let people = r.people().await?;
        let u = r.user().ok_or("Нет прав")?;
        if !can(u, SEE_CONTACT_DETAILS) {
            return Err("Нет прав".into());
        }
        let me = u.id;
        let pipes = u.pipeline_ids.clone();
        let read = |k: &str| {
            b[k].as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains(',') && s.encode_utf16().count() <= 100)
                .ok_or("Укажите тег")
        };
        let from = read(if remove { "tag" } else { "from" })?;
        let to = if remove { "" } else { read("to")? };
        let event = if remove {
            format!("Тег «{from}» удалён")
        } else {
            format!("Тег «{from}» переименован в «{to}»")
        };
        let key = from.to_lowercase();
        let changed=query(
 "WITH matching AS (SELECT d.id,d.tags FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.deleted_at IS NULL
 AND ($1::bigint[] IS NULL OR d.owner_id=ANY($1)) AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2))
 AND EXISTS(SELECT FROM unnest(string_to_array(d.tags,',')) part WHERE crm67_lower(trim(part))=$3) FOR UPDATE OF d),
 parts AS (SELECT id,pos,CASE WHEN crm67_lower(trim(tag))=$3 THEN $4 ELSE trim(tag) END label
 FROM matching CROSS JOIN LATERAL unnest(string_to_array(tags,',')) WITH ORDINALITY t(tag,pos)),
 unique_tags AS (SELECT DISTINCT ON(id,crm67_lower(label)) id,pos,label FROM parts WHERE label<>'' ORDER BY id,crm67_lower(label),pos),
 changed AS (UPDATE deals d SET tags=left(coalesce((SELECT string_agg(label,', ' ORDER BY pos) FROM unique_tags WHERE id=d.id),''),1000) FROM matching m WHERE d.id=m.id RETURNING d.id)
 INSERT INTO activity(deal_id,user_id,event) SELECT id,$5,$6 FROM changed")
 .bind(people).bind(pipes).bind(&key).bind(to).bind(me).bind(event).execute(&mut *r.tx).await?.rows_affected();
        if changed > 0 && key != to.to_lowercase() {
            if !remove {
                query("INSERT INTO tag_colors(tag_key,color) SELECT $1,color FROM tag_colors WHERE tag_key=$2 ON CONFLICT DO NOTHING").bind(to.to_lowercase()).bind(&key).execute(&mut *r.tx).await?;
            }
            query("DELETE FROM tag_colors WHERE tag_key=$1 AND NOT EXISTS(SELECT FROM deals d CROSS JOIN LATERAL unnest(string_to_array(d.tags,',')) tag WHERE crm67_lower(trim(tag))=$1)").bind(key).execute(&mut *r.tx).await?;
        }
        let tags = r.deal_tags().await?;
        r.tx.commit().await?;
        Ok(json!({"changed":changed,"tags":tags}))
    }
}
