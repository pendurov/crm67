// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Общая часть CRM: схема базы, чтение, запись и права. Сеть, процессы и HTTP — в crm-server.

pub mod access;
pub mod auth;
pub mod csv_input;
pub mod import_input;
pub mod json;
pub mod letters;
pub mod mailing;
pub mod migration_csv;
pub mod migration_events;
#[path = "migration/view.rs"]
pub mod migration_view;
pub mod peers;
pub mod query;
pub mod rate;
mod response;
pub mod room;
pub mod skins;
pub mod sql;
pub mod uploads;
pub use response::{error, json_bytes, ok};
#[cfg(test)]
mod node_answers;
#[cfg(feature = "legacy")]
include!("legacy.rs");
#[cfg(not(feature = "legacy"))]
#[path = "boot/reminders.rs"]
mod reminders;
#[cfg(not(feature = "legacy"))]
pub use reminders::donation_due;
#[cfg(not(feature = "legacy"))]
#[path = "maintenance/uploads.rs"]
pub mod maintenance;
#[cfg(not(feature = "legacy"))]
#[path = "records/domain.rs"]
mod records;
#[cfg(not(feature = "legacy"))]
#[path = "shared/domain.rs"]
mod shared;
// В JavaScript к пробельным символам относится BOM, но не NEXT LINE.
pub fn space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// Shared validation and duplicate matching for both storage backends.
pub mod sales_values {
    pub use crate::records::{
        checklist::{item as checklist_item, items as checklist_items},
        enter::trigger_task,
        fields::validate,
        schedule::{Schedule, now_iso},
        values::{mail, person, phone, placed_phone},
    };
    pub use crate::shared::{fields::field_options, pipelines::NEW_STAGES};
    pub use crate::sql::duplicates::{company, dup_keys, inn, inn_field, person as person_key};
}

pub mod view_filter;

pub mod report_values;

pub mod egress;
