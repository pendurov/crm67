// CRM 67 — изменённая версия today CRM, 2027-01-01.
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

pub const WAIT_MS: u64 = 25_000;
const RING_SIZE: usize = 1000;
const WAITERS_PER_USER: usize = 3;

pub struct Live {
    ring: Mutex<Ring>,
    tick: watch::Sender<i64>,
}

struct Ring {
    events: VecDeque<(i64, Value)>,
    last: i64,
    // Номер последнего вытесненного события или начальный номер.
    floor: i64,
    per_user: HashMap<i64, usize>,
}

impl Default for Live {
    // Номера начинаются со времени запуска: номер прошлого запуска почти
    // всегда меньше кольца нового, и вкладка один раз перечитывает открытое.
    fn default() -> Self {
        let start = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        Self {
            ring: Mutex::new(Ring {
                events: VecDeque::new(),
                last: start,
                floor: start,
                per_user: HashMap::new(),
            }),
            tick: watch::channel(start).0,
        }
    }
}

// Номер — безопасное целое больше нуля, иначе null.
fn id_of(v: Option<&Value>) -> Option<i64> {
    let n = v?.as_f64()?;
    (n > 0. && n.fract() == 0. && n <= 9_007_199_254_740_991.).then_some(n as i64)
}

impl Live {
    pub fn publish(&self, input: &Value) -> i64 {
        let ids = |k| id_of(input.get(k)).map_or(Value::Null, Value::from);
        let mut ring = self.ring.lock().unwrap();
        ring.last += 1;
        let id = ring.last;
        let mut event = Map::new();
        event.insert("id".into(), id.into());
        event.insert(
            "what".into(),
            input.get("what").cloned().unwrap_or(Value::Null),
        );
        for k in ["communication_id", "deal_id", "inbox_lead_id"] {
            event.insert(k.into(), ids(k));
        }
        // Node добавляет chat_id только с верным номером и в исходном виде.
        if id_of(input.get("chat_id")).is_some() {
            event.insert("chat_id".into(), input["chat_id"].clone());
        }
        ring.events.push_back((id, Value::Object(event)));
        if ring.events.len() > RING_SIZE {
            ring.floor = ring.events.pop_front().map_or(ring.floor, |e| e.0);
        }
        drop(ring);
        self.tick.send_replace(id);
        id
    }

    // События после after, номер последнего и нижняя граница одним снимком.
    fn after(&self, after: i64) -> (Vec<Value>, i64, i64) {
        let ring = self.ring.lock().unwrap();
        let start = ring.events.partition_point(|e| e.0 <= after);
        let events = ring.events.range(start..).map(|e| e.1.clone()).collect();
        (events, ring.last, ring.floor)
    }

    fn enter(self: &Arc<Self>, user: i64) -> Option<Seat> {
        let mut ring = self.ring.lock().unwrap();
        let mine = ring.per_user.entry(user).or_default();
        if *mine >= WAITERS_PER_USER {
            return None;
        }
        *mine += 1;
        Some(Seat(self.clone(), user))
    }
}

// Место ждущего запроса. Закрытая вкладка снимает будущее ответа,
// и место освобождается вместе с ним.
struct Seat(Arc<Live>, i64);
impl Drop for Seat {
    fn drop(&mut self) {
        let mut ring = self.0.ring.lock().unwrap();
        if let Some(n) = ring.per_user.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                ring.per_user.remove(&self.1);
            }
        }
    }
}

// Срок ожидания: в тестах короче, читается при каждом запросе.
fn hold() -> Duration {
    let raw = std::env::var("TODAY_CRM_COMMS_WAIT_MS")
        .or_else(|_| std::env::var("OPENCRM_COMMS_WAIT_MS"))
        .unwrap_or_default();
    let ms = crm_core::query::number(&raw)
        .filter(|v| *v > 0. && v.fract() == 0. && *v <= 9_007_199_254_740_991.)
        .map_or(WAIT_MS, |v| (v as u64).min(WAIT_MS));
    Duration::from_millis(ms)
}

// after: нет или пусто — сразу номер; не строка из 1–16 цифр — 400.
// Express 5 разбирает запрос как querystring: повтор даёт массив, скобки — отдельный ключ.
enum After {
    Missing,
    Bad,
    At(i64),
}
fn after_of(query: &str) -> After {
    let mut found = None;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()).take(1000) {
        if k == "after" {
            if found.is_some() {
                return After::Bad;
            }
            found = Some(v.into_owned());
        }
    }
    match found.as_deref() {
        None | Some("") => After::Missing,
        Some(v) if (1..=16).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit()) => {
            v.parse().map_or(After::Bad, After::At)
        }
        Some(_) => After::Bad,
    }
}

