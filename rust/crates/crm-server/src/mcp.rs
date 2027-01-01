// CRM 67 — изменённая версия today CRM, 2027-01-01.
//! Один внешний запрос и независимые обращения к маршрутам от имени владельца ключа.
mod catalog;
mod instructions;
mod io;
mod protocol;
mod query;
#[cfg(test)]
mod tool_tests;
mod tools;

use crate::front::Front;
type Backend<'a> = &'a Front;
include!("mcp/common.rs");
fn version() -> Value {
    crm_core::updates::current()["version"].clone()
}
