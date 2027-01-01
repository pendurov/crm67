// CRM 67 — изменённая версия today CRM, 2027-01-01.
/// Роль этапа по названию для воронки без разметки. Тем же правилом размечают и сами отчёты.
pub fn guess_role(name: &str, kind: &str) -> &'static str {
    let n = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| n.contains(w));
    // \bping: перед словом не буква, цифра или _ (граница слова ASCII в JavaScript).
    let ping = || {
        n.match_indices("ping").any(|(i, _)| {
            i == 0 || !matches!(n.as_bytes()[i - 1], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')
        })
    };
    if kind != "active" || has(&["не интерес", "отказ", "уточнит", "найти"])
    {
        ""
    } else if has(&["пинг", "напомн", "follow"]) || ping() {
        "ping"
    } else if has(&[
        "написал",
        "взяли в работу",
        "первое касание",
        "связал",
        "холод",
        "тепл",
        "тёпл",
    ]) {
        "first_touch"
    } else if has(&["интерес", "ответил", "потребност", "квалиф"]) {
        "replied"
    } else if has(&["кп", "предложени"]) {
        "proposal"
    } else if has(&["встреч", "созвон", "демо"]) {
        "meeting"
    } else {
        ""
    }
}

/// Служебная учётка по почте или имени, пока настройку не сохраняли.
pub fn service_guess(name: &str, email: &str) -> bool {
    let prefix = email
        .split(['@', '.', '_', '+', '-'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.eq_ignore_ascii_case("claude")
        || matches!(
            prefix.as_str(),
            "claude" | "bot" | "robot" | "import" | "integration" | "api"
        )
}

pub const TYPES: [(&str, &str); 14] = [
    ("call", "Звонки"),
    ("message", "Сообщения"),
    ("email", "Письма"),
    ("note", "Примечания"),
    ("task_new", "Новые задачи"),
    ("task_done", "Выполнено"),
    ("task_edit", "Правки задач"),
    ("stage", "Этапы"),
    ("edit", "Правки полей"),
    ("created", "Новые записи"),
    ("file", "Файлы"),
    ("deleted", "Удаления"),
    ("access", "Роли и доступ"),
    ("system", "Система"),
];

pub const METRICS: &str = r#"[{"group":"activity","key":"first_touches","title":"Первых касаний","hint":"сделок, где менеджер впервые написал, позвонил или сдвинул этап","fmt":"num","better":1,"per_day":true},
{"group":"activity","key":"pings","title":"Пингов","hint":"напоминаний, пока клиент молчал после первого касания: этап-пинг, задача «пинг» или сообщение, не больше одного на сделку в день","fmt":"num","better":1,"per_day":true},
{"group":"activity","key":"messages","title":"Звонков и сообщений","hint":"исходящие звонки, письма и сообщения, записанные в сделках","fmt":"num","better":1,"per_day":true},
{"group":"activity","key":"tasks_done","title":"Задач выполнено","hint":"закрытые задачи по сделкам выбранных воронок","fmt":"num","better":1,"per_day":true},
{"group":"activity","key":"moves","title":"Переводов по этапам","hint":"сколько раз менеджер передвинул сделку","fmt":"num","better":1,"per_day":true},
{"group":"result","key":"replied","title":"Лид ответил","hint":"сделок, где лид впервые ответил за период","fmt":"num","better":1},
{"group":"result","key":"proposal","title":"Дошли до КП","hint":"этап «КП» или выполненная задача «КП»","fmt":"num","better":1},
{"group":"result","key":"meeting","title":"Дошли до встречи","hint":"этап «встреча» или выполненная задача «Встреча»","fmt":"num","better":1},
{"group":"result","key":"won","title":"Успешных сделок","hint":"закрыты успешно за период","fmt":"num","better":1},
{"group":"result","key":"revenue","title":"Выручка","hint":"бюджет успешных сделок периода","fmt":"money","better":1},
{"group":"result","key":"avg_check","title":"Средний чек","hint":"по успешным сделкам с заполненным бюджетом","fmt":"money","better":1},
{"group":"result","key":"replied_pct","title":"Касание → ответ","hint":"из сделок с первым касанием в периоде лид ответил","fmt":"pct","better":1},
{"group":"result","key":"proposal_pct","title":"Касание → КП","hint":"из сделок с первым касанием в периоде дошли до КП","fmt":"pct","better":1},
{"group":"result","key":"meeting_pct","title":"Касание → встреча","hint":"из сделок с первым касанием в периоде дошли до встречи","fmt":"pct","better":1},
{"group":"result","key":"won_pct","title":"Касание → успех","hint":"из сделок с первым касанием в периоде закрыты успешно","fmt":"pct","better":1},
{"group":"discipline","key":"reaction_min","title":"Скорость первого касания","hint":"медиана от появления сделки до первого действия; у базы — все контакты, у входящих заявок — пришедшие в рабочее время","fmt":"min","better":-1},
{"group":"discipline","key":"on_time_pct","title":"Задачи вовремя","hint":"из задач, закрытых за период, закрыты до срока","fmt":"pct","better":1},
{"group":"discipline","key":"overdue","title":"Просрочено задач сейчас","hint":"открытые задачи со сроком в прошлом","fmt":"num","better":-1,"now":true},
{"group":"discipline","key":"no_task","title":"Без задачи после касания","hint":"открытые сделки, где касание было, а открытой задачи нет; в базе — ещё и без движения дольше порога","fmt":"num","better":-1,"now":true},
{"group":"discipline","key":"abandoned","title":"Брошено","hint":"открытые сделки без задачи и без движения дольше порога; контакты базы до первого касания не считаются","fmt":"num","better":-1,"now":true},
{"group":"discipline","key":"open","title":"Сделок в работе","hint":"открытые сделки менеджера сейчас, для сравнения нагрузки","fmt":"num","better":0,"now":true}]"#;
