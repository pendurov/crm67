// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Accounts {
    pub async fn copy_pipeline(
        &self,
        h: &HeaderMap,
        id: i64,
        b: &Value,
        preview: bool,
    ) -> Result<Value> {
        let token = h.contains_key(http::header::AUTHORIZATION);
        let route = Declaration::need(&[SETTINGS_PIPELINES, DEALS_CREATE]).with_handler(());
        let mut r = self
            .request(h, &Method::POST, "/api/pipelines", "local", &route)
            .await?;
        let actor = r
            .user()
            .filter(|u| u.role_kind == "owner" && u.pipeline_ids.is_none())
            .ok_or("Нет прав")?
            .id;
        if token {
            r.mcp_key()?;
            if !preview && let Some(previous) = r.prior_copy(&format!("pipeline/{id}"), b).await? {
                return Ok(previous);
            }
        }
        let owner = match &b["owner_id"] {
            Value::Null => None,
            s if s == "source" => None,
            v => Some(
                v.as_i64()
                    .or_else(|| v.as_str()?.parse().ok())
                    .ok_or("Проверьте ответственного")?,
            ),
        };
        if owner.is_some() {
            r.check_owner(Kind::Deal, owner).await?
        }
        let assign = !matches!(&b["assign"],v if v==false || v=="false" || v=="0" || v==0);
        let db = &mut *r.tx;
        let source: String = query_scalar("SELECT name FROM pipelines WHERE id=$1 FOR SHARE")
            .bind(id)
            .fetch_optional(&mut *db)
            .await?
            .ok_or("Запись не найдена")?;
        let stages: Vec<(i64, String, String)> = query_as(
            "SELECT id,name,kind FROM stages WHERE pipeline_id=$1 ORDER BY sort_order,id FOR SHARE",
        )
        .bind(id)
        .fetch_all(&mut *db)
        .await?;
        let first = stages
            .iter()
            .find(|s| s.2 == "active")
            .ok_or("Проверьте рабочие этапы")?;
        let stage_ids: Vec<i64> = stages.iter().map(|s| s.0).collect();
        let (count, owners, deals) = if preview {
            let (count,owners):(i64,Vec<i64>)=query_as(
                "SELECT count(*),coalesce(array_agg(DISTINCT owner_id) FILTER (WHERE owner_id IS NOT NULL),'{}')
                 FROM deals WHERE stage_id=ANY($1) AND deleted_at IS NULL")
                .bind(stage_ids).fetch_one(&mut *db).await?;
            (count, owners, Vec::new())
        } else {
            let rows:Vec<(i64,Option<i64>)>=query_as("SELECT id,owner_id FROM deals WHERE stage_id=ANY($1) AND deleted_at IS NULL ORDER BY id LIMIT 10001 FOR SHARE").bind(stage_ids).fetch_all(&mut *db).await?;
            let owners = rows.iter().filter_map(|(_, owner)| *owner).collect();
            let deals = rows.iter().map(|(id, _)| *id).collect();
            (rows.len() as i64, owners, deals)
        };
        let hidden:Vec<(i64,String)>=query_as("SELECT u.id,u.name FROM users u JOIN roles r ON r.id=u.role_id
          WHERE (u.id=$1 OR ($1 IS NULL AND u.id=ANY($2)))
          AND u.disabled_at IS NULL AND r.kind<>'owner' AND (r.kind='guest' OR r.pipeline_scope<>'all')
          AND NOT ($3 AND EXISTS (SELECT FROM user_pipelines WHERE user_id=u.id AND pipeline_id=$4))
          ORDER BY crm67_lower(u.name),u.id").bind(owner).bind(owners).bind(assign).bind(id).fetch_all(&mut *db).await?;
        let hidden: Vec<Value> = hidden
            .into_iter()
            .map(|(id, name)| json!({"id":id,"name":name}))
            .collect();
        if preview {
            return Ok(json!({"count":count,"stage":first.1,"hidden":hidden}));
        }
        if deals.len() > 10000 {
            return Err("Проверьте размер воронки, предел 10 000 сделок".into());
        }
        let name = if b["name"].is_null() {
            let mut name = source;
            while name.encode_utf16().count() > 112 {
                name.pop();
            }
            format!("{name} (копия)")
        } else {
            b["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 120)
                .ok_or("Укажите название")?
                .to_string()
        };
        let pipeline:i64=query_scalar("INSERT INTO pipelines(name,sort_order,group_id) SELECT $2,(SELECT coalesce(max(sort_order),0)+1 FROM pipelines),group_id FROM pipelines WHERE id=$1 RETURNING id").bind(id).bind(&name).fetch_one(&mut *db).await?;
        let mut target = None;
        for (old, _, _) in &stages {
            let new:i64=query_scalar("INSERT INTO stages(pipeline_id,name,color,sort_order,kind) SELECT $1,name,color,sort_order,kind FROM stages WHERE id=$2 RETURNING id").bind(pipeline).bind(old).fetch_one(&mut *db).await?;
            query("INSERT INTO report_stage_roles(stage_id,role) SELECT $1,role FROM report_stage_roles WHERE stage_id=$2").bind(new).bind(old).execute(&mut *db).await?;
            if *old == first.0 {
                target = Some(new)
            }
        }
        let stage = target.ok_or("Проверьте этап")?;
        query("INSERT INTO deal_card_layouts(pipeline_id,fields_json,show_avatar) SELECT $1,fields_json,show_avatar FROM deal_card_layouts WHERE pipeline_id=$2").bind(pipeline).bind(id).execute(&mut *db).await?;
        let assigned = if assign {
            query("WITH added AS (INSERT INTO user_pipelines(user_id,pipeline_id) SELECT user_id,$1 FROM user_pipelines WHERE pipeline_id=$2 RETURNING user_id)
              INSERT INTO access_activity(target_type,target_id,target_name,user_id,event)
              SELECT 'user',u.id,u.name,$3,u.name||' — добавлена воронка '||$4 FROM added a JOIN users u ON u.id=a.user_id")
              .bind(pipeline).bind(id).bind(actor).bind(&name).execute(&mut *db).await?.rows_affected()
        } else {
            0
        };
        query("SELECT set_config('crm67.actor',$1,true)")
            .bind(actor.to_string())
            .execute(&mut *db)
            .await?;
        let copied = query(include_str!("copy.sql"))
            .bind(deals)
            .bind(stage)
            .bind(owner)
            .bind(actor)
            .execute(&mut *db)
            .await?
            .rows_affected();
        let result = json!({"id":pipeline,"name":name,"stage_id":stage,"copied":copied,"assigned":assigned,"hidden":hidden});
        if token {
            r.finish_copy(b, &result).await?;
        }
        r.tx.commit().await?;
        Ok(result)
    }
}
