// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::space;
const MAX_SAFE: f64 = 9_007_199_254_740_991.;

pub type Aliases = &'static [(&'static str, &'static [&'static str])];

// Заголовки выгрузки сделок amoCRM тоже подходят: «Этап сделки», «Бюджет ₽».
pub const DEALS: Aliases = &[
    ("name", &["name", "название", "название сделки", "сделка"]),
    ("stage", &["stage_name", "этап", "этап сделки", "статус"]),
    ("loss", &["loss_reason", "причина отказа"]),
    (
        "price",
        &["price", "amount", "бюджет", "бюджет ₽", "сумма", "цена"],
    ),
    ("company", &["company_name", "компания"]),
    (
        "contact",
        &[
            "contact_name",
            "контакт",
            "полное имя контакта",
            "основной контакт",
        ],
    ),
    ("owner", &["owner_name", "ответственный"]),
    ("source", &["source", "источник"]),
    ("tags", &["tags", "теги"]),
    ("description", &["description", "описание"]),
];
pub const CONTACTS: Aliases = &[
    ("name", &["name", "имя", "имя контакта", "контакт"]),
    ("first_name", &["first_name"]),
    ("last_name", &["last_name", "фамилия"]),
    ("company", &["company_name", "компания"]),
    ("position", &["position", "должность"]),
    (
        "phone",
        &["phone", "телефон", "мобильный", "мобильный телефон"],
    ),
    ("work_phone", &["work_phone", "рабочий", "рабочий телефон"]),
    ("email", &["email", "почта", "e-mail"]),
    ("email2", &["email2", "почта 2", "e-mail 2"]),
    ("email3", &["email3", "почта 3", "e-mail 3"]),
    ("notes", &["notes", "примечание", "описание"]),
    ("tags", &["tags", "теги"]),
    ("owner", &["owner_name", "ответственный"]),
];
pub const COMPANIES: Aliases = &[
    (
        "name",
        &["name", "название", "название компании", "компания"],
    ),
    ("website", &["website", "сайт"]),
    ("phone", &["phone", "телефон"]),
    ("email", &["email", "почта", "e-mail"]),
    ("email2", &["email2", "почта 2", "e-mail 2"]),
    ("email3", &["email3", "почта 3", "e-mail 3"]),
    ("notes", &["notes", "примечание", "описание"]),
    ("tags", &["tags", "теги"]),
    ("owner", &["owner_name", "ответственный"]),
];

// Кавычка открывает кусок и посреди поля, перевод строки —
// LF, CRLF или одиночный CR, строки из пустых ячеек пропускаются. Строки отдаются по
// одной: выгрузка ОМА на 20 МБ (переезд) таблицей целиком в памяти не лежит.
pub struct Records<'a> {
    rest: &'a str,
    sep: char,
    done: bool,
}

impl<'a> Records<'a> {
    pub fn new(source: &'a str) -> Self {
        let text = source.strip_prefix('\u{feff}').unwrap_or(source);
        let head = text.split('\n').next().unwrap_or_default();
        let count = |mark| head.matches(mark).count();
        Self {
            rest: text,
            sep: if count(';') > count(',') { ';' } else { ',' },
            done: false,
        }
    }

    // Строка до перевода строки или до конца файла.
    fn record(&mut self) -> std::result::Result<Vec<String>, &'static str> {
        let mut record = vec![];
        let mut field = String::new();
        while let Some(ch) = self.rest.chars().next() {
            if ch == '"' {
                self.rest = &self.rest[1..];
                loop {
                    let end = self.rest.find('"').ok_or("Незакрытая кавычка в CSV")?;
                    field.push_str(&self.rest[..end]);
                    self.rest = &self.rest[end + 1..];
                    let Some(next) = self.rest.strip_prefix('"') else {
                        break;
                    };
                    field.push('"');
                    self.rest = next;
                }
            } else if ch == self.sep {
                record.push(std::mem::take(&mut field));
                self.rest = &self.rest[1..];
            } else if ch == '\n' || ch == '\r' {
                self.rest = self.rest.strip_prefix("\r\n").unwrap_or(&self.rest[1..]);
                record.push(field);
                return Ok(record);
            } else {
                let stop = self.rest.find(['"', self.sep, '\n', '\r']);
                let (text, rest) = self.rest.split_at(stop.unwrap_or(self.rest.len()));
                field.push_str(text);
                self.rest = rest;
            }
        }
        self.done = true;
        record.push(field);
        Ok(record)
    }
}

impl Iterator for Records<'_> {
    type Item = std::result::Result<Vec<String>, &'static str>;
    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            match self.record() {
                Ok(row) if row.iter().all(|s| s.trim_matches(space).is_empty()) => {}
                Err(e) => {
                    self.done = true;
                    return Some(Err(e));
                }
                row => return Some(row),
            }
        }
        None
    }
}

// Бюджет: пробелы и ₽ убираются, первая запятая становится точкой, округление как Math.round.
pub fn money(raw: &str) -> Option<f64> {
    let s = raw
        .replace(|c| space(c) || c == '₽', "")
        .replacen(',', ".", 1);
    let n = if s.is_empty() {
        0.
    } else {
        crate::query::number(&s)?
    };
    let floor = n.floor();
    let n = if n - floor >= 0.5 { floor + 1. } else { floor };
    (0. ..=MAX_SAFE).contains(&n).then_some(n)
}
