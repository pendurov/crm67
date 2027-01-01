// CRM 67 — изменённая версия today CRM, 2027-01-01.
fn derive(password: &str, salt: &str) -> Result<[u8; 64]> {
    let mut output = [0; 64];
    // Node передаёт hex-строку соли как UTF-8, без обратного декодирования.
    let params = scrypt::Params::new(14, 8, 1, 64).map_err(|_| invalid())?;
    scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut output)
        .map_err(|_| invalid())?;
    Ok(output)
}

pub(crate) fn encode(password: &str) -> Result<String> {
    let salt = hex(&random::<16>()?);
    Ok(format!("{salt}:{}", hex(&derive(password, &salt)?)))
}
// Пароль новой учётки, которого никто не знает: войти нельзя, пока его не сменят.
#[cfg(feature = "legacy")]
pub(crate) fn unknown() -> Result<String> {
    encode(&hex(&random::<32>()?))
}
pub(crate) fn matches(password: &Value, stored: &str) -> Result<bool> {
    let Some(password) = password.as_str().filter(|s| len(s) <= 1024) else {
        return Ok(false);
    };
    let mut parts = stored.split(':');
    let (Some(salt), Some(saved)) = (
        parts.next().filter(|s| !s.is_empty()),
        parts.next().filter(|s| !s.is_empty()),
    ) else {
        return Ok(false);
    };
    let digest = derive(password, salt)?;
    // Buffer.from(hex) останавливается на первой неполной или неверной паре.
    let bytes = saved
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map_while(|pair| {
            let digit = |b: u8| char::from(b).to_digit(16);
            Some((16 * digit(pair[0])? + digit(pair[1])?) as u8)
        })
        .take(65)
        .collect::<Vec<_>>();
    Ok(bytes.len() == digest.len() && bool::from(digest.as_slice().ct_eq(&bytes)))
}
