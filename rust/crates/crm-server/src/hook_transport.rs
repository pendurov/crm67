// CRM 67 — изменённая версия today CRM, 2027-01-01.
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[derive(serde::Deserialize)]
struct Item {
    id: i64,
    event_id: i64,
    attempts: i64,
    url: String,
    secret: String,
    event_type: String,
    payload: String,
    created_at: Value,
}

fn hmac(secret: &[u8], message: &[u8]) -> String {
    let mut key = [0u8; 64];
    if secret.len() > 64 {
        key[..32].copy_from_slice(&Sha256::digest(secret));
    } else {
        key[..secret.len()].copy_from_slice(secret);
    }
    let pad = |byte: u8| key.map(|k| k ^ byte);
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(message)
        .finalize();
    let outer = Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize();
    outer.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn tls() -> Option<TlsConnector> {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder_with_provider(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .ok()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Some(TlsConnector::from(Arc::new(config)))
}

async fn exchange<S>(socket: S, request: Request<String>) -> Result<hyper::Response<hyper::body::Incoming>, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = http1::handshake(TokioIo::new(socket))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(connection);
    let response = sender
        .send_request(request)
        .await
        .map_err(|e| e.to_string())?;
    Ok(response)
}

// resolvePublicAddress: имя резолвится перед каждой отправкой, соединение идёт ровно
// на проверенный IPv4-адрес. local — список внутренних имён: вебхуков или записи и вложений.
pub(crate) async fn resolve(
    host: &str,
    port: u16,
    local: fn(&str) -> bool,
) -> Result<SocketAddr, String> {
    const REFUSED: &str = "Адрес должен вести на публичный IPv4-адрес или разрешённый хост";
    let found = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| e.to_string())?
        .filter(|a| a.is_ipv4())
        .collect::<Vec<_>>();
    let local = local(host);
    let public = |a: &SocketAddr| matches!(a.ip(), IpAddr::V4(ip) if outbound::public_v4(ip));
    if found.is_empty() || (!local && !found.iter().all(public)) {
        return Err(REFUSED.into());
    }
    Ok(found[0])
}

async fn deliver(tls: &Option<TlsConnector>, item: &Item) -> Result<u16, String> {
    let data: Value = serde_json::from_str(&item.payload).map_err(|e| e.to_string())?;
    let body = String::from_utf8(crm_core::json_bytes(json!({
        "id": item.event_id,
        "type": item.event_type,
        "created_at": item.created_at,
        "data": data,
    })))
    .map_err(|e| e.to_string())?;
    let response=signed_post(tls,&item.url,&item.secret,&item.event_type,&item.id.to_string(),body).await?;
    Ok(response.status().as_u16())
}

async fn signed_post(tls:&Option<TlsConnector>, endpoint:&str, secret:&str, event:&str, delivery:&str, body:String) -> Result<hyper::Response<hyper::body::Incoming>,String> {
    if !outbound::allowed_url(endpoint) {
        return Err("Недопустимый адрес webhook".into());
    }
    let url = url::Url::parse(endpoint).map_err(|e| e.to_string())?;
    let host = url.host_str().unwrap_or_default().to_owned();
    let https = url.scheme() == "https";
    let port = url.port().unwrap_or(if https { 443 } else { 80 });
    let address = resolve(&host, port, outbound::local_host).await?;
    let timestamp = (now_ms() / 1000).to_string();
    let signature = hmac(
        secret.as_bytes(),
        format!("{timestamp}.{body}").as_bytes(),
    );
    let authority = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let request = Request::post(path)
        .header("host", authority)
        .header("content-type", "application/json")
        .header("content-length", body.len())
        .header("x-today-crm-event", event)
        .header("x-today-crm-delivery", delivery)
        .header("x-today-crm-timestamp", &timestamp)
        .header("x-today-crm-signature", format!("sha256={signature}"))
        .body(body)
        .map_err(|e| e.to_string())?;
    let stream = TcpStream::connect(address)
        .await
        .map_err(|e| e.to_string())?;
    if https {
        let tls = tls.as_ref().ok_or("TLS недоступен")?;
        let name = ServerName::try_from(host).map_err(|e| e.to_string())?;
        let socket = tls.connect(name, stream).await.map_err(|e| e.to_string())?;
        exchange(socket, request).await
    } else {
        exchange(stream, request).await
    }
}

fn cut(s: &str, n: usize) -> String {
    String::from_utf16_lossy(&s.encode_utf16().take(n).collect::<Vec<_>>())
}
