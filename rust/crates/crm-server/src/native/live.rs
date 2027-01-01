// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Ждущий запрос переписки GET /api/comms/wait.
//! События держит память этого процесса: их кладут записи после COMMIT. Ждущая
//! вкладка в покое базу не читает: видимость считается, только когда событие
//! пришло, и каждое событие проверяется у ждущего один раз.
use super::{Native, reply};
use axum::{
    http::{HeaderMap, Method},
    response::Response,
};
use crm_core::{auth::JsonResponse, error, ok, routes::Request};
include!("../live_ring.rs");

struct Viewer {
    request: Request,
    headers: HeaderMap,
    ip: String,
    method: Method,
}

type Seen = Result<(i64, Vec<Value>), JsonResponse>;

impl Native {
    // Вход и видимость пачки — одним снимком. Сессию и роль проверяем на
    // каждой пачке: отозванный вход или сменённая роль видны сразу.
    async fn visible(&self, viewer: &Arc<Viewer>, events: Vec<Value>) -> Seen {
        let viewer = viewer.clone();
        self.readers
            .read(move |db| {
                let v = &*viewer;
                let policy = match v
                    .request
                    .authorize_external(db, &v.headers, &v.ip, &v.method)?
                {
                    Ok((_, policy)) => policy,
                    Err(r) => return Ok(Err(r)),
                };
                let mut seen = HashMap::new();
                let mut out = Vec::new();
                for event in events {
                    let key = ["deal_id", "inbox_lead_id", "chat_id"].map(|k| id_of(event.get(k)));
                    let mine = match seen.get(&key) {
                        Some(mine) => mine,
                        None => seen
                            .entry(key)
                            .or_insert(policy.comms_event(event.clone())?),
                    };
                    if let Some(Value::Object(mine)) = mine {
                        let mut event = event;
                        event["deal_id"] = mine["deal_id"].clone();
                        event["inbox_lead_id"] = mine["inbox_lead_id"].clone();
                        out.push(event);
                    }
                }
                Ok(Ok((policy.me(), out)))
            })
            .await
            .unwrap_or_else(|e| Err(e.response()))
    }

    pub(super) async fn comms_wait(
        &self,
        method: &Method,
        query: &str,
        headers: &HeaderMap,
        ip: String,
        request: Request,
        (rate, key): (crm_core::auth::Rate, Option<i64>),
    ) -> Response {
        let head = method == Method::HEAD;
        let respond = |r| reply(r, head);
        let wait = self.limit.take(&rate.bucket);
        if wait > 0. {
            return respond(JsonResponse::too_many(wait));
        }
        if let Some(id) = key
            && let Err(e) = self.touch(id, headers).await
        {
            return respond(e);
        }
        let live = self.gate.live.clone();
        // Подписка до снимка: событие между снимком и ожиданием не теряется.
        let mut tick = live.tick.subscribe();
        let viewer = Arc::new(Viewer {
            request,
            headers: headers.clone(),
            ip,
            method: method.clone(),
        });
        let after = after_of(query);
        let (events, last, floor) = live.after(match after {
            After::At(n) => n,
            _ => i64::MAX,
        });
        let in_ring = matches!(after, After::At(n) if n <= last && n >= floor);
        let (user, ready) = match self
            .visible(&viewer, if in_ring { events } else { Vec::new() })
            .await
        {
            Ok(seen) => seen,
            Err(r) => return respond(r),
        };
        match after {
            After::Missing => return respond(ok(json!({"events": [], "last": last}))),
            After::Bad => return respond(error(400, "after — номер события")),
            After::At(_) if !in_ring => return respond(ok(json!({"reset": true, "last": last}))),
            After::At(_) => (),
        }
        if !ready.is_empty() {
            return respond(ok(json!({"events": ready, "last": last})));
        }
        let Some(_seat) = live.enter(user) else {
            let mut r = error(429, "Переписку уже ждут три вкладки: закройте лишнюю");
            r.headers.insert("retry-after", "5".into());
            return respond(r);
        };
        // Всё до last уже проверено ответом выше и этому сотруднику не видно.
        let mut checked = last;
        let deadline = tokio::time::sleep(hold());
        tokio::pin!(deadline);
        loop {
            let timed_out = tokio::select! {
                _ = tick.changed() => false,
                _ = &mut deadline => true,
            };
            let (events, last, floor) = live.after(checked);
            if checked < floor {
                return respond(ok(json!({"reset": true, "last": last})));
            }
            let found = if events.is_empty() {
                Vec::new()
            } else {
                match self.visible(&viewer, events).await {
                    Ok((_, found)) => found,
                    Err(r) => return respond(r),
                }
            };
            checked = last;
            if !found.is_empty() {
                return respond(ok(json!({"events": found, "last": last})));
            }
            if timed_out {
                return respond(ok(json!({"events": [], "last": last})));
            }
        }
    }
}

impl Native {
    // scheduleAutoReply: автоответ отдельной записью после ответа мостику. Пока
    // загрузчик держит базу, повторяем раз в секунду до срока ответа.
    pub(super) fn autoreply(&self, request: crm_core::comms::autoreply::Request) {
        use crm_core::comms::autoreply;
        let writer = self.writer();
        let gate = self.gate.clone();
        tokio::spawn(async move {
            loop {
                if std::env::var("VITE_PUBLIC_DEMO").as_deref() == Ok("1") || request.expired() {
                    return;
                }
                let permit = gate
                    .open
                    .clone()
                    .try_read_owned()
                    .ok()
                    .filter(|open| **open);
                let Some(permit) = permit else {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    continue;
                };
                let (job, live) = (request.clone(), gate.live.clone());
                let done = writer
                    .write_then(
                        move |db, _| {
                            let sent = if autoreply::enabled(db, job.link)? {
                                autoreply::reply(db, &job)?
                            } else {
                                None
                            };
                            Ok((sent, permit))
                        },
                        move |(sent, _)| {
                            if let Some(sent) = sent {
                                live.publish(&sent.comms);
                            }
                        },
                    )
                    .await;
                match done {
                    Ok((Some(_), _)) => crate::hooks::soon(),
                    Ok(_) => (),
                    Err(e) => eprintln!("Ошибка автоответа {}: {e}", request.id),
                }
                return;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_follows_express_query() {
        assert!(matches!(after_of(""), After::Missing));
        assert!(matches!(after_of("after="), After::Missing));
        assert!(matches!(after_of("after"), After::Missing));
        assert!(matches!(after_of("after=%31"), After::At(1)));
        assert!(matches!(after_of("after=1&after=2"), After::Bad));
        assert!(matches!(after_of("after[]=1"), After::Missing));
        assert!(matches!(after_of("after=-1"), After::Bad));
        assert!(matches!(after_of("after=12345678901234567"), After::Bad));
    }

    // Прокси и браузер рассчитаны на этот срок.
    #[test]
    fn wait_is_held_for_25_seconds() {
        assert_eq!(hold(), Duration::from_secs(25));
    }

    #[test]
    fn ring_keeps_last_thousand_and_moves_floor() {
        let live = Live::default();
        let (_, start, floor) = live.after(0);
        assert_eq!(start, floor);
        for _ in 0..RING_SIZE + 2 {
            live.publish(&json!({"what": "new", "deal_id": 5, "chat_id": 0}));
        }
        let (events, last, floor) = live.after(0);
        assert_eq!(events.len(), RING_SIZE);
        assert_eq!(last, start + RING_SIZE as i64 + 2);
        assert_eq!(floor, start + 2);
        assert_eq!(
            events[0].as_object().unwrap().keys().collect::<Vec<_>>(),
            ["id", "what", "communication_id", "deal_id", "inbox_lead_id"]
        );
        assert_eq!(id_of(Some(&json!(5.0))), Some(5));
        assert_eq!(id_of(Some(&json!("5"))), None);
    }

    #[test]
    fn seats_are_limited_per_user_and_released() {
        let live = Arc::new(Live::default());
        let seats: Vec<_> = (0..WAITERS_PER_USER)
            .filter_map(|_| live.enter(7))
            .collect();
        assert_eq!(seats.len(), WAITERS_PER_USER);
        assert!(live.enter(7).is_none());
        assert!(live.enter(8).is_some());
        drop(seats);
        let seat = live.enter(7);
        assert!(seat.is_some());
        assert_eq!(live.ring.lock().unwrap().per_user.get(&7), Some(&1));
    }
}
