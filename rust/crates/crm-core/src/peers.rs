// CRM 67 — изменённая версия today CRM, 2027-01-01.
use crate::auth::hmac_sha256;
use crate::{space, sql::duplicates::phone as phone_key};
use base64::prelude::{BASE64_URL_SAFE_NO_PAD, Engine as _};
use regex::Regex;
use std::sync::LazyLock;
// peerPhones: телефоны собеседника. У telegram и email без «+» номера нет;
// суффикс мостика WhatsApp («79161234567@c.us») к номеру не относится.
pub fn peer_phones(channel: Option<&str>, peer: &str) -> Vec<String> {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@[A-Za-z0-9_.-]+$").unwrap());
    let text = peer.trim_matches(space);
    if text.is_empty() || (matches!(channel, Some("telegram" | "email")) && !text.starts_with('+'))
    {
        return Vec::new();
    }
    SUFFIX
        .replace(text, "")
        .split([',', ';', '/', '\n'])
        .filter_map(phone_key)
        .collect()
}

// peerKeyOf: ключ собеседника заявки (inbox_leads.peer_key).
pub fn peer_key(link: i64, channel: Option<&str>, peer: &str, contact: Option<i64>) -> String {
    let handle = peer.trim_matches(space);
    match peer_phones(channel, peer).first() {
        Some(p) => format!("phone:{p}"),
        None if !handle.is_empty() => format!("{link}:{}:{handle}", channel.unwrap_or("")),
        None => format!(
            "contact:{}",
            contact.map_or_else(|| "null".into(), |c| c.to_string())
        ),
    }
}

pub fn thread(secret: &str, link: i64, channel: &str, peer: &str) -> String {
    let identity = match peer_phones(Some(channel), peer).first() {
        Some(p) => format!("phone:{p}"),
        None => peer.trim_matches(space).to_owned(),
    };
    let mac = hmac_sha256(
        secret.as_bytes(),
        format!("{link}\n{channel}\n{identity}").as_bytes(),
    );
    BASE64_URL_SAFE_NO_PAD.encode(mac)[..22].to_owned()
}

// Порядок статусов отправленного: поздний «доставлено» после «прочитано» не понижает.
fn rank(s: &str) -> Option<u8> {
    match s {
        "pending" | "failed" => Some(0),
        "sent" => Some(1),
        "delivered" => Some(2),
        "read" => Some(3),
        _ => None,
    }
}

pub fn raises(current: Option<&str>, next: &str) -> bool {
    if next == "failed" {
        return current.is_none_or(|c| matches!(c, "pending" | "sent" | "failed"));
    }
    matches!((rank(next), rank(current.unwrap_or("pending"))), (Some(a), Some(b)) if a > b)
}

pub fn standalone(channel: &str, peer: &str) -> bool {
    static TG_CHANNEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(tg_personal|telegram)(_\d+)?$").unwrap());
    static TG_PEER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^tg@\d+\.[gs]?\d+$").unwrap());
    TG_CHANNEL.is_match(channel) && TG_PEER.is_match(peer)
}
pub fn sql_time(s: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.naive_utc().format("%Y-%m-%d %H:%M:%S").to_string())
}
