// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Request {
    pub async fn pipeline_rules(&mut self, pipeline: i64, simple: bool) -> Result<Value> {
        let u = self.user().ok_or("Нет прав")?;
        if u.pipeline_ids
            .as_ref()
            .is_some_and(|ids| !ids.contains(&pipeline))
        {
            return Err("Запись не найдена".into());
        }
        let raw:String=query_scalar(
 "SELECT coalesce(jsonb_agg(CASE WHEN $2 THEN jsonb_build_object('id',t.id,'stage_id',t.stage_id,'task_title',t.config_json->'title','due_days',t.config_json->'due_days')
 ELSE (to_jsonb(t)-'config_json')||jsonb_build_object('config',t.config_json) END ORDER BY t.stage_id,t.position,t.id),'[]')::text
 FROM stage_triggers t JOIN stages s ON s.id=t.stage_id WHERE s.pipeline_id=$1 AND (NOT $2 OR (t.event='enter' AND t.action='task'))")
 .bind(pipeline).bind(simple).fetch_one(&mut *self.tx).await?;
        Ok(serde_json::from_str(&raw)?)
    }
}

async fn normalize(db: &mut PgConnection, stage: i64, action: &str, c: &Value) -> Result<Value> {
    let bad = "Проверьте параметры триггера";
    let text = |key: &str| c[key].as_str().unwrap_or_default().trim();
    let user = c["user_id"].as_i64();
    if action == "owner" || action == "task" && text("assignee") == "user" {
        let active:bool=query_scalar("SELECT EXISTS(SELECT FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1 AND r.kind<>'guest' AND u.disabled_at IS NULL AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now())))")
 .bind(user).fetch_one(&mut *db).await?;
        if !active {
            return Err("Укажите сотрудника".into());
        }
    }
    Ok(match action {
        "owner" => json!({"user_id":user}),
        "stage" => {
            let target = c["stage_id"].as_i64().ok_or(bad)?;
            if !query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM stages a JOIN stages b USING(pipeline_id) WHERE a.id=$1 AND b.id=$2 AND b.kind<>'lost' AND a.id<>b.id)").bind(stage).bind(target).fetch_one(db).await?{return Err("Укажите другой этап воронки".into())}
            json!({"stage_id":target})
        }
        "tag" if !text("tags").trim_matches([',', ' ']).is_empty() => {
            json!({"tags":text("tags").chars().take(300).collect::<String>()})
        }
        "task" => {
            let title = text("title");
            let days = c
                .get("due_days")
                .map_or(Some(0), Value::as_i64)
                .filter(|x| (0..=365).contains(x))
                .ok_or(bad)?;
            let time = text("due_time");
            if title.is_empty()
                || (!time.is_empty()
                    && !(time.len() == 5
                        && time.is_ascii()
                        && time.as_bytes()[2] == b':'
                        && time[..2]
                            .bytes()
                            .chain(time[3..].bytes())
                            .all(|v| v.is_ascii_digit())
                        && &time[..2] < "24"
                        && &time[3..] < "60"))
            {
                return Err(bad.into());
            }
            let mode = if text("due_mode") == "workdays" {
                "workdays"
            } else {
                "days"
            };
            let assignee = match text("assignee") {
                "user" => "user",
                "actor" => "actor",
                _ => "deal_owner",
            };
            let kind = if text("task_type").is_empty() {
                "Связаться"
            } else {
                text("task_type")
            };
            json!({"title":title.chars().take(500).collect::<String>(),"task_type":kind.chars().take(50).collect::<String>(),"due_days":days,"due_time":time,"due_mode":mode,"assignee":assignee,"user_id":if assignee=="user"{user}else{None},"important":c["important"]==true})
        }
        _ => return Err(bad.into()),
    })
}

impl Accounts {
    pub async fn edit_rule(
        &self,
        h: &HeaderMap,
        m: &Method,
        id: i64,
        op: &str,
        b: &Value,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        let route = Declaration::need(&[SETTINGS_PIPELINES]).with_handler(());
        let mut r = self.request(h, m, "/api/triggers", "local", &route).await?;
        let u = r.user().ok_or("Нет прав")?;
        if u.pipeline_ids.is_some() || u.deal_scope != "all" {
            return Err("Нет прав".into());
        }
        let me = u.id;
        let db = &mut *r.tx;
        let simple = op == "automation";
        let mut rule = if op == "create" || simple {
            None
        } else {
            Some(id)
        };
        let stage: i64 = if rule.is_some() {
            query_scalar("SELECT stage_id FROM stage_triggers WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *db)
                .await?
                .ok_or("Запись не найдена")?
        } else {
            query_scalar("SELECT id FROM stages WHERE id=$1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut *db)
                .await?
                .ok_or("Запись не найдена")?
        };
        let out = if m == Method::DELETE {
            query(if simple {
                "DELETE FROM stage_triggers WHERE stage_id=$1 AND event='enter' AND action='task'"
            } else {
                "DELETE FROM stage_triggers WHERE id=$1"
            })
            .bind(id)
            .execute(&mut *db)
            .await?;
            json!({"ok":true})
        } else if op == "apply" {
            let rule: Rule =
                query_as("SELECT id,action,config_json::text FROM stage_triggers WHERE id=$1")
                    .bind(id)
                    .fetch_one(&mut *db)
                    .await?;
            query("SELECT set_config('crm67.actor',$1,true)")
                .bind(me.to_string())
                .execute(&mut *db)
                .await?;
            let ids:Vec<i64>=query_scalar("SELECT id FROM deals WHERE stage_id=$1 AND deleted_at IS NULL ORDER BY id FOR UPDATE").bind(stage).fetch_all(&mut *db).await?;
            let mut done = 0;
            for deal in &ids {
                if run(db, *deal, vec![rule.clone()], Some(me)).await? {
                    done += 1
                }
            }
            json!({"done":done,"total":ids.len()})
        } else {
            let event = if !simple && b["event"] == "idle" {
                "idle"
            } else {
                "enter"
            };
            let idle = if event == "idle" {
                b["idle_days"]
                    .as_i64()
                    .filter(|v| (1..=365).contains(v))
                    .ok_or("Укажите срок простоя")?
            } else {
                0
            };
            let action = if simple {
                "task"
            } else {
                b["action"].as_str().ok_or("Укажите действие")?
            };
            let mut config = b["config"].clone();
            if simple {
                let previous:Option<(i64,String)>=query_as("SELECT id,config_json::text FROM stage_triggers WHERE stage_id=$1 AND action='task' AND event='enter' ORDER BY position,id LIMIT 1 FOR UPDATE").bind(stage).fetch_optional(&mut *db).await?;
                config = json!({});
                if let Some((n, raw)) = previous {
                    rule = Some(n);
                    config = serde_json::from_str(&raw)?;
                }
                if !config.is_object() {
                    config = json!({})
                }
                config["title"] = b["task_title"].clone();
                config["due_days"] = b.get("due_days").cloned().unwrap_or(json!(0));
            }
            let c = normalize(db, stage, action, &config).await?;
            let (n, pos): (i64, i64) = if let Some(rule) = rule {
                query_as("UPDATE stage_triggers SET event=$1,idle_days=$2,action=$3,config_json=$4::jsonb WHERE id=$5 RETURNING id,position").bind(event).bind(idle).bind(action).bind(c.to_string()).bind(rule).fetch_one(&mut *db).await?
            } else {
                query_as("INSERT INTO stage_triggers(stage_id,event,idle_days,action,config_json,position) SELECT $1,$2,$3,$4,$5::jsonb,coalesce(max(position),-1)+1 FROM stage_triggers WHERE stage_id=$1 RETURNING id,position").bind(stage).bind(event).bind(idle).bind(action).bind(c.to_string()).fetch_one(&mut *db).await?
            };
            if simple {
                json!({"stage_id":stage,"task_title":c["title"],"due_days":c["due_days"]})
            } else {
                json!({"id":n,"stage_id":stage,"position":pos,"event":event,"idle_days":idle,"action":action,"config":c})
            }
        };
        r.tx.commit().await?;
        Ok(out)
    }
}
