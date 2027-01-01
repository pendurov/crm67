// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use sqlx_postgres::PgConnection;
use std::collections::HashSet;

mod editor;
type Rule = (i64, String, String);

async fn rules(db: &mut PgConnection, stage: i64) -> Result<Vec<Rule>> {
    Ok(query_as("SELECT id,action,config_json::text FROM stage_triggers WHERE stage_id=$1 AND event='enter' ORDER BY position DESC,id DESC")
        .bind(stage).fetch_all(db).await?)
}

pub(super) async fn enter(
    db: &mut PgConnection,
    id: i64,
    stage: i64,
    author: Option<i64>,
) -> Result<()> {
    let start = rules(db, stage).await?;
    run(db, id, start, author).await.map(|_| ())
}

async fn run(
    db: &mut PgConnection,
    id: i64,
    start: Vec<Rule>,
    author: Option<i64>,
) -> Result<bool> {
    let mut fired = false;
    let now = SystemTime::now();
    let mut stack = start.into_iter().map(|r| (r, 0)).collect::<Vec<_>>();
    while let Some(((rule, action, raw), depth)) = stack.pop() {
        let c: Value = serde_json::from_str(&raw)?;
        let text = |key: &str| c[key].as_str().unwrap_or_default();
        let data:String=query_scalar("SELECT jsonb_build_object('owner_id',d.owner_id,'stage_id',d.stage_id,'tags',d.tags,
            'deal',d.name,'owner',u.name,'contact',c.name,'company',co.name)::text FROM deals d
            LEFT JOIN users u ON u.id=d.owner_id LEFT JOIN contacts c ON c.id=d.contact_id
            LEFT JOIN companies co ON co.id=coalesce(d.company_id,c.company_id) WHERE d.id=$1 AND d.deleted_at IS NULL")
            .bind(id).fetch_one(&mut *db).await?;
        let row: Value = serde_json::from_str(&data)?;
        let owner = row["owner_id"].as_i64();
        let assigned = c["user_id"].as_i64();
        let message = match action.as_str() {
            "task" | "owner" => {
                let target = if action == "owner" {
                    assigned
                } else {
                    match text("assignee") {
                        "user" => assigned,
                        "actor" if author.is_some() => author,
                        _ => owner.or(author),
                    }
                };
                let Some(user) = target else { continue };
                let active:bool=query_scalar("SELECT EXISTS(SELECT FROM users u JOIN roles r ON r.id=u.role_id WHERE u.id=$1 AND r.kind<>'guest' AND u.disabled_at IS NULL AND (u.access_until IS NULL OR u.access_until>extract(epoch FROM now())))")
                    .bind(user).fetch_one(&mut *db).await?;
                if !active {
                    continue;
                }
                if action == "owner" {
                    if Some(user) == owner {
                        continue;
                    }
                    query("UPDATE deals SET owner_id=$1,updated_at=now() WHERE id=$2")
                        .bind(user)
                        .bind(id)
                        .execute(&mut *db)
                        .await?;
                    "Триггер: ответственный изменён".to_owned()
                } else {
                    let (title, due) = crm_core::sales_values::trigger_task(&c, &row, now)?;
                    let kind = match text("task_type") {
                        "" => "Связаться",
                        s => s,
                    };
                    query("INSERT INTO tasks(deal_id,owner_id,created_by,title,due_at,task_type,important,all_day) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
                        .bind(id).bind(user).bind(author).bind(&title).bind(due).bind(kind).bind(i64::from(c["important"]==true))
                        .bind(i64::from(text("due_time").is_empty())).execute(&mut *db).await?;
                    format!("Триггер: задача «{title}»")
                }
            }
            "tag" => {
                let add = text("tags");
                let mut seen = HashSet::new();
                let tags = row["tags"]
                    .as_str()
                    .unwrap_or_default()
                    .split(',')
                    .chain(add.split(','))
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && seen.insert(s.to_lowercase()))
                    .collect::<Vec<_>>()
                    .join(", ");
                query("UPDATE deals SET tags=left($1,1000),updated_at=now() WHERE id=$2")
                    .bind(tags)
                    .bind(id)
                    .execute(&mut *db)
                    .await?;
                format!("Триггер: тег «{add}»")
            }
            "stage" => {
                let Some(target) = c["stage_id"].as_i64() else {
                    continue;
                };
                if depth >= 3 || row["stage_id"] == target {
                    continue;
                }
                let name:Option<String>=query_scalar("SELECT s.name FROM stages s JOIN pipelines p ON p.id=s.pipeline_id WHERE s.id=$1 AND s.kind<>'lost' AND p.archived_at IS NULL")
                    .bind(target).fetch_optional(&mut *db).await?;
                let Some(name) = name else { continue };
                query("UPDATE deals SET stage_id=$1,board_position=NULL,loss_reason='',updated_at=now() WHERE id=$2").bind(target).bind(id).execute(&mut *db).await?;
                stack.extend(rules(db, target).await?.into_iter().map(|r| (r, depth + 1)));
                format!("Триггер: этап изменён: {name}")
            }
            _ => return Err("Проверьте правило этапа".into()),
        };
        query("INSERT INTO activity(deal_id,user_id,event) VALUES($1,$2,$3)")
            .bind(id)
            .bind(author)
            .bind(message)
            .execute(&mut *db)
            .await?;
        fired = true;
        query("INSERT INTO stage_trigger_runs(trigger_id,deal_id) VALUES($1,$2)")
            .bind(rule)
            .bind(id)
            .execute(&mut *db)
            .await?;
    }
    Ok(fired)
}

impl Accounts {
    /// One bounded pass. Multiple server replicas share an advisory transaction lock.
    pub async fn idle_rules(&self) -> Result<usize> {
        let mut tx = self.pool.begin().await?;
        query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
            .execute(&mut *tx)
            .await?;
        if !query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(6700067)")
            .fetch_one(&mut *tx)
            .await?
        {
            return Ok(0);
        }
        let rows:Vec<(i64,i64,String,String)>=query_as(
            "SELECT d.id,r.id,r.action,r.config_json::text FROM stage_triggers r JOIN deals d ON d.stage_id=r.stage_id
             JOIN stages s ON s.id=d.stage_id JOIN pipelines p ON p.id=s.pipeline_id
             CROSS JOIN LATERAL (SELECT greatest(d.created_at,d.updated_at,
                (SELECT max(created_at) FROM deal_stage_history WHERE deal_id=d.id AND to_stage_id=s.id),
                (SELECT max(created_at) FROM notes WHERE deal_id=d.id),
                (SELECT max(crm67_due(created_at)) FROM deal_communications WHERE deal_id=d.id),
                (SELECT max(greatest(crm67_due(created_at),crm67_due(completed_at))) FROM tasks WHERE deal_id=d.id)) AS moved) t
             WHERE r.event='idle' AND r.idle_days>0 AND p.archived_at IS NULL AND d.deleted_at IS NULL
             AND t.moved < now()-r.idle_days*interval '1 day'
             AND NOT EXISTS(SELECT FROM tasks WHERE deal_id=d.id AND completed_at IS NULL AND deleted_at IS NULL)
             AND NOT EXISTS(SELECT FROM stage_trigger_runs WHERE trigger_id=r.id AND deal_id=d.id AND crm67_due(fired_at)>=date_trunc('second',t.moved))
             ORDER BY d.id,r.position,r.id LIMIT 100 FOR UPDATE OF d SKIP LOCKED")
            .fetch_all(&mut *tx).await?;
        let n = rows.len();
        for (id, rule, action, config) in rows {
            run(&mut tx, id, vec![(rule, action, config)], None).await?;
        }
        tx.commit().await?;
        Ok(n)
    }
}
