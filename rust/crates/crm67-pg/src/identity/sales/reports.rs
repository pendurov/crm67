// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Request {
    /// Count outcomes by their historical transition date, not the last card edit.
    pub async fn director(
        &mut self,
        params: &std::collections::HashMap<String, String>,
    ) -> Result<Value> {
        let u = self.user().ok_or("Нет прав")?;
        if !can(u, REPORTS_CEO) {
            return Err("Нет прав".into());
        }
        let get = |key: &str| params.get(key).map_or("", String::as_str);
        let pipes = get("pipeline_ids")
            .split(',')
            .map(str::parse::<i64>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| "Проверьте воронки")?;
        let visible = self.pipelines().await?;
        if pipes.is_empty() || pipes.iter().any(|id| !visible.iter().any(|(n, _)| n == id)) {
            return Err("Нет прав".into());
        }
        let people = self.people().await?;
        let (from, to) = (get("from"), get("to"));
        if from.len() != 10 || to.len() != 10 || from > to {
            return Err("Проверьте период".into());
        }
        let valid:bool=query_scalar("SELECT coalesce(crm67_due($2)-crm67_due($1) BETWEEN interval '0' AND interval '3660 days',false)")
            .bind(from).bind(to).fetch_one(&mut *self.tx).await?;
        if !valid {
            return Err("Проверьте период".into());
        }
        let new = get("scope") == "new";
        let result: String = query_scalar(include_str!("director.sql"))
            .bind(pipes.clone())
            .bind(people)
            .bind(from)
            .bind(to)
            .bind(new)
            .fetch_one(&mut *self.tx)
            .await?;
        let stats: Value = serde_json::from_str(&result)?;
        let currency = self.preferences("settings").await?["currency"]
            .as_str()
            .unwrap_or("RUB")
            .to_owned();
        let mut cards = Vec::new();
        let mut questions = Vec::new();
        for (key, title, hint) in [
            ("leads", "Новые сделки", "Созданы за выбранный период"),
            (
                "won",
                "Выиграно",
                "Сделки, которые остались на успешном этапе после закрытия за период",
            ),
            (
                "amount",
                "Сумма выигранных сделок",
                "Текущий бюджет этих сделок",
            ),
            (
                "lost",
                "Отказы",
                "Сделки, которые остались на этапе отказа после закрытия за период",
            ),
            ("open", "В работе", "Открыты сейчас"),
            (
                "no_task",
                "Без следующей задачи",
                "Открыты сейчас, нет незавершённых задач",
            ),
            (
                "late",
                "С просрочкой",
                "Открыты сейчас, есть просроченные задачи",
            ),
        ] {
            let value = stats[key].as_str().ok_or("Показатель недоступен")?;
            let warn = matches!(key, "no_task" | "late") && value != "0";
            if warn {
                questions.push(if key == "no_task" {
                    "Каким сделкам нужно назначить следующий шаг?"
                } else {
                    "Кто возьмёт просроченные задачи и когда их закроет?"
                })
            }
            let value = if key == "amount" {
                format!("{value} {currency}")
            } else {
                value.to_string()
            };
            cards.push(json!({"key":key,"title":title,"value":value,"hint":hint,"status":if warn{"warn"}else{"neutral"}}));
        }
        let names = visible
            .into_iter()
            .filter(|(id, _)| pipes.contains(id))
            .collect::<std::collections::BTreeMap<_, _>>();
        Ok(
            json!({"ceo":{"cards":cards,"questions":questions},"by_month":stats["by_month"],
            "scope":if new{"new"}else{"all"},"pipeline_names":names,"period":{"from":from,"to":to},"rows_token":""}),
        )
    }
}

mod config;

mod journal;

mod day;

mod sales;
