// CRM 67 — изменённая версия today CRM, 2027-01-01.
// SAFE_FILE_TYPE: что можно показать в браузере. SVG — нет: в нём бывает скрипт.
fn safe_type(mime: &str) -> bool {
    let Some((top, sub)) = mime.split_once('/') else {
        return false;
    };
    let word = |s: &str| {
        !s.is_empty()
            && s.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-')
            })
    };
    match top {
        "image" => matches!(
            sub,
            "png" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "heic" | "heif"
        ),
        "audio" => word(sub),
        "video" => sub == "mp4",
        "application" => sub == "pdf",
        _ => false,
    }
}
