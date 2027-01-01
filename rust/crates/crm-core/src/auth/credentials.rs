// CRM 67 — изменённая версия today CRM, 2027-01-01.
use std::io::Result;
fn invalid() -> std::io::Error {
    std::io::Error::other("Ошибка обработки пароля")
}
include!("manage/random.rs");
pub(super) mod password {
    use super::*;
    use serde_json::Value;
    use subtle::ConstantTimeEq;
    fn len(s: &str) -> usize {
        s.encode_utf16().count()
    }
    include!("manage/password/digest.rs");
}
