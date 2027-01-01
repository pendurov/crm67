// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub(super) fn reply(json: JsonResponse, head: bool) -> Response {
    let mut builder = Response::builder().status(json.status);
    for (name, value) in json.headers {
        builder = builder.header(name, value)
    }
    for cookie in json.cookies {
        builder = builder.header("set-cookie", cookie)
    }
    builder
        .body(if head {
            Body::empty()
        } else {
            Body::from(json.body)
        })
        .unwrap()
}
