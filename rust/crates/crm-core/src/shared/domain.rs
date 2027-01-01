// CRM 67 — изменённая версия today CRM, 2027-01-01.
pub mod fields {
    use crate::space;
    use serde_json::Value;
    include!("fields/options.rs");
}
pub mod pipelines {
    include!("pipelines/stages.rs");
}
