// CRM 67 — изменённая версия today CRM, 2027-01-01.
// Одно московское «сегодня» на весь каскад, включая переход через полночь.
fn due(c: &Value, now: DateTime<Utc>) -> Result<String> {
    let msk = Duration::hours(3);
    let mut day = (now + msk).date_naive();
    let mut left = num(&c["due_days"]);
    if !(0..=365).contains(&left) {
        return Err(invalid());
    }
    if c["due_mode"] == "workdays" {
        while left > 0 || day.weekday().number_from_monday() > 5 {
            day += Duration::days(1);
            if day.weekday().number_from_monday() <= 5 && left > 0 {
                left -= 1;
            }
        }
    } else {
        day += Duration::days(left);
    }
    let time = text(&c["due_time"]);
    let time = NaiveTime::parse_from_str(if time.is_empty() { "23:59" } else { time }, "%H:%M")
        .map_err(|_| invalid())?;
    Ok((day.and_time(time) - msk)
        .format("%Y-%m-%dT%H:%M:00.000Z")
        .to_string())
}

pub fn trigger_task(
    c: &Value,
    row: &Value,
    now: std::time::SystemTime,
) -> Result<(String, String)> {
    Ok((fill(row, text(&c["title"])), due(c, now.into())?))
}

fn fill(row: &Value, title: &str) -> String {
    static KEY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\{(контакт|компания|сделка|ответственный)\}").unwrap());
    static SPACES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\t-\r\p{Zs}\u{2028}\u{2029}\u{FEFF}]{2,}").unwrap());
    let filled = KEY.replace_all(title, |caps: &regex::Captures<'_>| {
        text(
            &row[match caps[1].to_lowercase().as_str() {
                "контакт" => "contact",
                "компания" => "company",
                "сделка" => "deal",
                _ => "owner",
            }],
        )
    });
    let flat = SPACES.replace_all(&filled, " ");
    let result = flat.trim_matches(space);
    if result.is_empty() { title } else { result }.to_owned()
}
