// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
mod people;
type Stage = (i64, String, String, String);
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn list(v: &Value) -> Vec<String> {
    if let Some(s) = v.as_str() {
        return vec![s.to_owned()];
    }
    v.as_array()
        .into_iter()
        .flatten()
        .map(|x| text(x).to_string())
        .collect()
}
struct Sheet<'a> {
    cfg: &'a Value,
    cols: &'a [String],
    skip: Vec<String>,
    stages: HashMap<i64, Vec<Stage>>,
    pipes: Vec<i64>,
    owner: i64,
    seen: BTreeSet<String>,
    people: people::Directory,
}
impl Sheet<'_> {
    fn cell(&self, row: &Row, col: &Value) -> Result<String> {
        if col.is_null() {
            return Ok(String::new());
        }
        let s = sheet::cell(row, text(col), self.cols).map_err(|e| e.text)?;
        Ok(if sheet::is_empty(&s, &self.skip) {
            String::new()
        } else {
            s
        })
    }
    fn stage(&self, pid: i64, row: &Row) -> Result<&Stage> {
        let conf = &self.cfg["stage"];
        let key = sheet::lower(&self.cell(row, &conf["column"])?);
        let name = conf["map"]
            .as_object()
            .and_then(|m| {
                m.iter()
                    .find(|(k, _)| sheet::lower(&sheet::clean(k)) == key)
            })
            .map(|(_, v)| text(v))
            .unwrap_or_else(|| conf.as_str().unwrap_or(text(&conf["default"])));
        let stages = self.stages.get(&pid).ok_or(BAD)?;
        stages
            .iter()
            .find(|s| {
                if name.is_empty() {
                    s.2 == "active"
                } else {
                    sheet::lower(&s.1) == sheet::lower(name)
                }
            })
            .ok_or_else(|| "Этап не найден".into())
    }
    async fn new_row(&mut self, r: &mut Request, row: &Row) -> Result<Option<Value>> {
        let cfg = self.cfg;
        let pipe = self.pipes[0];
        let name = sheet::render(text(&cfg["deal_name"]), row, self.cols).map_err(|e| e.text)?;
        if name.is_empty() || sheet::utf16(&name) > 255 {
            return Err("Проверьте название сделки".into());
        }
        let ext = self.cell(row, &cfg["external_id"])?;
        if sheet::utf16(&ext) > 100 {
            return Err("Проверьте внешний номер".into());
        }
        let key = if ext.is_empty() {
            format!("name:{}", sheet::lower(&name))
        } else {
            format!("ext:{ext}")
        };
        if !self.seen.insert(key) {
            return Ok(None);
        }
        let duplicate = if ext.is_empty() {
            query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM deals d JOIN stages s ON s.id=d.stage_id WHERE s.pipeline_id=$1 AND d.deleted_at IS NULL AND crm67_lower(d.name)=crm67_lower($2) AND ($3::bigint[] IS NULL OR d.owner_id=ANY($3)))").bind(pipe).bind(&name).bind(r.people().await?).fetch_one(&mut *r.tx).await?
        } else {
            query_scalar("SELECT EXISTS(SELECT FROM migration_map m JOIN deals d ON d.id=m.crm_id WHERE m.kind='deal' AND m.src_id=$1 AND d.deleted_at IS NULL)").bind(&ext).fetch_one(&mut *r.tx).await?
        };
        if duplicate {
            return Ok(None);
        }
        let price =
            crm_core::csv_input::money(&self.cell(row, &cfg["price"])?).ok_or("Проверьте сумму")?;
        let stage = self.stage(pipe, row)?;
        let mut data = json!({"name":name,"stage_id":stage.0,"owner_id":self.owner,"price":price as i64,"tags":sheet::merge_tags_strict("",&list(&cfg["tags"])).map_err(|e|e.text)?});
        if stage.2 == "lost" {
            data["loss_reason"] =
                json!(cfg["lost_reason"].as_str().unwrap_or("Загрузка из таблицы"))
        }
        let mut note = vec![];
        for col in list(&cfg["note"]) {
            let v = self.cell(row, &json!(col))?;
            if !v.is_empty() {
                note.push(format!("{col}: {v}"))
            }
        }
        let note = note.join("\n");
        if sheet::utf16(&note) > 10000 {
            return Err("Слишком длинная заметка".into());
        }
        if !note.is_empty() && !can(r.user().ok_or("Нет прав")?, NOTES_CREATE) {
            return Err("Нет прав".into());
        }
        for (field, col) in cfg["deal_fields"].as_object().into_iter().flatten() {
            let v = self.cell(row, col)?;
            if !v.is_empty() {
                let (fid, value) = r.plan_field("deal", field, &v).await?;
                data["fields"][fid] = json!(value);
            }
        }
        let mut action = json!({"data":data,"note":note,"external":ext,"stage":stage.1});
        self.plan_people(r, row, &mut action).await?;
        Ok(Some(action))
    }

    async fn update_row(&mut self, r: &mut Request, row: &Row) -> Result<Vec<Value>> {
        let cfg = self.cfg;
        let (way, keys) = cfg["find"]
            .as_object()
            .and_then(|m| m.iter().find(|(k, _)| *k != "pipelines"))
            .ok_or(BAD)?;
        let mut ids = BTreeSet::new();
        let people = r.people().await?;
        for col in list(keys) {
            let v = self.cell(row, &json!(col))?;
            if v.is_empty() {
                continue;
            }
            let (predicate, key) = match way.as_str() {
                "deal_id" => ("d.id::text=$3", v),
                "deal_name" => ("crm67_lower(d.name)=crm67_lower($3)", v),
                _ => {
                    let u = r.user().ok_or("Нет прав")?;
                    if !can(u, SEE_CONTACT_DETAILS) || !can(u, SECTION_BASE) {
                        return Err("Нет прав".into());
                    }
                    if let Some(field) = way.strip_prefix("contact_field:") {
                        let (id, _) = r.plan_field("contact", field, &v).await?;
                        (
                            "EXISTS(SELECT FROM deal_contacts dc JOIN contacts c ON c.id=dc.contact_id JOIN custom_field_values f ON f.entity_id=c.id WHERE dc.deal_id=d.id AND c.deleted_at IS NULL AND f.field_id::text=split_part($3,':',1) AND crm67_lower(f.value)=crm67_lower(substr($3,strpos($3,':')+1)))",
                            format!("{id}:{v}"),
                        )
                    } else {
                        let value = if way == "contact_phone" {
                            let phone = peers::peer_phones(None, &v)
                                .into_iter()
                                .next()
                                .ok_or("Проверьте телефон")?;
                            format!("phone:{phone}")
                        } else {
                            format!("email:{}", v.to_lowercase())
                        };
                        (
                            "EXISTS(SELECT FROM deal_contacts dc JOIN entity_keys k ON k.kind='contact' AND k.entity_id=dc.contact_id WHERE dc.deal_id=d.id AND k.key=$3)",
                            value,
                        )
                    }
                }
            };
            let hits:Vec<i64>=query_scalar(&format!("SELECT d.id FROM deals d JOIN stages s ON d.stage_id=s.id WHERE d.deleted_at IS NULL AND s.pipeline_id=ANY($1) AND ($2::bigint[] IS NULL OR d.owner_id=ANY($2)) AND {predicate} ORDER BY d.id LIMIT 2")).bind(&self.pipes).bind(&people).bind(key).fetch_all(&mut *r.tx).await?;
            if hits.len() > 1 {
                return Err("Найдено несколько сделок".into());
            }
            ids.extend(hits);
        }
        let mut actions = vec![];
        for id in ids {
            if !self.seen.insert(id.to_string()) {
                continue;
            }
            let raw:String=query_scalar("SELECT (to_jsonb(d)||jsonb_build_object('pipe',s.pipeline_id,'kind',s.kind))::text FROM deals d JOIN stages s ON s.id=d.stage_id WHERE d.id=$1").bind(id).fetch_one(&mut *r.tx).await?;
            let d: Value = serde_json::from_str(&raw)?;
            let check = self.cell(row, &cfg["check_name"])?;
            if !check.is_empty() && sheet::lower(&check) != sheet::lower(text(&d["name"])) {
                return Err("Название сделки не совпадает".into());
            }
            let mut data = json!({});
            let mut action = json!({"id":id,"version":auth::hash(&raw)});
            if !cfg["stage"].is_null() {
                let stage = self.stage(d["pipe"].as_i64().ok_or(BAD)?, row)?;
                if d["kind"] != "active" && cfg["skip_closed"] != false {
                    action["closed"] = json!(true)
                } else if d["stage_id"] != stage.0 {
                    data["stage_id"] = json!(stage.0);
                    if stage.2 == "lost" {
                        data["loss_reason"] =
                            json!(cfg["lost_reason"].as_str().unwrap_or("Загрузка из таблицы"))
                    }
                } else {
                    action["same"] = json!(true)
                }
            }
            if !cfg["add_tags"].is_null() {
                let tags = sheet::merge_tags_strict(text(&d["tags"]), &list(&cfg["add_tags"]))
                    .map_err(|e| e.text)?;
                if d["tags"] != tags {
                    data["tags"] = json!(tags)
                }
            }
            if !cfg["contact"].is_null() {
                self.fill_contact(r, row, &d, &mut action).await?
            }
            action["data"] = data;
            actions.push(action)
        }
        Ok(actions)
    }
}
use crm_core::peers;
impl Request {
    async fn stages_for(&mut self, pipe: i64) -> Result<Vec<Stage>> {
        Ok(query_as(
            "SELECT id,name,kind,color FROM stages WHERE pipeline_id=$1 ORDER BY sort_order,id",
        )
        .bind(pipe)
        .fetch_all(&mut *self.tx)
        .await?)
    }
    pub(super) async fn prepare_sheet(
        &mut self,
        p: &Value,
        cols: &[String],
        rows: Vec<String>,
    ) -> Result<Value> {
        let cfg = &p["settings_json"];
        let new = p["kind"] == "new_deals";
        let u = self.user().ok_or("Нет прав")?;
        let admin = can(u, SETTINGS_PIPELINES) && u.pipeline_ids.is_none();
        if !new && !can(u, DEALS_EDIT) {
            return Err("Нет прав".into());
        }
        let mut owner = u.id;
        let pipes = u.pipeline_ids.clone();
        if let Some(email) = cfg["owner"].as_str() {
            owner = query_scalar(
                "SELECT id FROM users WHERE lower(email)=lower($1) AND disabled_at IS NULL",
            )
            .bind(email)
            .fetch_optional(&mut *self.tx)
            .await?
            .ok_or("Ответственный недоступен")?;
            self.check_owner(Kind::Deal, Some(owner)).await?;
        }
        let visible:Vec<(i64,String)>=query_as("SELECT id,name FROM pipelines WHERE archived_at IS NULL AND ($1::bigint[] IS NULL OR id=ANY($1)) ORDER BY id").bind(&pipes).fetch_all(&mut *self.tx).await?;
        let find = |name: &str| {
            visible
                .iter()
                .find(|(_, s)| sheet::lower(s) == sheet::lower(name))
                .map(|p| p.0)
        };
        let mut ctx = Sheet {
            cfg,
            cols,
            skip: list(&cfg["skip_values"]),
            stages: HashMap::new(),
            pipes: vec![],
            owner,
            seen: BTreeSet::new(),
            people: Default::default(),
        };
        let mut actions = vec![];
        let mut new_stages = vec![];
        let names = if new {
            list(&cfg["pipeline"])
        } else {
            list(&cfg["find"]["pipelines"])
        };
        for name in names {
            let (pipe, mut stages) = if let Some(pipe) = find(&name) {
                (pipe, self.stages_for(pipe).await?)
            } else if new && admin {
                let mut stages = if let Some(src) = cfg["stages_from"].as_str() {
                    self.stages_for(find(src).ok_or(BAD)?).await?
                } else {
                    let mut names = list(&cfg["stages"]);
                    if names.is_empty() {
                        names.push("Новая".to_owned())
                    }
                    let mut s: Vec<Stage> = names
                        .into_iter()
                        .map(|n| (0, n, "active".into(), "#dce7fb".into()))
                        .collect();
                    s.push((
                        0,
                        "Успешно реализовано".into(),
                        "won".into(),
                        "#ccf2cc".into(),
                    ));
                    s.push((
                        0,
                        "Закрыто и не реализовано".into(),
                        "lost".into(),
                        "#e5e7eb".into(),
                    ));
                    s
                };
                for (i, stage) in stages.iter_mut().enumerate() {
                    stage.0 = -(i as i64) - 1
                }
                actions.push(json!({"pipeline":name,"stages":stages}));
                (0, stages)
            } else {
                return Err("Проверьте воронки загрузки".into());
            };
            if !new
                && let (Some(target), Some(after)) =
                    (cfg["stage"].as_str(), cfg["create_stage_after"].as_str())
                && !stages
                    .iter()
                    .any(|s| sheet::lower(&s.1) == sheet::lower(target))
            {
                if !admin {
                    return Err("Нет прав".into());
                }
                let prev = stages
                    .iter()
                    .find(|s| sheet::lower(&s.1) == sheet::lower(after))
                    .ok_or(BAD)?;
                let tmp = -pipe;
                actions.push(json!({"add_stage":target,"after":prev.0,"pipe":pipe,"tmp":tmp}));
                new_stages.push(target.to_string());
                stages.push((tmp, target.into(), "active".into(), "#dce7fb".into()));
            }
            ctx.pipes.push(pipe);
            ctx.stages.insert(pipe, stages);
        }
        let mut summary = if new {
            json!({"строк":rows.len(),"воронка создана":ctx.pipes==[0],"компаний новых":0,"компаний найдено":0,"контактов новых":0,"контактов найдено":0,"сделок":0,"пропущено (уже есть)":0,"по этапам":{}})
        } else {
            json!({"строк":rows.len(),"сделок найдено":0,"переведено":0,"уже на этапе":0,"закрытые пропущены":0,"тег поставлен":0,"этапы созданы":new_stages,"строк без сделок":0,"строки без сделок":[]})
        };
        let mut problems = vec![];
        let mut total = 0;
        let mut samples = vec![];
        for (i, raw) in rows.iter().enumerate() {
            let row: Row = serde_json::from_str(raw)?;
            let result = if new {
                ctx.new_row(self, &row)
                    .await
                    .map(|x| x.into_iter().collect())
            } else {
                ctx.update_row(self, &row).await
            };
            let items = match result {
                Ok(items) => items,
                Err(e)
                    if e.downcast_ref::<sqlx_core::error::Error>().is_some()
                        || e.to_string() == "Нет прав" =>
                {
                    return Err(e);
                }
                Err(e) => {
                    total += 1;
                    if problems.len() < 50 {
                        problems.push(json!({"row":i+1,"text":e.to_string()}))
                    }
                    continue;
                }
            };
            if items.is_empty() {
                inc(
                    &mut summary,
                    if new {
                        "пропущено (уже есть)"
                    } else {
                        "строк без сделок"
                    },
                );
            }
            for item in items {
                if new {
                    inc(&mut summary, "сделок");
                    inc(&mut summary["по этапам"], text(&item["stage"]));
                    for (key, created, found) in [
                        ("contact", "контактов новых", "контактов найдено"),
                        ("company", "компаний новых", "компаний найдено"),
                    ] {
                        if !item[key].is_null() {
                            inc(
                                &mut summary,
                                if item[key]["create"].is_object() {
                                    created
                                } else {
                                    found
                                },
                            )
                        }
                    }
                } else {
                    inc(&mut summary, "сделок найдено");
                    for (changed, k) in [
                        (item["closed"] == true, "закрытые пропущены"),
                        (item["same"] == true, "уже на этапе"),
                        (!item["data"]["stage_id"].is_null(), "переведено"),
                        (!item["data"]["tags"].is_null(), "тег поставлен"),
                    ] {
                        if changed {
                            inc(&mut summary, k)
                        }
                    }
                }
                if samples.len() < 20 {
                    samples.push(json!({"строка":i+1,"сделка":item["id"],"название":item["data"]["name"],"этап":item["stage"]}))
                }
                actions.push(item)
            }
        }
        Ok(
            json!({"actions":actions,"summary":summary,"problems_total":total,"problems":problems,"samples":samples,"warnings":[]}),
        )
    }
}
fn inc(v: &mut Value, key: &str) {
    v[key] = json!(v[key].as_i64().unwrap_or(0) + 1)
}
