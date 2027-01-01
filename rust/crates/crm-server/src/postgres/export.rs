// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use axum::body::Body;
use futures_util::stream;

fn encode(rows: &[Value], columns: &str, first: bool) -> String {
    let mut out = if first {
        format!("\u{feff}{columns}")
    } else {
        String::new()
    };
    for row in rows {
        out.push_str("\r\n");
        for (i, k) in columns.split(',').enumerate() {
            if i > 0 {
                out.push(',')
            }
            out.push('"');
            match &row[k] {
                Value::Number(n) => out.push_str(&n.to_string()),
                Value::String(s) => {
                    let trimmed = s.trim_start_matches(crm_core::space);
                    let text = if trimmed.starts_with(['=', '+', '-', '@']) {
                        out.push('\'');
                        trimmed
                    } else {
                        s
                    };
                    out.push_str(&text.replace('"', "\"\""));
                }
                _ => {}
            }
            out.push('"');
        }
    }
    out
}

pub(super) async fn csv(app: Arc<App>, h: HeaderMap, file: &str) -> Result<Response> {
    let (kind, columns) = match file {
        "deals.csv" => (
            Kind::Deal,
            "id,name,stage_name,loss_reason,price,company_name,contact_name,owner_name,source,tags,description",
        ),
        "contacts.csv" => (
            Kind::Contact,
            "id,name,first_name,last_name,company_name,position,phone,work_phone,email,email2,email3,notes,tags,owner_name,created_at",
        ),
        "companies.csv" => (
            Kind::Company,
            "id,name,website,phone,email,email2,email3,notes,tags,owner_name,created_at",
        ),
        _ => return Err("Запись не найдена".into()),
    };
    let rows = app.db.export_page(&h, kind, 0).await?;
    let chunks = stream::try_unfold(
        (app, h, Some(rows), 0i64),
        move |(app, h, initial, after)| async move {
            if after < 0 {
                return Ok::<_, std::io::Error>(None);
            }
            let rows = match initial {
                Some(rows) => rows,
                None => app
                    .db
                    .export_page(&h, kind, after)
                    .await
                    .map_err(|_| std::io::Error::other("Выгрузка прервана"))?,
            };
            let next = if rows.len() == 200 {
                rows[199]["id"]
                    .as_i64()
                    .ok_or_else(|| std::io::Error::other("Нет номера записи"))?
            } else {
                -1
            };
            Ok(Some((
                encode(&rows, columns, after == 0),
                (app, h, None, next),
            )))
        },
    );
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "text/csv; charset=utf-8")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{file}\""),
        )
        .body(Body::from_stream(chunks))?)
}
