// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use std::collections::HashMap;

// A task can be visible through its assignee even when the deal itself is hidden.
const SCOPE: &str = "WITH visible AS NOT MATERIALIZED (
    SELECT d.id,d.contact_id,d.company_id,d.stage_id FROM deals d JOIN stages s ON s.id=d.stage_id
    WHERE d.deleted_at IS NULL AND ($1::bigint[] IS NULL OR d.owner_id=ANY($1))
    AND ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2))
), todo AS NOT MATERIALIZED (
    SELECT t.* FROM tasks t WHERE t.deleted_at IS NULL AND (
        ($3 AND (($1 IS NULL AND $2 IS NULL) OR EXISTS(SELECT FROM visible v WHERE v.id=t.deal_id)))
        OR (NOT $4 AND (t.owner_id=$5 OR ($3 AND t.owner_id=ANY($1)))))
)";

const RECORDS:&str=", links AS NOT MATERIALIZED (
            SELECT 'company' AS kind,company_id AS entity,id FROM visible WHERE company_id IS NOT NULL
            UNION ALL SELECT 'contact',contact_id,id FROM visible WHERE contact_id IS NOT NULL
            UNION ALL SELECT 'contact',l.contact_id,l.deal_id FROM deal_contacts l JOIN visible v ON v.id=l.deal_id
        ), records AS NOT MATERIALIZED (
            SELECT 'contact' AS _kind,id,name,company_id,owner_id,phone,email,position,'' AS website,tags,created_at FROM contacts WHERE deleted_at IS NULL
            UNION ALL SELECT 'company',id,name,NULL,owner_id,phone,email,'',website,tags,created_at FROM companies WHERE deleted_at IS NULL
        )";

impl Request {
    pub async fn task_facets(&mut self) -> Result<Value> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        let details = can(u, SEE_CONTACT_DETAILS);
        let sql=format!("{SCOPE}
            SELECT jsonb_build_object(
                'types',ARRAY(SELECT DISTINCT task_type FROM todo ORDER BY task_type),
                'authors',ARRAY(SELECT jsonb_build_object('id',u.id,'name',u.name) FROM users u WHERE u.id IN(SELECT created_by FROM todo) ORDER BY u.name),
                'stages',ARRAY(SELECT jsonb_build_object('id',s.id,'name',s.name,'pipeline_id',p.id,'pipeline_name',p.name)
                    FROM stages s JOIN pipelines p ON s.pipeline_id=p.id
                    WHERE s.id IN(SELECT v.stage_id FROM todo t JOIN visible v ON v.id=t.deal_id)
                    ORDER BY p.sort_order,s.sort_order))::text");
        let raw: String = query_scalar(&sql)
            .bind(people)
            .bind(u.pipeline_ids.clone())
            .bind(can(u, SEE_NOTES))
            .bind(u.role_kind == "guest")
            .bind(u.id)
            .fetch_one(&mut *self.tx)
            .await?;
        let mut v: Value = serde_json::from_str(&raw)?;
        if !details && let Some(types) = v["types"].as_array_mut() {
            for t in types {
                if let Some(s) = t.as_str() {
                    *t = json!(crm_core::sql::mask(s))
                }
            }
        }
        Ok(v)
    }
    pub async fn entity_columns(&mut self, kind: &str) -> Result<Value> {
        let me = self.user().ok_or("Нет прав")?.id;
        let raw: Option<String> = query_scalar(
            "SELECT columns_json::text FROM entity_list_columns WHERE user_id=$1 AND kind=$2",
        )
        .bind(me)
        .bind(kind)
        .fetch_optional(&mut *self.tx)
        .await?;
        let columns = match raw {
            Some(s) => serde_json::from_str::<Value>(&s)?,
            None if kind == "company" => json!(["name", "owner", "phone", "email"]),
            None => json!(["name", "company", "owner", "phone", "email"]),
        };
        Ok(json!({"columns":columns}))
    }
    pub async fn entities(&mut self, q: &HashMap<String, String>) -> Result<Value> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        let details = can(u, SEE_CONTACT_DETAILS);
        let arg = |k: &str| q.get(k).map_or("", String::as_str);
        let page = q
            .get("page")
            .map_or(Some(1), |s| s.parse::<i64>().ok())
            .filter(|n| (1..=100000).contains(n))
            .ok_or("Проверьте страницу")?;
        let size = q
            .get("page_size")
            .map_or(Some(50), |s| s.parse::<i64>().ok())
            .filter(|n| matches!(n, 25 | 50 | 100))
            .ok_or("Проверьте размер страницы")?;
        let owner = arg("owner_id");
        if !matches!(owner, "" | "unassigned") && !owner.parse::<i64>().is_ok_and(|v| v > 0) {
            return Err("Проверьте ответственного".into());
        }
        if !arg("created_to").is_empty() && arg("created_from") > arg("created_to") {
            return Err("Проверьте период".into());
        }
        if !matches!(arg("kind"), "contact" | "company" | "all")
            || !matches!(arg("preset"), "" | "overdue" | "no_tasks" | "no_deals")
        {
            return Err("Проверьте фильтр".into());
        }
        if !details && (!arg("q").is_empty() || !arg("tag").is_empty()) {
            return Err("Нет прав".into());
        }
        let sql=format!("{SCOPE}{RECORDS}, filtered AS MATERIALIZED (
            SELECT r._kind,r.id,r.created_at FROM records r
            WHERE ($6 OR (NOT $4 AND owner_id=$5) OR EXISTS(SELECT FROM links l WHERE l.kind=r._kind AND l.entity=r.id))
                AND ($7='all' OR r._kind=$7) AND ($8='' OR coalesce(r.owner_id::text,'unassigned')=$8)
                AND ($9='' OR strpos(crm67_lower(concat_ws(' ',r.name,r.phone,r.email,r.website,r.position,r.tags)),crm67_lower($9))>0
                OR EXISTS(SELECT FROM custom_field_values cv JOIN custom_fields cf ON cf.id=cv.field_id WHERE cv.entity_id=r.id AND cf.entity_type=r._kind AND cf.api_only=0 AND strpos(crm67_lower(cv.value),crm67_lower($9))>0))
                AND ($10='' OR EXISTS(SELECT FROM unnest(string_to_array(r.tags,',')) tag WHERE crm67_lower(trim(tag))=crm67_lower($10)))
                AND ($11='' OR r.created_at>=crm67_due($11)) AND ($12='' OR r.created_at<crm67_due($12)+interval '1 day')
                AND CASE $13 WHEN '' THEN true WHEN 'no_deals' THEN NOT EXISTS(SELECT FROM links l WHERE l.kind=r._kind AND l.entity=r.id)
                    ELSE ($13='overdue')=EXISTS(SELECT FROM todo t WHERE t.completed_at IS NULL AND ($13<>'overdue' OR crm67_due(t.due_at)<now())
                        AND ((r._kind='contact' AND t.contact_id=r.id) OR (r._kind='company' AND t.company_id=r.id)
                        OR t.deal_id IN(SELECT l.id FROM links l WHERE l.entity=r.id AND l.kind=r._kind))) END
        ), page AS (SELECT * FROM filtered ORDER BY created_at DESC,id DESC,_kind DESC LIMIT $14 OFFSET $15)
        SELECT (SELECT count(*) FROM filtered),coalesce(jsonb_agg(to_jsonb(r)||jsonb_build_object(
          'company_name',co.name,'owner_name',u.name,'custom_values',coalesce(
          (SELECT jsonb_object_agg(f.id,v.value)::text FROM custom_field_values v JOIN custom_fields f ON f.id=v.field_id
           WHERE f.entity_type=r._kind AND v.entity_id=r.id AND f.api_only=0 AND $16),'{{}}'))
          ORDER BY r.created_at DESC,r.id DESC,r._kind DESC),'[]')::text
          FROM page JOIN records r ON page.id=r.id AND page._kind=r._kind
          LEFT JOIN users u ON u.id=r.owner_id LEFT JOIN companies co ON co.id=r.company_id AND co.deleted_at IS NULL
          AND ($6 OR (NOT $4 AND co.owner_id=$5) OR EXISTS(SELECT FROM links l WHERE l.kind='company' AND l.entity=co.id))");
        let (total, raw): (i64, String) = query_as(&sql)
            .bind(people)
            .bind(u.pipeline_ids.clone())
            .bind(can(u, SEE_NOTES))
            .bind(u.role_kind == "guest")
            .bind(u.id)
            .bind(can(u, SECTION_BASE))
            .bind(arg("kind"))
            .bind(arg("owner_id"))
            .bind(arg("q"))
            .bind(arg("tag"))
            .bind(arg("created_from"))
            .bind(arg("created_to"))
            .bind(arg("preset"))
            .bind(size)
            .bind(size * (page - 1))
            .bind(details)
            .fetch_one(&mut *self.tx)
            .await?;
        let mut items: Vec<Value> = serde_json::from_str(&raw)?;
        if !details {
            for row in &mut items {
                row["phone"] = json!("");
                row["email"] = json!("");
                for k in ["name", "company_name", "website", "position", "tags"] {
                    if let Some(s) = row[k].as_str() {
                        row[k] = json!(crm_core::sql::mask(s))
                    }
                }
            }
        }
        Ok(
            json!({"items":items,"page":page,"page_size":size,"total":total,"pages":((total+size-1)/size).max(1)}),
        )
    }
}

impl Request {
    pub async fn library(&mut self, q: &HashMap<String, String>, targets: bool) -> Result<Value> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SECTION_FILES) || !can(u, SEE_FILES) {
            return Err("Нет прав".into());
        }
        let details = can(u, SEE_CONTACT_DETAILS);
        let kind = q.get("kind").map_or("all", String::as_str);
        if !matches!(kind, "deal" | "contact" | "company") && (targets || kind != "all") {
            return Err("Проверьте тип записи".into());
        }
        let text = q.get("q").map_or("", String::as_str).trim();
        if !details && !text.is_empty() {
            return Err("Нет прав".into());
        }
        let size = if targets {
            30
        } else {
            q.get("page_size")
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|n| matches!(n, 25 | 50 | 100))
                .unwrap_or(50)
        };
        let page = if targets {
            1
        } else {
            q.get("page")
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(1)
                .clamp(1, 100000)
        };
        let source = if targets {
            "SELECT id,name FROM parents WHERE kind=$7 AND strpos(crm67_lower(name),crm67_lower($8))>0"
        } else {
            "SELECT a.id,a.filename,a.mime_type,a.byte_size,a.created_at,a.entity_type,a.entity_id,u.name AS author,p.name AS entity_name
             FROM attachments a JOIN parents p ON a.entity_type=p.kind AND a.entity_id=p.id
             LEFT JOIN users u ON u.id=a.user_id WHERE ($7='all' OR p.kind=$7)
             AND (strpos(crm67_lower(a.filename),crm67_lower($8))>0 OR strpos(crm67_lower(p.name),crm67_lower($8))>0)"
        };
        let sql=format!("{SCOPE}{RECORDS}, parents AS NOT MATERIALIZED (
            SELECT 'deal' AS kind,d.id,d.name FROM deals d JOIN visible v ON v.id=d.id
            UNION ALL SELECT r._kind,r.id,r.name FROM records r
             WHERE $6 OR (NOT $4 AND r.owner_id=$5) OR EXISTS(SELECT FROM links l WHERE l.kind=r._kind AND l.entity=r.id)
        ), found AS ({source}), page AS (SELECT * FROM found ORDER BY id DESC LIMIT $9 OFFSET $10)
         SELECT (SELECT count(*) FROM found),coalesce(jsonb_agg(page ORDER BY id DESC),'[]')::text FROM page");
        let (total, raw): (i64, String) = query_as(&sql)
            .bind(people)
            .bind(u.pipeline_ids.clone())
            .bind(can(u, SEE_NOTES))
            .bind(u.role_kind == "guest")
            .bind(u.id)
            .bind(can(u, SECTION_BASE))
            .bind(kind)
            .bind(text)
            .bind(size)
            .bind((page - 1) * size)
            .fetch_one(&mut *self.tx)
            .await?;
        let mut items: Vec<Value> = serde_json::from_str(&raw)?;
        if !details {
            let key = if targets { "name" } else { "entity_name" };
            for row in &mut items {
                if let Some(name) = row[key].as_str() {
                    row[key] = json!(crm_core::sql::mask(name))
                }
            }
        }
        if targets {
            return Ok(json!(items));
        }
        Ok(
            json!({"items":items,"total":total,"page":page,"page_size":size,"pages":((total+size-1)/size).max(1)}),
        )
    }
}

impl Request {
    pub async fn entity_tags(&mut self, q: &HashMap<String, String>) -> Result<(Vec<Value>, i64)> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, SEE_CONTACT_DETAILS) {
            return Ok((vec![], 0));
        }
        let kind = q
            .get("kind")
            .map(String::as_str)
            .filter(|k| matches!(*k, "contact" | "company" | "all"))
            .ok_or("Проверьте тип списка")?;
        let num = |key: &str, default: i64| {
            q.get(key)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(default)
        };
        let sql=format!("{SCOPE}{RECORDS}, tags AS (SELECT r.id,trim(part) tag,crm67_lower(trim(part)) k FROM records r CROSS JOIN LATERAL unnest(string_to_array(r.tags,',')) part WHERE trim(part)<>'' AND
 ($6 OR (NOT $4 AND owner_id=$5) OR EXISTS(SELECT FROM links l WHERE l.kind=r._kind AND l.entity=r.id)) AND ($7='all' OR r._kind=$7)),
 stats AS (SELECT (array_agg(tag ORDER BY id,tag))[1] tag,count(*) n FROM tags WHERE strpos(k,crm67_lower($8))>0 GROUP BY k)
 SELECT (SELECT count(*) FROM stats),coalesce(jsonb_agg(jsonb_build_object('tag',tag,'count',n) ORDER BY n DESC,tag),'[]')::text FROM (SELECT * FROM stats ORDER BY n DESC,tag LIMIT $9 OFFSET $10) t");
        let (total, raw): (i64, String) = query_as(&sql)
            .bind(people)
            .bind(u.pipeline_ids.clone())
            .bind(can(u, SEE_NOTES))
            .bind(u.role_kind == "guest")
            .bind(u.id)
            .bind(can(u, SECTION_BASE))
            .bind(kind)
            .bind(q.get("q").map_or("", String::as_str).trim())
            .bind(num("limit", 100).clamp(1, 500))
            .bind(num("offset", 0).max(0))
            .fetch_one(&mut *self.tx)
            .await?;
        Ok((serde_json::from_str(&raw)?, total))
    }
}
