// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub async fn serve_router(
    listener: TcpListener,
    app: Router,
    connections: &GracefulShutdown,
) -> io::Result<()> {
    let mut http = http1::Builder::new();
    // Срок приёма тела задаём отдельно. Выгрузка CSV и ожидание записи могут идти минутами.
    http.timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(90))
        .max_buf_size(32 * 1024)
        .preserve_header_case(true)
        .max_headers(MAX_HEADERS);
    loop {
        let (socket, peer) = match listener.accept().await {
            Ok(pair) => pair,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        let _ = socket.set_nodelay(true);
        let router = app.clone();
        let watch = socket::Watch::default();
        let writer = socket::Socket::new(socket, watch.clone());
        let service = service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
            req.extensions_mut().insert(peer);
            let head = req.method() == axum::http::Method::HEAD;
            let watch = watch.clone();
            let response = router.clone().call(req);
            async move {
                let mut res = response.await?;
                watch.start(res.extensions_mut().remove::<Delivery>());
                // axum добавляет пустому телу HEAD длину 0. На 204 и 304 Express снимает
                // длину представления, и подставлять вместо неё длину тела нельзя.
                if head
                    && matches!(
                        res.status(),
                        StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED
                    )
                    && res
                        .headers()
                        .get(header::CONTENT_LENGTH)
                        .is_some_and(|v| v == "0")
                {
                    res.headers_mut().remove(header::CONTENT_LENGTH);
                }
                Ok::<_, std::convert::Infallible>(res)
            }
        });
        tokio::spawn(connections.watch(http.serve_connection(TokioIo::new(writer), service)));
    }
}
