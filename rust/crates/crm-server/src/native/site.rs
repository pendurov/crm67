// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub(crate) fn site(headers: &HeaderMap) -> Option<JsonResponse> {
    let joined = |name: &str| {
        headers
            .get_all(name)
            .iter()
            .map(|h| {
                h.as_bytes()
                    .iter()
                    .copied()
                    .map(char::from)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let address = ["origin", "referrer", "referer"]
        .map(joined)
        .into_iter()
        .find(|s| !s.is_empty());
    let foreign = || error(403, "Запрос с другого сайта отклонён");
    if let Some(raw) = address {
        let Ok(url) = Url::parse(&raw) else {
            return Some(error(403, "Неверный Origin"));
        };
        let host = &url[Position::BeforeHost..Position::AfterPort];
        if !host.is_empty() && !headers.get("host").is_some_and(|h| h == host) {
            return Some(foreign());
        }
    }
    matches!(
        joined("sec-fetch-site").as_str(),
        "cross-site" | "same-site"
    )
    .then(foreign)
}
