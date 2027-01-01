// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::space;
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::LazyLock};
type Result<T> = std::result::Result<T, String>;
fn bad<T>(s: &str) -> Result<T> {
    Err(s.into())
}
pub const MAX_ADDRESSES: usize = 50;
const MAX_REFERENCES: usize = 20;
pub const MAX_SUBJECT: usize = 255;
pub const MAX_TEXT: usize = 60_000;
// Часы отправителя могут спешить: письмо из будущего ложится текущим временем с этим запасом.
// --- адреса и номера писем ---

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Person {
    pub name: String,
    pub address: String,
}

fn units(s: &str) -> usize {
    s.encode_utf16().count()
}

/// slice(0, max) JavaScript без половины суррогатной пары на границе. Node пишет на её
/// месте знак замены (docs/dev/rust-port.md, «Чем ответы Rust отличаются от Node»).
pub fn cut(s: &str, max: usize) -> &str {
    let mut left = max;
    for (at, c) in s.char_indices() {
        if c.len_utf16() > left {
            return &s[..at];
        }
        left -= c.len_utf16();
    }
    s
}

// cleanText: строка без пробелов по краям; не строка — пустая.
fn clean(v: &Value, max: usize) -> String {
    let text = v.as_str().unwrap_or_default().trim_matches(space);
    cut(text, max).to_owned()
}

/// value.replace(/\s+/g, ' ')
pub fn one_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = false;
    for c in s.chars() {
        if !space(c) {
            out.push(c);
        } else if !gap {
            out.push(' ');
        }
        gap = space(c);
    }
    out
}

pub fn is_address(s: &str) -> bool {
    let odd = |c: char| space(c) || "@<>()\",;:\\[]".contains(c);
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    units(s) <= 254
        && (1..=64).contains(&units(local))
        && !local.contains(odd)
        && !domain.contains(odd)
        // Точка с хотя бы одним знаком до и после неё.
        && domain
            .char_indices()
            .any(|(i, c)| c == '.' && i > 0 && i + 1 < domain.len())
}

/// «Ирина <irina@firma.ru>», «irina@firma.ru» или { name, address }; адрес строчными.
fn parse_address(value: &Value) -> Option<Person> {
    let (name, address) = match value {
        Value::Object(_) => (clean(&value["name"], 200), clean(&value["address"], 300)),
        Value::String(raw) => {
            let text = cut(raw.trim_matches(space), 600);
            let angle = text
                .trim_end_matches(space)
                .strip_suffix('>')
                .and_then(|s| s.rsplit_once('<'))
                .filter(|(name, inner)| {
                    !inner.contains('>') && !name.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
                });
            match angle {
                Some((name, inner)) => {
                    let name = name.trim_matches(space);
                    let bare = name
                        .strip_prefix('"')
                        .and_then(|n| n.strip_suffix('"'))
                        .unwrap_or(name);
                    (
                        bare.trim_matches(space).to_owned(),
                        inner.trim_matches(space).to_owned(),
                    )
                }
                None => (String::new(), text.to_owned()),
            }
        }
        _ => return None,
    };
    let address = address.to_lowercase();
    if !is_address(&address) {
        return None;
    }
    let name: String = name
        .chars()
        .filter(|c| !matches!(c, '\0'..='\x1f' | '\x7f'))
        .collect();
    Some(Person {
        name: cut(&name, 200).to_owned(),
        address,
    })
}

// Разделители «,» и «;» вне кавычек: после такого знака в строке чётное число кавычек.
fn split_list(s: &str) -> Vec<&str> {
    let mut after = s.matches('"').count();
    let mut out = Vec::new();
    let mut start = 0;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'"' => after -= 1,
            b',' | b';' if after.is_multiple_of(2) => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// Список адресов поля: массив строк или { name, address }, строка — один адрес или
/// несколько через запятую.
pub fn address_list(value: &Value, field: &str, max: usize) -> Result<Vec<Person>> {
    let items = match value {
        Value::Null => return Ok(Vec::new()),
        Value::String(s) if s.is_empty() => return Ok(Vec::new()),
        Value::String(s) => split_list(s).into_iter().map(Value::from).collect(),
        Value::Array(list) => list.clone(),
        _ => Vec::new(),
    };
    if !(value.is_string() || value.is_array()) || items.len() > max {
        return bad(&format!("{field}: список до {max} адресов"));
    }
    let mut out: Vec<Person> = Vec::new();
    for item in &items {
        if item
            .as_str()
            .is_some_and(|s| s.trim_matches(space).is_empty())
        {
            continue;
        }
        let Some(person) = parse_address(item) else {
            return bad(&format!("{field}: проверьте адрес"));
        };
        if !out.iter().any(|p| p.address == person.address) {
            out.push(person);
        }
    }
    Ok(out)
}

/// Message-ID без угловых скобок.
pub fn message_id(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim_matches(space);
    let text = text
        .strip_prefix('<')
        .and_then(|t| t.strip_suffix('>'))
        .unwrap_or(text)
        .trim_matches(space);
    let valid = (1..=250).contains(&units(text))
        && !text.contains(|c: char| space(c) || matches!(c, '<' | '>'));
    valid.then(|| text.to_owned())
}

/// References: массив номеров или строка «<a@x> <b@y>». Длинная цепочка — первое письмо
/// и последние: первым находится цепочка, последними — письмо, на которое ответили.
pub fn id_list(value: &Value) -> Vec<String> {
    static IDS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<[^<>\s\x{feff}]+>").expect("Выражение"));
    let raw = match value {
        Value::Array(list) => list.iter().take(500).cloned().collect::<Vec<_>>(),
        Value::String(s) => {
            let found = IDS
                .find_iter(s)
                .take(500)
                .map(|m| Value::from(m.as_str()))
                .collect::<Vec<_>>();
            if found.is_empty() {
                s.split(space).take(500).map(Value::from).collect()
            } else {
                found
            }
        }
        _ => Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    for id in raw.iter().filter_map(message_id) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    if out.len() > MAX_REFERENCES {
        out.drain(1..out.len() - (MAX_REFERENCES - 1));
    }
    out
}

/// Тема ответа (src/mail-subject.ts): «Re:» один раз, пустая тема остаётся пустой.
pub fn reply_subject(subject: &str) -> String {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(re|ответ|отв|aw) *(\[[0-9]+\])? *:").expect("Выражение")
    });
    let line = one_line(subject);
    let value = line.trim_matches(space);
    if value.is_empty() || PREFIX.is_match(value) {
        return cut(value, MAX_SUBJECT).to_owned();
    }
    cut(&format!("Re: {value}"), MAX_SUBJECT).to_owned()
}

// --- рассылки и автоответы ---

// Заголовок письма без учёта регистра имени; не строка — пусто.
fn header<'a>(headers: &'a Value, name: &str) -> &'a str {
    headers
        .as_object()
        .and_then(|h| h.iter().find(|(k, _)| k.to_lowercase() == name))
        .and_then(|(_, v)| v.as_str())
        .map_or("", |s| s.trim_matches(space))
}

fn robot(address: &str) -> bool {
    static ROBOT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)^(no-?reply|do-?not-?reply|mailer-daemon|postmaster|bounces?)([+._-].*)?$")
            .expect("Выражение")
    });
    ROBOT.is_match(address.split('@').next().unwrap_or_default())
}

// Причина отказа. Своё письмо из ящика («Отправленные») рассылкой не считается.
pub fn ignore_reason(direction: &str, from: &Person, headers: &Value) -> Option<&'static str> {
    if direction == "outgoing" {
        return None;
    }
    let has = |name: &str| !header(headers, name).is_empty();
    if has("list-id") || has("list-unsubscribe") {
        return Some("list");
    }
    let auto = header(headers, "auto-submitted");
    if (!auto.is_empty() && !auto.eq_ignore_ascii_case("no"))
        || has("x-autoreply")
        || has("x-autorespond")
    {
        return Some("auto");
    }
    if ["bulk", "list", "junk", "auto_reply"]
        .iter()
        .any(|p| header(headers, "precedence").eq_ignore_ascii_case(p))
    {
        return Some("bulk");
    }
    robot(&from.address).then_some("noreply")
}

// --- текст ---

fn decode_entities(text: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(?:#[xX]([0-9a-fA-F]{1,6})|#([0-9]{1,7})|([a-zA-Z]{2,8}));")
            .expect("Выражение")
    });
    ENTITY
        .replace_all(text, |c: &regex::Captures<'_>| {
            if let Some(name) = c.get(3) {
                return match name.as_str().to_ascii_lowercase().as_str() {
                    "amp" => "&",
                    "lt" => "<",
                    "gt" => ">",
                    "quot" => "\"",
                    "apos" => "'",
                    "nbsp" => "\u{a0}",
                    "laquo" => "«",
                    "raquo" => "»",
                    "mdash" => "—",
                    _ => &c[0],
                }
                .to_owned();
            }
            let code = match c.get(1) {
                Some(hex) => u32::from_str_radix(hex.as_str(), 16),
                None => c[2].parse(),
            };
            // Ноль, половины суррогатных пар и числа вне Юникода выбрасываются.
            code.ok()
                .filter(|n| *n > 0)
                .and_then(char::from_u32)
                .map_or_else(String::new, String::from)
        })
        .into_owned()
}

// Блоки <script>, <style>, <head> и <title> вместе с содержимым. Выражений с обратной
// ссылкой в regex нет, а закрывающий тег ищем один раз на имя: разбор остаётся линейным.
fn drop_blocks(html: &str) -> String {
    static OPEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"<(?i-u:(script|style|head|title))(?-u:\b)").expect("Выражение")
    });
    static CLOSE: LazyLock<[(&str, Regex); 4]> = LazyLock::new(|| {
        ["script", "style", "head", "title"].map(|name| {
            let close = format!(r"</(?i-u:{name})[\s\x{{feff}}]*>");
            (name, Regex::new(&close).expect("Выражение"))
        })
    });
    let mut out = String::with_capacity(html.len());
    let (mut copied, mut at) = (0, 0);
    let mut missing = HashSet::new();
    while let Some(open) = OPEN.captures_at(html, at) {
        let whole = open.get(0).expect("Совпадение");
        let (name, close) = CLOSE
            .iter()
            .find(|(name, _)| open[1].eq_ignore_ascii_case(name))
            .expect("Имя из выражения");
        at = whole.end();
        if missing.contains(name) {
            continue;
        }
        match close.find_at(html, at) {
            Some(end) => {
                out.push_str(&html[copied..whole.start()]);
                at = end.end();
                copied = at;
            }
            None => {
                missing.insert(*name);
            }
        }
    }
    out.push_str(&html[copied..]);
    out
}

// HTML письма → простой текст. Разметку CRM не показывает никогда.
fn html_to_text(html: &str) -> String {
    static STEPS: LazyLock<[(Regex, &str); 4]> = LazyLock::new(|| {
        [
            (r"<(?i-u:br)[\s\x{feff}]*/?>", "\n"),
            (
                r"</(?i-u:p|div|li|tr|h[1-6]|blockquote|table)[\s\x{feff}]*>",
                "\n",
            ),
            (r"<(?i-u:li)(?-u:\b)[^>]*>", "• "),
            (r"<[^>]*>", ""),
        ]
        .map(|(re, to)| (Regex::new(re).expect("Выражение"), to))
    });
    static COMMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("Выражение"));
    static TAIL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[ \t\x{a0}]+\n").expect("Выражение"));
    static LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").expect("Выражение"));
    let mut text = drop_blocks(&COMMENT.replace_all(html, ""));
    for (re, to) in STEPS.iter() {
        text = re.replace_all(&text, *to).into_owned();
    }
    let text = decode_entities(&text);
    let text = TAIL.replace_all(&text, "\n");
    LINES
        .replace_all(&text, "\n\n")
        .trim_matches(space)
        .to_owned()
}

/// \r\n и \r — в \n.
pub fn unix_lines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

// Текстовая часть, без неё — из HTML; управляющие символы, кроме \n и \t, убираются.
fn mail_text(text: &Value, html: &Value) -> String {
    let plain = match text.as_str() {
        Some(s) if !s.trim_matches(space).is_empty() => unix_lines(s),
        _ => unix_lines(&html_to_text(html.as_str().unwrap_or_default())),
    };
    let shown: String = plain
        .chars()
        .filter(|c| !matches!(c, '\0'..='\x08' | '\x0b'..='\x1f' | '\x7f'))
        .collect();
    cut(shown.trim_matches(space), MAX_TEXT).to_owned()
}

pub struct Input {
    pub id: String,
    pub direction: &'static str,
    pub status: Option<&'static str>,
    pub created_at: Option<String>,
    pub subject: String,
    pub text: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub from: Person,
    pub to: Vec<Person>,
    pub cc: Vec<Person>,
    // Второй адрес письма: у входящего — отправитель, у исходящего — получатели.
    pub others: Vec<String>,
    pub error_text: Option<String>,
}

pub fn input(
    mailbox: &str,
    direction: &'static str,
    created_at: Option<String>,
    b: &Value,
) -> Result<Input> {
    let Some(id) = message_id(&b["message_id"]) else {
        return bad("Укажите message_id письма");
    };
    let from = if b["from"].is_null() {
        Vec::new()
    } else {
        address_list(&json!([b["from"]]), "from", MAX_ADDRESSES)?
    };
    let to = address_list(&b["to"], "to", MAX_ADDRESSES)?;
    let cc = address_list(&b["cc"], "cc", MAX_ADDRESSES)?;
    let Some(from) = from.into_iter().next() else {
        return bad("Укажите from");
    };
    for field in ["text", "html"] {
        if !b[field].is_null() && !b[field].is_string() {
            return bad(&format!("{field} — строка"));
        }
    }
    let status = match (direction, &b["status"]) {
        ("incoming", _) => None,
        (_, Value::Null) => Some("sent"),
        (_, s) if s == "" || s == "sent" => Some("sent"),
        (_, s) if s == "failed" => Some("failed"),
        _ => return bad("status письма — sent или failed"),
    };
    let own = mailbox.to_lowercase();
    let mut others = if direction == "incoming" {
        vec![from.address.clone()]
    } else {
        to.iter().chain(&cc).map(|p| p.address.clone()).collect()
    };
    others.retain(|a| *a != own);
    Ok(Input {
        id,
        direction,
        status,
        created_at,
        subject: b["subject"].as_str().map_or_else(String::new, |s| {
            cut(one_line(s).trim_matches(space), MAX_SUBJECT).to_owned()
        }),
        text: mail_text(&b["text"], &b["html"]),
        in_reply_to: message_id(&b["in_reply_to"]),
        references: id_list(&b["references"]),
        from,
        to,
        cc,
        others,
        error_text: (status == Some("failed"))
            .then(|| clean(&b["error"], 1000))
            .filter(|s| !s.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_follow_node() {
        let one = |v: Value| parse_address(&v).map(|p| (p.name, p.address));
        let pair = |a: &str, b: &str| Some((a.to_owned(), b.to_owned()));
        assert_eq!(
            one(json!("Ирина <Irina@Firma.ru> ")),
            pair("Ирина", "irina@firma.ru")
        );
        assert_eq!(one(json!("\" И. \" <a@b.c>")), pair("И.", "a@b.c"));
        assert_eq!(one(json!("\" <a@b.c>")), pair("\"", "a@b.c"));
        assert_eq!(one(json!("a@b.c")), pair("", "a@b.c"));
        assert_eq!(
            one(json!({"name": "И\u{1}", "address": " A@b.c "})),
            pair("И", "a@b.c")
        );
        for wrong in [
            "a@b",
            "a@.b",
            "a@b.",
            "a b@c.d",
            "a@b@c.d",
            "<a@b.c",
            "x\ny <a@b.c>",
        ] {
            assert_eq!(one(json!(wrong)), None, "{wrong}");
        }
        assert!(is_address("a@b..c"));
        assert!(!is_address(&format!("{}@b.c", "a".repeat(65))));
        let list = address_list(&json!("\"Петров, И\" <a@b.c>; A@b.c,,d@e.f"), "to", 50).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Петров, И");
        assert!(address_list(&json!(5), "to", 50).is_err());
        assert!(address_list(&json!([null]), "to", 50).is_err());
        assert!(address_list(&json!("a@b.c,,"), "to", 2).is_err());
    }

    #[test]
    fn ids_follow_node() {
        assert_eq!(message_id(&json!(" < a@b > ")).as_deref(), Some("a@b"));
        assert_eq!(message_id(&json!("a b")), None);
        assert_eq!(message_id(&json!("<a")), None);
        assert_eq!(id_list(&json!("<a@x><b@y> мусор <a@x>")), ["a@x", "b@y"]);
        assert_eq!(id_list(&json!("a@x  b@y")), ["a@x", "b@y"]);
        let long = (0..30).map(|n| n.to_string()).collect::<Vec<_>>();
        let short = id_list(&json!(long));
        assert_eq!(short.len(), MAX_REFERENCES);
        assert_eq!((short[0].as_str(), short[1].as_str()), ("0", "11"));
    }

    #[test]
    fn html_becomes_text() {
        let text = |s: &str| html_to_text(s);
        assert_eq!(
            text("<style>a{}</STYLE ><p>Раз&nbsp;два</p><br/>&lt;b&gt;<li class=x>п</li>"),
            "Раз\u{a0}два\n\n<b>• п"
        );
        assert_eq!(text("<header>x</header><head>y</head>z"), "xz");
        assert_eq!(text("<script>1<script>2</script>3</script>4"), "34");
        assert_eq!(text("<title>a<style>b"), "ab");
        assert_eq!(text("&#x41;&#0;&#xd800;&#1114112;&foo;&AMP;"), "A&foo;&");
        assert_eq!(text("a<!-- <b> -->b<!-- c"), "ab<!-- c");
        // Незакрытые теги не делают разбор квадратичным.
        let start = std::time::Instant::now();
        text(&"<script".repeat(200_000));
        assert!(start.elapsed().as_secs() < 5);
    }

    #[test]
    fn subjects_and_cuts() {
        // Правило темы одно с браузером: те же примеры у src/mail-subject.js (tests/mail-view.test.js).
        let examples = include_str!("../fixtures/reply-subjects.json");
        for (subject, expected) in serde_json::from_str::<Vec<(String, String)>>(examples).unwrap()
        {
            assert_eq!(reply_subject(&subject), expected);
        }
        assert_eq!(cut("аб😀в", 3), "аб");
        assert_eq!(cut("аб😀в", 4), "аб😀");
        assert!(robot("no-reply+x@y.z") && robot("bounce@y.z") && !robot("noreplyx@y.z"));
    }
}
