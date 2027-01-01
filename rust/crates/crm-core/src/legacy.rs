// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub mod api;
mod boot;
pub use boot::donation_due;
pub mod db;
mod deals;
mod entities;
pub mod import;
pub mod maintenance;
mod me;
pub mod media;
/// Переезд из другой CRM: план, перенос и файл выгрузки ОМА.
pub mod migration;

pub mod personal;
mod records;
/// Заявки с форм сайта на время загрузки таблицы: проверки до файла и возврат.
pub use records::copy;
pub use records::form::{divert as lead_divert, replay as lead_replay};
/// Такт триггера «без движения». Его ведёт today-crm-server.
pub use records::idle::run as idle_triggers;
pub use response::{SEARCH_BODY_LIMIT,object,page_response};
pub use shared::{guess_role, service_guess};
/// Проверка адресов исходящих запросов (вебхуки).
pub mod comms;
pub mod routes;
pub mod schema;
/// Служебные команды: вход владельца облака, разовые правки контактов и переписки.
pub mod service;
mod shared;
pub mod outbound {
    pub use crate::shared::{
        allowed_url, expires_at, local_host, media_host, media_url, public_v4,
    };
}
pub mod skins;
pub mod updates;
