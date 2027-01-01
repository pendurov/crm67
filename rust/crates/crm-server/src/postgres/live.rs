// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::{App, Declaration, HeaderMap, Method, Response, Result, error, ok};
use std::sync::Weak;
include!("../live_ring.rs");

fn reset(live: &Live) {
    let mut ring = live.ring.lock().unwrap();
    ring.events.clear();
    ring.last += 1;
    ring.floor = ring.last;
    live.tick.send_replace(ring.last);
}

pub(super) async fn listen(app: Weak<App>) {
    while let Some(state) = app.upgrade() {
        let live = state.live.clone();
        let listener = state.db.listen_dialogs().await;
        drop(state);
        if let Ok(mut listener) = listener {
            reset(&live);
            while let Ok(Some(n)) = listener.try_recv().await {
                if let Ok(v) = serde_json::from_str::<Value>(n.payload())
                    && matches!(v["what"].as_str(), Some("new" | "seen" | "status"))
                    && let Some(id) = id_of(v.get("communication_id"))
                {
                    live.publish(&json!({"what":v["what"],"communication_id":id}));
                }
            }
        }
        reset(&live);
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub(super) async fn wait(app: &App, h: &HeaderMap, query: &str) -> Result<Response> {
    let route = Declaration::signed_in().with_handler(());
    let live = &app.live;
    let mut tick = live.tick.subscribe();
    let end = tokio::time::Instant::now() + hold();
    let mut after = after_of(query);
    let mut seat = None;
    loop {
        tick.borrow_and_update();
        let (events, last, floor) = live.after(match after {
            After::At(n) => n,
            _ => i64::MAX,
        });
        let mut req = app
            .db
            .request(h, &Method::GET, "/api/comms/wait", "local", &route)
            .await?;
        let Some(user) = req.user().map(|u| u.id) else {
            return Ok(error(401, "Войдите в CRM"));
        };
        match after {
            After::Missing => return Ok(ok(json!({"last":last,"events":[]}))),
            After::Bad => return Ok(error(400, "after — номер события")),
            After::At(n) if n < floor || n > last => {
                return Ok(ok(json!({"last":last,"reset":true})));
            }
            _ => (),
        }
        let ready = req.visible_events(&events).await?;
        drop(req);
        if !ready.is_empty() {
            return Ok(ok(json!({"last":last,"events":ready})));
        }
        if seat.is_none() {
            seat = live.enter(user);
            if seat.is_none() {
                let mut r = error(429, "Переписку уже ждут три вкладки");
                r.headers_mut().insert("retry-after", "5".parse().unwrap());
                return Ok(r);
            }
        }
        after = After::At(last);
        if tokio::time::Instant::now() >= end
            || tokio::time::timeout_at(end, tick.changed()).await.is_err()
        {
            return Ok(ok(json!({"last":last,"events":[]})));
        }
    }
}
