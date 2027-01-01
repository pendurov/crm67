// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| invalid())?;
    Ok(bytes)
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(output, "{b:02x}").unwrap();
    }
    output
}
