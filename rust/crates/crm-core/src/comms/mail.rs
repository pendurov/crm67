// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Почта через мостик. Письмо приходит в
//! POST /api/v1/messages с channel 'email' и только в подключение вида mail.
//! Рассылки и автоответы не сохраняются (202 { ignored }), ответ в цепочку
//! ложится в её сделку или заявку, остальное — по адресу контакта или компании.
//! HTML письма CRM не показывает: без текстовой части текст собирается из него.
use super::{
    bridge::{Row, Stop, comms_event, direction, event_ms, sql_now, sql_time},
    now_ms,
    resolve::{self, Event, Link},
    thread_key,
};
pub(crate) use crate::letters::{
    MAX_ADDRESSES, MAX_SUBJECT, MAX_TEXT, Person, cut, id_list, one_line, reply_subject, unix_lines,
};
use crate::{
    auth::JsonResponse,
    letters::{Input, ignore_reason},
    response::{error, stringify},
};
use rusqlite::{Connection, OptionalExtension, named_params, params};

use serde_json::{Value, json};

type Result<T> = std::result::Result<T, Stop>;

const FUTURE_SLACK_MS: f64 = 10. * 60. * 1000.;

const MAIL_BY_ID_SQL: &str =
    "SELECT id,kind,direction,status,deal_id,inbox_lead_id,contact_id,thread_key
  FROM deal_communications WHERE integration_id=@link AND external_id=@external";
const THREAD_ROW_SQL: &str =
    "SELECT id,kind,direction,status,deal_id,inbox_lead_id,contact_id,thread_key
  FROM deal_communications
  WHERE integration_id=@link AND thread_key=@external ORDER BY id DESC LIMIT 1";
const INSERT_SQL: &str = "INSERT INTO deal_communications
  (deal_id,inbox_lead_id,user_id,kind,direction,subject,body,created_at,source,integration_id,external_id,channel,peer,
   conv_key,contact_id,status,thread_key,meta_json,reply_to_id,seen_at,error_text)
  VALUES (@deal_id,@inbox_lead_id,@user_id,'email',@direction,@subject,@body,@created_at,'integration',@integration_id,
   @external_id,'email',@peer,@conv_key,@contact_id,@status,@thread_key,@meta_json,@reply_to_id,@seen_at,@error_text)";

// --- событие мостика ---

fn sent_at(value: &Value) -> Result<Option<String>> {
    let Some(ms) = event_ms(value, "sent_at")? else {
        return Ok(None);
    };
    sql_time(ms.min(now_ms() as f64 + FUTURE_SLACK_MS)).map(Some)
}

fn input(link: &Row, b: &Value) -> Result<Input> {
    crate::letters::input(
        link.mailbox.as_deref().unwrap_or_default(),
        direction(&b["direction"])?,
        sent_at(&b["sent_at"])?,
        b,
    )
    .map_err(|s| Stop::refuse(400, &s))
}
pub(crate) fn address_list(v: &Value, field: &str, max: usize) -> Result<Vec<Person>> {
    crate::letters::address_list(v, field, max).map_err(|s| Stop::refuse(400, &s))
}
/// Ключ «разговора» почты в окне чата: одна вкладка «Почта» на ящик подключения.
pub(crate) fn conv_key(
    db: &Connection,
    link: i64,
    mailbox: &str,
) -> rusqlite::Result<Option<String>> {
    let mailbox = if mailbox.is_empty() { "mail" } else { mailbox };
    thread_key(db, link, Some("email"), &mailbox.to_lowercase())
}

struct Known {
    id: i64,
    kind: String,
    direction: Option<String>,
    status: Option<String>,
    deal: Option<i64>,
    lead: Option<i64>,
    contact: Option<i64>,
    thread: Option<String>,
}

fn row(db: &Connection, sql: &str, link: i64, key: &str) -> rusqlite::Result<Option<Known>> {
    db.prepare_cached(sql)?
        .query_row(named_params! {"@link": link, "@external": key}, |r| {
            Ok(Known {
                id: r.get(0)?,
                kind: r.get(1)?,
                direction: r.get(2)?,
                status: r.get(3)?,
                deal: r.get(4)?,
                lead: r.get(5)?,
                contact: r.get(6)?,
                thread: r.get(7)?,
            })
        })
        .optional()
}

fn key_hit(db: &Connection, kind: &str, address: &str) -> rusqlite::Result<Option<i64>> {
    let hits = resolve::key_hits(db, kind, &[format!("email:{address}")])?;
    Ok(hits.first().copied())
}

// Первый адрес, который есть у контакта, затем у компании CRM.
fn known_address<'a>(db: &Connection, all: &'a [String]) -> rusqlite::Result<Option<&'a String>> {
    for kind in ["contact", "company"] {
        for address in all {
            if key_hit(db, kind, address)?.is_some() {
                return Ok(Some(address));
            }
        }
    }
    Ok(None)
}

// Цепочка письма: по номерам писем, на которые ответили (свежие первыми), затем по
// номеру цепочки. Второе в паре — письмо, на которое ответили.
fn find_thread(
    db: &Connection,
    link: i64,
    input: &Input,
) -> rusqlite::Result<Option<(Known, Option<i64>)>> {
    let mut ids: Vec<&String> = Vec::new();
    for id in input
        .in_reply_to
        .iter()
        .chain(input.references.iter().rev())
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    for id in ids {
        if let Some(found) = row(db, MAIL_BY_ID_SQL, link, id)?
            && found.kind == "email"
            && found.thread.as_deref().is_some_and(|t| !t.is_empty())
        {
            let reply = found.id;
            return Ok(Some((found, Some(reply))));
        }
    }
    let Some(root) = input.references.first().or(input.in_reply_to.as_ref()) else {
        return Ok(None);
    };
    Ok(row(db, THREAD_ROW_SQL, link, root)?.map(|found| (found, None)))
}

fn respond(status: u16, id: i64, deal: Option<i64>, lead: Option<i64>) -> JsonResponse {
    let body = match deal {
        Some(deal) => json!({"id": id, "deal_id": deal}),
        None => json!({"id": id, "inbox_lead_id": lead}),
    };
    JsonResponse::new(status, stringify(body))
}

fn ignored(reason: &str) -> JsonResponse {
    JsonResponse::new(202, stringify(json!({"ignored": reason})))
}

// Запись письма внутри точки сохранения Bridge::run.
pub(super) fn save(db: &Connection, link: &Row, b: &Value) -> Result<JsonResponse> {
    let input = input(link, b)?;
    if let Some(reason) = ignore_reason(input.direction, &input.from, &b["headers"]) {
        return Ok(ignored(reason));
    }
    if let Some(old) = row(db, MAIL_BY_ID_SQL, link.id, &input.id)? {
        return repeat(db, &input, &old);
    }
    let named = !b["deal_id"].is_null() || !b["contact_id"].is_null();
    // Цепочка годится, пока её сделка не в корзине.
    let thread = match if named {
        None
    } else {
        find_thread(db, link.id, &input)?
    } {
        Some(found)
            if found.0.lead.is_some()
                || db
                    .prepare_cached("SELECT 1 FROM deals WHERE id=? AND deleted_at IS NULL")?
                    .exists([found.0.deal])? =>
        {
            Some(found)
        }
        _ => None,
    };
    let known = known_address(db, &input.others)?;
    let peer = known.or(input.others.first());
    let (deal, lead, contact) = if let Some((thread, _)) = &thread {
        // Ответ в цепочку: та же сделка или заявка, контакт — по адресу, иначе контакт цепочки.
        let contact = match known {
            Some(address) => key_hit(db, "contact", address)?,
            None => None,
        };
        (thread.deal, thread.lead, contact.or(thread.contact))
    } else {
        // Незнакомый адрес: личный ящик не сохраняет, общий — заявка, если так настроено подключение.
        if known.is_none()
            && !named
            && (link.mail_personal
                || !link.mail_inbox
                || input.direction == "outgoing"
                || input.others.is_empty())
        {
            return Ok(ignored("unknown"));
        }
        let target = resolve::resolve(
            db,
            &Link {
                id: link.id,
                name: link.name.clone(),
                pipeline: link.pipeline,
            },
            &Event {
                peer: peer.map_or("", String::as_str),
                channel: Some("email"),
                deal: &b["deal_id"],
                contact: &b["contact_id"],
                peer_name: &Value::Null,
            },
        )?;
        (target.deal, target.lead, target.contact)
    };
    let created_at = input.created_at.clone().unwrap_or_else(sql_now);
    let key = thread
        .as_ref()
        .and_then(|(t, _)| t.thread.as_ref().filter(|t| !t.is_empty()))
        .or(input.references.first())
        .or(input.in_reply_to.as_ref())
        .unwrap_or(&input.id);
    let mut user = resolve::find_manager(db, &b["manager"])?;
    if user.is_none() && input.direction == "outgoing" && link.mail_personal {
        user = resolve::find_manager(db, &json!(link.mail_owner))?;
    }
    let meta = json!({
        "from": input.from,
        "to": input.to,
        "cc": input.cc,
        "message_id": input.id,
        "in_reply_to": input.in_reply_to,
        "references": input.references,
    });
    db.prepare_cached(INSERT_SQL)?.execute(named_params! {
        "@deal_id": deal,
        "@inbox_lead_id": lead,
        "@user_id": user,
        "@direction": input.direction,
        "@subject": input.subject,
        "@body": input.text,
        "@created_at": created_at,
        "@integration_id": link.id,
        "@external_id": input.id,
        "@peer": peer,
        "@conv_key": conv_key(db, link.id, link.mailbox.as_deref().unwrap_or_default())?,
        "@contact_id": contact,
        "@status": input.status,
        "@thread_key": key,
        "@meta_json": stringify(meta),
        "@reply_to_id": thread.as_ref().and_then(|(_, reply)| *reply),
        // Новое — только входящее письмо.
        "@seen_at": (input.direction != "incoming").then_some(&created_at),
        "@error_text": input.error_text,
    })?;
    let id = db.last_insert_rowid();
    let mut response = respond(201, id, deal, lead);
    response.comms = vec![comms_event("new", id, deal, lead, None)];
    Ok(response)
}

// Тот же Message-ID ещё раз: копия своего письма из ящика поднимает статус до «отправлено».
fn repeat(db: &Connection, input: &Input, old: &Known) -> Result<JsonResponse> {
    if old.kind != "email" {
        return Ok(error(409, "message_id уже занят событием другого вида"));
    }
    let mut response = respond(200, old.id, old.deal, old.lead);
    if old.direction.as_deref() == Some("outgoing")
        && input.status == Some("sent")
        && old.status.as_deref() != Some("sent")
    {
        db.prepare_cached("UPDATE deal_communications SET status=?,error_text=NULL WHERE id=?")?
            .execute(params![input.status, old.id])?;
        response.comms = vec![comms_event("status", old.id, old.deal, old.lead, None)];
    }
    Ok(response)
}
