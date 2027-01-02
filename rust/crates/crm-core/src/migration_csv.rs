// CRM 67 — изменённая версия today CRM, 2027-01-02.
//! Выгрузка сделок ОМА файлом. Работает и у аккаунта с истёкшей
//! подпиской, где API уже закрыт. Файл раскладывается в те же папки воронок, что пишет
//! выгрузка по сети, дальше план, перенос и сверка общие.
//!
//! Номеров воронок, этапов и сотрудников в файле нет: ключами служат их названия, у
//! контакта и компании без номера — хеш. Повторная загрузка того же файла копий не даёт.
pub fn note_id(parts: &Value) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(crate::json_bytes(parts));
    let n = u128::from_be_bytes(hash[..16].try_into().expect("16 байт из 32"));
    format!("0{n}")
}
use crate::{
    csv_input::Records,
    import_input::sheet::{clean, cut, lower},
};
use indexmap::IndexMap;
use regex::Regex;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    io,
    sync::LazyLock,
};

pub const MAX_BYTES: u64 = 20 * 1024 * 1024;
pub const TOO_BIG: &str = "Файл больше 20 МБ. Выгрузите сделки из ОМА частями, например по воронкам, и загрузите файлы по очереди: повторная загрузка дольёт новое в те же воронки";
pub const ACCOUNT_PREFIX: &str = "amo-csv:";
// Версия правил скачивания файлов: выгрузка прежней версии повторяется. 2 — старые вложения без file_uuid.
pub const FILES_VERSION: i64 = 2;

const PIPELINE: &str = "Воронка ОМА";
const NAME_MAX: usize = 100;
const NOTE_MAX: usize = 10_000;
const WON: &[&str] = &[
    "успешно реализовано",
    "успешно",
    "closed - won",
    "closed won",
    "won",
    "successfully realized",
];
const LOST: &[&str] = &[
    "закрыто и не реализовано",
    "не реализовано",
    "closed - lost",
    "closed lost",
    "lost",
];
const UNSORTED: &[&str] = &["неразобранное", "incoming leads", "unsorted"];

#[derive(Debug)]
pub enum Fail {
    // Текст уходит на экран как есть.
    Human(String),
    Io(io::Error),
}
impl From<io::Error> for Fail {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
pub(crate) fn human<T>(text: impl Into<String>) -> Result<T, Fail> {
    Err(Fail::Human(text.into()))
}

// ── колонки ──

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Entity {
    Deal,
    Contact,
    Company,
}
use Entity::{Company, Contact, Deal};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Role {
    DealId,
    DealName,
    Price,
    Stage,
    Pipeline,
    Owner,
    Created,
    Updated,
    Tags,
    ContactId,
    ContactName,
    FirstName,
    LastName,
    Position,
    ContactOwner,
    CompanyId,
    Company,
    ContactCompany,
    CompanyOwner,
    Website,
    Address,
}

const DEAL: &[Option<Entity>] = &[Some(Deal), None];
const PERSON: &[Option<Entity>] = &[Some(Contact), None];
const FIRM: &[Option<Entity>] = &[Some(Company), None];
const PLAIN: &[Option<Entity>] = &[None];
const ONLY_CONTACT: &[Option<Entity>] = &[Some(Contact)];
const ONLY_COMPANY: &[Option<Entity>] = &[Some(Company)];

// Название колонки и приписка сущности. Первая подходящая строка выигрывает: «Имя» без
// приписки — имя контакта, «Название» — сделки.
type RoleRow = (Role, &'static [&'static str], &'static [Option<Entity>]);
const ROLES: &[RoleRow] = &[
    (
        Role::DealId,
        &["id", "id сделки", "номер сделки", "lead id", "deal id"],
        DEAL,
    ),
    (
        Role::DealName,
        &[
            "название сделки",
            "название",
            "сделка",
            "имя сделки",
            "lead name",
            "lead title",
            "deal name",
            "name",
        ],
        DEAL,
    ),
    (
        Role::Price,
        &[
            "бюджет",
            "бюджет сделки",
            "сумма",
            "budget",
            "sale",
            "price",
        ],
        DEAL,
    ),
    (
        Role::Stage,
        &[
            "этап сделки",
            "этап",
            "статус",
            "статус сделки",
            "stage",
            "status",
            "lead status",
        ],
        DEAL,
    ),
    (
        Role::Pipeline,
        &["воронка", "воронка сделки", "pipeline"],
        DEAL,
    ),
    (
        Role::Owner,
        &[
            "ответственный",
            "ответственный за сделку",
            "responsible",
            "responsible user",
            "lead owner",
        ],
        DEAL,
    ),
    (
        Role::Created,
        &[
            "дата создания",
            "дата создания сделки",
            "created",
            "created at",
            "date created",
        ],
        DEAL,
    ),
    (
        Role::Updated,
        &[
            "дата редактирования",
            "дата изменения",
            "updated at",
            "modified",
        ],
        DEAL,
    ),
    (
        Role::Tags,
        &["теги", "теги сделки", "tags", "lead tags"],
        DEAL,
    ),
    (Role::ContactId, &["id", "id контакта"], ONLY_CONTACT),
    (Role::ContactId, &["id контакта", "contact id"], PLAIN),
    (
        Role::ContactName,
        &[
            "полное имя контакта",
            "основной контакт",
            "контакт",
            "имя контакта",
            "фио",
            "фио контакта",
            "contact",
            "contact name",
            "contact full name",
            "main contact",
            "full name",
        ],
        PERSON,
    ),
    (
        Role::ContactName,
        &["полное имя", "имя", "name", "название"],
        ONLY_CONTACT,
    ),
    (Role::FirstName, &["имя", "first name"], PLAIN),
    (Role::LastName, &["фамилия", "last name"], PERSON),
    (
        Role::Position,
        &["должность", "position", "job title"],
        PERSON,
    ),
    (
        Role::ContactOwner,
        &["ответственный за контакт", "contact responsible"],
        PLAIN,
    ),
    (Role::ContactOwner, &["ответственный"], ONLY_CONTACT),
    (Role::CompanyId, &["id", "id компании"], ONLY_COMPANY),
    (Role::CompanyId, &["id компании", "company id"], PLAIN),
    (
        Role::Company,
        &[
            "компания",
            "название компании",
            "компания сделки",
            "company",
            "company name",
        ],
        DEAL,
    ),
    (
        Role::Company,
        &["название", "название компании", "name", "компания"],
        ONLY_COMPANY,
    ),
    (
        Role::ContactCompany,
        &["компания контакта", "contact company"],
        PLAIN,
    ),
    (Role::ContactCompany, &["компания"], ONLY_CONTACT),
    (Role::CompanyOwner, &["ответственный за компанию"], PLAIN),
    (Role::CompanyOwner, &["ответственный"], ONLY_COMPANY),
    (Role::Website, &["web", "сайт", "website", "url"], FIRM),
    (Role::Address, &["адрес", "address"], FIRM),
];

// Кто правил и ближайшая задача: места в CRM им нет, примечанию они тоже не нужны.
const SERVICE: &[&str] = &[
    "кем создана",
    "кем создан",
    "кем изменена",
    "кем изменен",
    "изменено",
    "изменена",
    "последнее изменение",
    "ближайшая задача",
    "дата ближайшей задачи",
    "закрыта",
    "сделка закрыта",
    "группа",
    "created by",
    "modified by",
    "updated by",
    "closest task",
];

fn header(raw: &str) -> (String, Option<Entity>) {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r" *\((контакт|контакта|контакты|компания|компании|сделка|сделки|contact|company|lead|deal)\)$").unwrap()
    });
    let key = lower(&clean(raw)).replace(['₽', '$', '€'], "");
    let key = key.trim_end_matches(|c| crate::space(c) || ":*,.;".contains(c));
    let key = crate::import_input::sheet::squash(key);
    let Some(m) = SUFFIX.captures(&key) else {
        return (key, None);
    };
    let entity = match &m[1] {
        "контакт" | "контакта" | "контакты" | "contact" => Contact,
        "компания" | "компании" | "company" => Company,
        _ => Deal,
    };
    let head = key[..m.get(0).unwrap().start()].trim().to_owned();
    (head, Some(entity))
}

#[derive(Default)]
struct Columns {
    roles: HashMap<Role, Vec<usize>>,
    // Номер колонки, мобильный ли, компании ли.
    phones: Vec<(usize, bool, bool)>,
    emails: Vec<(usize, bool)>,
    notes: Vec<usize>,
    other: Vec<(usize, String)>,
}

impl Columns {
    fn new(head: &[String]) -> Self {
        static PHONE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(рабочий |рабочий прямой |мобильный |домашний |другой |сотовый )?телефон( [0-9]+)?$|^(work |work direct |mobile |home |other |direct )?phone( [0-9]+)?$").unwrap()
        });
        static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(рабочий |личный |другой )?(email|e-mail)( [0-9]+)?$|^(рабочая |личная |другая )?почта( [0-9]+)?$|^(work |personal |other )?(email|e-mail)( [0-9]+)?$").unwrap()
        });
        static NOTE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(примечание|примечания|note|notes)( [0-9]+)?$").unwrap()
        });
        let mut out = Self::default();
        for (at, raw) in head.iter().enumerate() {
            let (key, entity) = header(raw);
            let key = key.as_str();
            if key.is_empty() {
                continue;
            }
            let role = ROLES
                .iter()
                .find(|(_, names, of)| names.contains(&key) && of.contains(&entity));
            if let Some((role, ..)) = role {
                out.roles.entry(*role).or_default().push(at);
            } else if PHONE.is_match(key) {
                let mobile = ["мобильный", "сотовый", "mobile"]
                    .iter()
                    .any(|w| key.contains(w));
                out.phones.push((at, mobile, entity == Some(Company)));
            } else if EMAIL.is_match(key) {
                out.emails.push((at, entity == Some(Company)));
            } else if NOTE.is_match(key) && !matches!(entity, Some(Contact | Company)) {
                out.notes.push(at);
            } else if !SERVICE.contains(&key) {
                out.other.push((at, clean(raw)));
            }
        }
        out
    }

    fn cell<'r>(&self, row: &'r [String], at: usize) -> &'r str {
        row.get(at).map_or("", String::as_str)
    }
    fn one(&self, row: &[String], role: Role) -> String {
        self.roles
            .get(&role)
            .map(|at| clean(self.cell(row, at[0])))
            .unwrap_or_default()
    }
    fn first(&self, row: &[String], role: Role) -> String {
        self.roles
            .get(&role)
            .into_iter()
            .flatten()
            .map(|at| clean(self.cell(row, *at)))
            .find(|s| !s.is_empty())
            .unwrap_or_default()
    }
    // Телефоны с отметкой «мобильный»: колонки компании или остальные.
    fn phones(&self, row: &[String], company: bool) -> Vec<(String, bool)> {
        self.phones
            .iter()
            .filter(|(.., c)| *c == company)
            .flat_map(|(at, mobile, _)| split(self.cell(row, *at)).map(|v| (v, *mobile)))
            .collect()
    }
    fn emails(&self, row: &[String], company: bool) -> Vec<String> {
        self.emails
            .iter()
            .filter(|(_, c)| *c == company)
            .flat_map(|(at, _)| split(self.cell(row, *at)))
            .collect()
    }
}

// ── значения ──

fn split(s: &str) -> impl Iterator<Item = String> {
    s.split([',', ';', '\n'])
        .map(clean)
        .filter(|s| !s.is_empty())
}

// Невидимые знаки и апостроф-метка уходят, переводы строк остаются.
fn note_text(raw: &str) -> String {
    let s = raw
        .replace(
            [
                '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{feff}', '\u{ad}',
            ],
            "",
        )
        .replace('\u{a0}', " ")
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let last = s.matches('\n').count();
    let lines: Vec<_> = s
        .split('\n')
        .enumerate()
        .map(|(i, l)| {
            if i < last {
                l.trim_end_matches([' ', '\t'])
            } else {
                l
            }
        })
        .collect();
    let s = lines.join("\n");
    let s = s.trim_matches(crate::space);
    match s.strip_prefix('\'') {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit() || "+@(".contains(c)) => rest,
        _ => s,
    }
    .to_owned()
}

// Пробелы и знак валюты убираются, запятая десятичная, до рубля. Непонятное — ноль.
fn price(raw: &str) -> i64 {
    let s = clean(raw)
        .replace(|c| crate::space(c) || "₽$€".contains(c), "")
        .replacen(',', ".", 1);
    let n = if s.is_empty() {
        0.0
    } else {
        crate::query::number(&s).unwrap_or_default()
    };
    // Math.round: половина вверх, без потери точности у 0,49999999999999994.
    let n = if n - n.floor() >= 0.5 {
        n.ceil()
    } else {
        n.floor()
    };
    if (0.0..=9_007_199_254_740_991.0).contains(&n) {
        n as i64
    } else {
        0
    }
}

// Московское время ОМА → unix-секунды.
fn unix(raw: &str) -> Option<i64> {
    static RU: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([0-9]{1,2})\.([0-9]{1,2})\.([0-9]{4})(?:[ ,T]+([0-9]{1,2}):([0-9]{2})(?::([0-9]{2}))?)?$").unwrap()
    });
    static ISO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^([0-9]{4})-([0-9]{2})-([0-9]{2})(?:[ T]([0-9]{2}):([0-9]{2})(?::([0-9]{2}))?)?$",
        )
        .unwrap()
    });
    let v = clean(raw);
    let (m, [y, mo, d]) = match RU.captures(&v) {
        Some(m) => (m, [3, 2, 1]),
        None => (ISO.captures(&v)?, [1, 2, 3]),
    };
    let n = |i: usize| {
        m.get(i)
            .map_or(0, |s| s.as_str().parse::<i64>().unwrap_or(0))
    };
    let (year, month, day, h, min, s) = (n(y), n(mo), n(d), n(4), n(5), n(6));
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || min > 59 || s > 59 {
        return None;
    }
    // Date.UTC: год до 100 — двадцатый век, 31-е число короткого месяца уходит в следующий.
    let year = if year < 100 { year + 1900 } else { year };
    let start = chrono::NaiveDate::from_ymd_opt(year as i32, month as u32, 1)?;
    let days = start.and_time(chrono::NaiveTime::MIN).and_utc().timestamp() / 86400 + day - 1;
    Some(days * 86400 + (h - 3) * 3600 + min * 60 + s)
}

fn hash(parts: &Value) -> String {
    let sum = Sha256::digest(crate::json_bytes(parts));
    format!("{sum:x}")[..20].to_owned()
}

fn source_number(s: &str) -> bool {
    s.len() <= 18 && crate::query::digits(s)
}

fn or(s: String, fallback: &str) -> String {
    if s.is_empty() { fallback.into() } else { s }
}

// UTF-8, а не UTF-8 — Windows-1251: так сохраняет старый Excel.
pub fn decode(bytes: &[u8]) -> Cow<'_, str> {
    const HIGH: [u16; 64] = [
        0x402, 0x403, 0x201A, 0x453, 0x201E, 0x2026, 0x2020, 0x2021, 0x20AC, 0x2030, 0x409, 0x2039,
        0x40A, 0x40C, 0x40B, 0x40F, 0x452, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014,
        0x98, 0x2122, 0x459, 0x203A, 0x45A, 0x45C, 0x45B, 0x45F, 0xA0, 0x40E, 0x45E, 0x408, 0xA4,
        0x490, 0xA6, 0xA7, 0x401, 0xA9, 0x404, 0xAB, 0xAC, 0xAD, 0xAE, 0x407, 0xB0, 0xB1, 0x406,
        0x456, 0x491, 0xB5, 0xB6, 0xB7, 0x451, 0x2116, 0x454, 0xBB, 0x458, 0x405, 0x455, 0x457,
    ];
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.into();
    }
    bytes
        .iter()
        .map(|b| match b {
            0..=0x7F => *b as char,
            0x80..=0xBF => char::from_u32(HIGH[*b as usize - 0x80].into()).unwrap(),
            _ => char::from_u32(0x410 + u32::from(*b) - 0xC0).unwrap(),
        })
        .collect::<String>()
        .into()
}

// ── модель ──
// Значения лежат плоскими полями: готовый JSON каждой сделки занимал бы в разы больше.

#[derive(serde::Serialize, serde::Deserialize)]
pub struct User {
    pub id: String,
    pub name: String,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct CompanyCard {
    pub id: String,
    pub name: String,
    pub owner: Option<String>,
    pub phones: Vec<(String, bool)>,
    pub emails: Vec<String>,
    pub website: String,
    pub address: String,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct ContactCard {
    pub id: String,
    pub name: String,
    pub owner: Option<String>,
    pub phones: Vec<(String, bool)>,
    pub emails: Vec<String>,
    pub position: String,
    pub company: Option<String>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct DealRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Box<RemoteDeal>>,
    pub id: String,
    pub name: String,
    pub price: i64,
    pub stage: Option<String>,
    pub owner: Option<String>,
    pub created: Option<i64>,
    pub updated: Option<i64>,
    pub tags: Vec<String>,
    pub contact: Option<ContactCard>,
    // Компания сделки первой, за ней компания контакта, если она другая.
    pub companies: Vec<CompanyCard>,
    pub company: Option<String>,
    pub notes: Vec<(String, String)>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct RemoteField {
    pub source: String,
    pub kind: String,
    pub name: String,
    pub ty: String,
    pub options: Vec<String>,
    pub values: std::collections::BTreeMap<String, String>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PipelineRows {
    #[serde(default)]
    pub fields: Vec<RemoteField>,
    pub source_id: usize,
    pub key: String,
    pub name: String,
    pub stages: IndexMap<String, String>,
    pub deals: Vec<DealRow>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct DirectoryRows {
    pub contacts: Vec<ContactCard>,
    pub companies: Vec<CompanyCard>,
    pub fields: Vec<RemoteField>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub enum CardEvent {
    Note {
        body: String,
        by: Option<String>,
        created: Option<i64>,
    },
    Task(RemoteTask),
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct CardActivity {
    pub company: bool,
    pub target: String,
    pub event: CardEvent,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct RemoteFile {
    pub kind: String,
    pub target: String,
    pub name: String,
    pub mime: String,
    pub bytes: usize,
    pub body: String,
    pub author: Option<String>,
    pub created: Option<i64>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Model {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub files: std::collections::BTreeMap<String, RemoteFile>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub activity: std::collections::BTreeMap<String, CardActivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loose: Option<DirectoryRows>,
    pub pipelines: Vec<PipelineRows>,
    pub users: Vec<User>,
    pub no_id: usize,
    pub repeated: usize,
}

fn user(users: &mut IndexMap<String, User>, name: &str) -> Option<String> {
    let name = cut(name, 120);
    if name.is_empty() {
        return None;
    }
    let key = lower(&name);
    let user = users.entry(key).or_insert_with_key(|key| User {
        id: format!("csv-user-{}", hash(&json!(["user", key]))),
        name,
    });
    Some(user.id.clone())
}

fn company_key(name: &str) -> String {
    format!("csv-company-{}", hash(&json!(["company", lower(name)])))
}

fn contact(cols: &Columns, row: &[String], firm: &str) -> Option<ContactCard> {
    let phones = cols.phones(row, false);
    let emails = cols.emails(row, false);
    let mut name = cols.first(row, Role::ContactName);
    if name.is_empty() {
        name = [Role::FirstName, Role::LastName]
            .map(|r| cols.first(row, r))
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
    }
    let name = cut(&name, 255);
    if name.is_empty() && phones.is_empty() && emails.is_empty() {
        return None;
    }
    let mut id = cols.first(row, Role::ContactId);
    if !source_number(&id) {
        let mut digits: Vec<String> = phones
            .iter()
            .map(|(p, _)| p.chars().filter(char::is_ascii_digit).collect())
            .collect();
        digits.sort_unstable();
        let mut mails: Vec<_> = emails.iter().map(|e| lower(e)).collect();
        mails.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        // Без телефона и почты тёзки из разных компаний остаются разными людьми.
        let firm = if phones.is_empty() && emails.is_empty() {
            lower(firm)
        } else {
            String::new()
        };
        id = format!(
            "csv-contact-{}",
            hash(&json!(["contact", lower(&name), digits, mails, firm]))
        );
    }
    Some(ContactCard {
        id,
        name,
        owner: None,
        phones,
        emails,
        position: cols.first(row, Role::Position),
        company: None,
    })
}

pub fn read(text: &str) -> Result<Model, Fail> {
    let mut records = Records::new(text);
    let mut next = || {
        records
            .next()
            .transpose()
            .or_else(|e| human(format!("Файл не похож на CSV: {e}")))
    };
    let Some(head) = next()? else {
        return human("Файл пустой");
    };
    let cols = Columns::new(&head);
    if !cols.roles.contains_key(&Role::DealId) {
        return human(
            "В файле нет колонки «ID» с номером сделки. Выгрузите сделки из ОМА заново: «Сделки → список → ⋯ → Экспорт → CSV»",
        );
    }
    if !cols.roles.contains_key(&Role::DealName) {
        return human("В файле нет колонки «Название сделки»");
    }

    let mut pipelines = IndexMap::<String, PipelineRows>::new();
    let mut users = IndexMap::new();
    let mut seen = HashSet::new();
    let (mut no_id, mut repeated, mut rows) = (0, 0, 0);
    while let Some(row) = next()? {
        let row = row.as_slice();
        rows += 1;
        let id = cols.one(row, Role::DealId);
        let id = id.strip_prefix('#').unwrap_or(&id);
        let Some(id) = source_number(id)
            .then(|| id.parse::<u64>().ok())
            .flatten()
            .filter(|n| *n > 0)
        else {
            no_id += 1;
            continue;
        };
        if !seen.insert(id) {
            repeated += 1;
            continue;
        }
        let id = id.to_string();
        let pipeline = cut(&or(cols.first(row, Role::Pipeline), PIPELINE), NAME_MAX);
        let stage = cut(&cols.first(row, Role::Stage), NAME_MAX);
        let stage_key = (!stage.is_empty()).then(|| lower(&stage));
        let created = unix(&cols.first(row, Role::Created));
        let owner = user(&mut users, &cols.first(row, Role::Owner));

        let company = cut(&cols.first(row, Role::Company), 255);
        let firm = or(cut(&cols.first(row, Role::ContactCompany), 255), &company);
        let deal_company = or(company.clone(), &firm);
        let number = cols.first(row, Role::CompanyId);
        let deal_company_id = if deal_company.is_empty() {
            None
        } else if !company.is_empty() && source_number(&number) {
            Some(number)
        } else {
            Some(company_key(&deal_company))
        };
        let firm_id = if firm.is_empty() {
            None
        } else if lower(&firm) == lower(&deal_company) {
            deal_company_id.clone()
        } else {
            Some(company_key(&firm))
        };
        let mut companies = vec![];
        if let Some(id) = &deal_company_id {
            companies.push(CompanyCard {
                id: id.clone(),
                name: deal_company,
                owner: user(&mut users, &cols.first(row, Role::CompanyOwner))
                    .or_else(|| owner.clone()),
                phones: cols.phones(row, true),
                emails: cols.emails(row, true),
                website: cols.first(row, Role::Website),
                address: cols.first(row, Role::Address),
            });
        }
        if let Some(id) = &firm_id
            && firm_id != deal_company_id
        {
            companies.push(CompanyCard {
                id: id.clone(),
                name: firm.clone(),
                owner: owner.clone(),
                phones: vec![],
                emails: vec![],
                website: String::new(),
                address: String::new(),
            });
        }
        let contact = contact(&cols, row, &firm).map(|mut c| {
            c.owner =
                user(&mut users, &cols.first(row, Role::ContactOwner)).or_else(|| owner.clone());
            c.company = firm_id;
            c
        });

        // Каждая колонка «Примечание» — своим примечанием, незнакомые — одним общим.
        // Номер зависит от сделки и колонки: повторная загрузка его узнаёт по карте.
        let mut notes = vec![];
        for at in &cols.notes {
            let text = cut(&note_text(cols.cell(row, *at)), NOTE_MAX);
            if !text.is_empty() {
                notes.push((note_id(&json!(["amo-csv", id, "note", at])), text));
            }
        }
        let rest: Vec<_> = cols
            .other
            .iter()
            .map(|(at, title)| (title, note_text(cols.cell(row, *at))))
            .filter(|(_, v)| !v.is_empty())
            .map(|(title, v)| format!("{title}: {v}"))
            .collect();
        if !rest.is_empty() {
            let text = format!("Прочие поля из выгрузки ОМА\n{}", rest.join("\n"));
            notes.push((
                note_id(&json!(["amo-csv", id, "other"])),
                cut(&text, NOTE_MAX),
            ));
        }

        let name = cut(&cols.one(row, Role::DealName), 255);
        let pipe = pipelines
            .entry(lower(&pipeline))
            .or_insert_with_key(|key| PipelineRows {
                source_id: 0,
                fields: vec![],
                key: key.clone(),
                name: pipeline,
                stages: IndexMap::new(),
                deals: vec![],
            });
        if let Some(key) = &stage_key {
            pipe.stages.entry(key.clone()).or_insert(stage);
        }
        pipe.deals.push(DealRow {
            extra: None,
            name: or(name, &format!("Сделка {id}")),
            id,
            price: price(&cols.first(row, Role::Price)),
            stage: stage_key,
            owner,
            created,
            updated: unix(&cols.first(row, Role::Updated)).or(created),
            tags: split(&cols.first(row, Role::Tags))
                .map(|t| cut(&t, 100))
                .collect(),
            contact,
            companies,
            company: deal_company_id,
            notes,
        });
    }
    if rows == 0 {
        return human("В файле нет строк со сделками: нужен заголовок и хотя бы одна строка");
    }
    if pipelines.is_empty() {
        return human(if no_id > 0 {
            format!(
                "Ни у одной строки нет номера сделки в колонке «ID» (строк без номера: {no_id})"
            )
        } else {
            "В файле нет сделок".into()
        });
    }
    for (i, p) in pipelines.values_mut().enumerate() {
        p.source_id = i + 1;
    }
    Ok(Model {
        files: Default::default(),
        activity: Default::default(),
        loose: None,
        pipelines: pipelines.into_values().collect(),
        users: users.into_values().collect(),
        no_id,
        repeated,
    })
}

// «Неразобранное» первым, рабочие по порядку появления, затем «успешно» и «закрыто».
// Закрывающих этапов в файле может не быть, в воронке CRM они нужны всегда.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct RemoteStep {
    pub stage: String,
    pub by: Option<String>,
    pub at: Option<i64>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct RemoteNote {
    pub by: Option<String>,
    pub at: Option<i64>,
    pub kind: String,
    pub duration: Option<i64>,
    pub subject: String,
}
impl RemoteNote {
    pub fn communication(&self) -> Option<(&str, &str)> {
        match self.kind.as_str() {
            "call_in" => Some(("call", "incoming")),
            "call_out" => Some(("call", "outgoing")),
            "email_in" => Some(("email", "incoming")),
            "email_out" => Some(("email", "outgoing")),
            _ => None,
        }
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct RemoteDeal {
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub note_meta: std::collections::BTreeMap<String, RemoteNote>,
    #[serde(default)]
    pub contacts: Vec<ContactCard>,
    #[serde(default)]
    pub history: Vec<RemoteStep>,
    pub description: String,
    pub source: String,
    pub tasks: Vec<RemoteTask>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub struct RemoteTask {
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub task_type: String,
    #[serde(default)]
    pub minutes: i64,
    pub id: String,
    pub text: String,
    pub owner: Option<String>,
    pub due: Option<i64>,
    pub created: Option<i64>,
    pub completed: Option<i64>,
    pub result: String,
}

impl DealRow {
    pub fn contacts(&self) -> impl Iterator<Item = &ContactCard> {
        self.contact
            .iter()
            .chain(self.extra.iter().flat_map(|x| &x.contacts))
    }
}
pub fn stages(pipe: &PipelineRows) -> Vec<Value> {
    let kind = |key: &str| {
        if WON.contains(&key) {
            "won"
        } else if LOST.contains(&key) {
            "lost"
        } else {
            "active"
        }
    };
    let mut all: Vec<_> = pipe
        .stages
        .iter()
        .map(|(key, name)| (key.as_str(), name.as_str(), kind(key)))
        .collect();
    all.sort_by_key(|(key, _, kind)| match *kind {
        _ if UNSORTED.contains(key) => 0,
        "active" => 1,
        "won" => 2,
        _ => 3,
    });
    let has = |all: &[(&str, &str, &str)], kind| all.iter().any(|s| s.2 == kind);
    if !has(&all, "active") {
        all.insert(0, ("новая", "Новая", "active"));
    }
    if !has(&all, "won") {
        all.push(("успешно реализовано", "Успешно реализовано", "won"));
    }
    if !has(&all, "lost") {
        all.push((
            "закрыто и не реализовано",
            "Закрыто и не реализовано",
            "lost",
        ));
    }
    all.into_iter()
        .enumerate()
        .map(|(i, (id, name, kind))| {
            let color = match kind {
                "won" => "#a9ddb1",
                "lost" => "#e5e7eb",
                _ => "#dce7fb",
            };
            json!({"id": id, "name": name, "sort": i + 1, "kind": kind, "color": color})
        })
        .collect()
}

pub fn overview(model: &Model, name: &str) -> Value {
    let pipelines: Vec<_> = model
        .pipelines
        .iter()
        .enumerate()
        .map(|(i, p)| json!({"id": i + 1, "name": p.name, "archived": false, "deals": p.deals.len()}))
        .collect();
    json!({
        "source": "amo_csv",
        "account": {"name": name},
        "pipelines": pipelines,
        "users": model.users.iter().map(user_json).collect::<Vec<_>>(),
        "deals": model.pipelines.iter().map(|p| p.deals.len()).sum::<usize>(),
        "skipped": {"noId": model.no_id, "duplicateId": model.repeated},
    })
}

// ── папка воронки ──

pub fn user_json(u: &User) -> Value {
    json!({"id": u.id, "name": u.name, "email": ""})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        assert_eq!(
            header("Рабочий телефон (контакт):"),
            ("рабочий телефон".into(), Some(Contact))
        );
        assert_eq!(header("Бюджет, ₽"), ("бюджет".into(), None));
        assert_eq!(price("1 500,50 ₽"), 1501);
        assert_eq!(price("-5"), 0);
        assert_eq!(price("много"), 0);
        assert_eq!(unix("17.12.2026 14:05:00"), Some(1_797_505_500));
        assert_eq!(unix("2026-12-17 14:05"), unix("17.12.2026, 14:05"));
        assert_eq!(unix("31.02.2026"), unix("03.03.2026"));
        assert_eq!(unix("32.01.2026"), None);
        assert_eq!(note_text("'+7 916 \r\nдалее\u{200b} "), "+7 916\nдалее");
        assert_eq!(decode(b"\xcf\xf0\xe8\xe2\xe5\xf2 \xb9\x35"), "Привет №5");
    }

    #[test]
    fn empty_and_foreign_files() {
        let text = |s: &str| match read(s) {
            Err(Fail::Human(e)) => e,
            _ => panic!("ожидалась ошибка: {s}"),
        };
        assert_eq!(text(""), "Файл пустой");
        assert!(text("Название\nа").contains("«ID»"));
        assert!(text("ID,Название\n\"1").contains("не похож на CSV"));
        assert!(text("ID,Название\nабв,Сделка").contains("строк без номера: 1"));
    }
}
