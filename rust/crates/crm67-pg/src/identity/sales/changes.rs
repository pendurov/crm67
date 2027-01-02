// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::*;

fn display(key: &str, v: &Value) -> String {
    if key == "price" {
        let n = v.as_i64().unwrap_or_default().to_string();
        let mut out = String::new();
        for (i, c) in n.char_indices() {
            if i != 0 && (n.len() - i).is_multiple_of(3) {
                out.push('\u{a0}');
            }
            out.push(c);
        }
        return out + " ₽";
    }
    v.as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("—")
        .to_owned()
}

impl Request {
    pub(super) async fn changes(
        &mut self,
        kind: Kind,
        old: Option<&Value>,
        new: &Value,
    ) -> Result<Vec<String>> {
        let Some(old) = old else {
            return Ok(vec![
                match kind {
                    Kind::Deal => "Сделка создана",
                    Kind::Contact => "Контакт создан",
                    Kind::Company => "Компания создана",
                }
                .to_owned(),
            ]);
        };
        let mut events = vec![];
        for (key, label) in [
            ("name", "Название"),
            ("first_name", "Имя"),
            ("last_name", "Фамилия"),
            ("owner_id", "Ответственный"),
            ("price", "Бюджет"),
            ("source", "Источник"),
            ("tags", "Теги"),
            (
                "phone",
                if kind == Kind::Contact {
                    "Мобильный телефон"
                } else {
                    "Телефон"
                },
            ),
            ("work_phone", "Рабочий телефон"),
            ("email", "Email"),
            ("email2", "Email 2"),
            ("email3", "Email 3"),
            ("website", "Сайт"),
            ("address", "Адрес"),
            ("position", "Должность"),
            ("loss_reason", "Причина отказа"),
        ] {
            if new.get(key).is_none() || old[key] == new[key] {
                continue;
            }
            let (before, after) = if key == "owner_id" {
                query_as("SELECT coalesce((SELECT name FROM users WHERE id=$1),'—'),coalesce((SELECT name FROM users WHERE id=$2),'—')").bind(old[key].as_i64()).bind(new[key].as_i64()).fetch_one(&mut *self.tx).await?
            } else {
                (display(key, &old[key]), display(key, &new[key]))
            };
            if before != after {
                events.push(format!("Поле «{label}»: {before} → {after}"));
            }
        }
        for (key, label) in [
            ("contact_id", "Контакт"),
            ("company_id", "Компания"),
            ("description", "Описание"),
            ("notes", "Заметки"),
        ] {
            if new.get(key).is_some() && old[key] != new[key] {
                events.push(format!("Изменено поле «{label}»"));
            }
        }
        if kind == Kind::Deal && old["stage_id"] != new["stage_id"] {
            let (name,pipeline,moved):(String,String,bool)=query_as("SELECT s.name,p.name,s.pipeline_id<>prev.pipeline_id FROM stages s JOIN pipelines p ON p.id=s.pipeline_id JOIN stages prev ON prev.id=$1 WHERE s.id=$2").bind(old["stage_id"].as_i64()).bind(new["stage_id"].as_i64()).fetch_one(&mut *self.tx).await?;
            let mut message = format!("Этап изменён: {name}");
            if moved {
                message.push_str(&format!(" · Перенос в воронку «{pipeline}»"));
            }
            if let Some(reason) = new["loss_reason"].as_str().filter(|s| !s.is_empty()) {
                message.push_str(&format!(" · {reason}"));
            }
            events.push(message);
        }
        Ok(events)
    }
}
