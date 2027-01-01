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
