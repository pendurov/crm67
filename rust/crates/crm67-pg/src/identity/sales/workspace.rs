// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Request {
    pub fn profile(&self) -> Result<Value> {
        let mut v = serde_json::to_value(self.user().ok_or("Нужен вход")?)?;
        v["chats"] = json!(false);
        v["comms"] = json!({"call":false,"channels":[],"mail":[]});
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
        let sql = match resource {
            "pipelines" => {
                "SELECT * FROM pipelines WHERE $2 IS NULL OR id=ANY($2) ORDER BY sort_order,id"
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
                "SELECT id,name,entity_type,field_type,options_json AS options,sort_order,api_only FROM custom_fields WHERE api_only=0 ORDER BY sort_order,id"
            }
            "me/deal-filters" => {
                "SELECT id,name,filter_json AS filter FROM deal_saved_filters WHERE user_id=$1 ORDER BY id"
            }
            "me/reports" => {
                "SELECT id,name,tab,filters_json AS filters FROM saved_reports WHERE user_id=$1 ORDER BY id"
            }
            "card-layout" => {
                "SELECT p.id AS pipeline_id,coalesce(l.fields_json,'[]') AS fields,coalesce(l.show_avatar,1)=1 AS show_avatar FROM pipelines p LEFT JOIN deal_card_layouts l ON l.pipeline_id=p.id WHERE p.id=$3 AND ($2 IS NULL OR p.id=ANY($2))"
            }
            "inbox" if can(u, SECTION_INBOX) && details => {
                "SELECT id,title,pipeline_id,contact_name,phone,email,company_name,source,status,created_at FROM inbox_leads WHERE status='pending' AND ($2 IS NULL OR pipeline_id=ANY($2)) AND ($3 IS NULL OR pipeline_id=$3) ORDER BY id DESC LIMIT 200"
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

    pub async fn board(&mut self, pipeline: Option<i64>, per: u16) -> Result<Value> {
        let people = self.people().await?;
        let u = self.user().ok_or("Нужен вход")?;
        let pipes = u.pipeline_ids.clone();
        let details = can(u, SEE_CONTACT_DETAILS);
        let raw:Vec<String>=query_scalar(
            "SELECT jsonb_build_object('id',s.id,'pipeline_id',s.pipeline_id,'count',cards.n,
             'amount',cards.amount,'items',cards.items)::text
             FROM stages s CROSS JOIN LATERAL (
                 SELECT count(*) n,coalesce(sum(x.price),0) amount,
                 coalesce(jsonb_agg(to_jsonb(x)-'rn' ORDER BY rn) FILTER(WHERE rn<=$4),'[]') items
                 FROM (SELECT id,name,price,owner_id,stage_id,s.pipeline_id,s.color AS stage_color,
                    board_position,contact_id,company_id,source,tags,loss_reason,updated_at,created_at,
                    row_number() OVER(ORDER BY coalesce(board_position,-id),updated_at DESC,id DESC) rn
                    FROM deals WHERE stage_id=s.id AND deleted_at IS NULL AND ($1::bigint[] IS NULL OR owner_id=ANY($1))) x
             ) cards WHERE ($2::bigint[] IS NULL OR s.pipeline_id=ANY($2)) AND ($3::bigint IS NULL OR s.pipeline_id=$3)
             ORDER BY s.pipeline_id,s.sort_order,s.id")
            .bind(people).bind(pipes).bind(pipeline).bind(i64::from(per.min(200))).fetch_all(&mut *self.tx).await?;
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
