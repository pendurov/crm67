// CRM 67 — изменённая версия today CRM, 2027-01-01.
use regex::Regex;
use std::sync::LazyLock;
#[path = "search/unicode.rs"]
mod unicode;
use unicode::OTHER;
pub use unicode::{letter, lower, mark, number};
include!("search/words.rs");
