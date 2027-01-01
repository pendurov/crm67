// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Read<'_> {
    pub(super) fn import_help(&self) -> Result<JsonResponse> {
        let grant = self.policy.import_grant()?.unwrap_or_default();
        let mut help = HELP.to_owned();
        for k in [
            "pipelinesAdmin",
            "contactsImport",
            "dealsEdit",
            "contactsEdit",
        ] {
            let note = if grant[k] != false {
                ""
            } else if k == "contactsEdit" {
                " (у вашей роли его нет, перевод пройдёт, контакт не дополнится)"
            } else {
                " (у вашей роли его нет)"
            };
            help = help.replace(&format!("{{{k}}}"), note);
        }
        Ok(ok(
            json!({"help":help,"limits":{"planRows":10000,"chunkRows":500,"rowColumns":40,"allColumns":200,"cellChars":2000,"columnChars":200,"planBytes":31457280,"livePlans":3,"ttlMs":86400000,"summaryTtlMs":604800000}}),
        ))
    }
    pub(super) fn import_plan(&mut self, id: i64) -> Result<JsonResponse> {
        if self.policy.import_grant()?.is_none() {
            return Ok(forbidden());
        }
        use crate::import::{plans, routes};
        match plans::get_plan(self.db, id, self.policy.me(), now_ms())? {
            Some(plan) => Ok(ok(routes::view(&plan)?)),
            None => Ok(error(404, "План не найден")),
        }
    }
    pub(super) fn migration(&self, h: &Handler) -> Result<JsonResponse> {
        if !self.policy.may_migrate() {
            return Ok(error(403, crate::migration::desk::DENIED));
        }
        use crate::migration::{jobs, view};
        let missing = |text| Ok(error(404, text));
        Ok(match h {
            Handler::MigrationPlan => match jobs::shown(self.db)? {
                Some(job) if !job.progress["plan"].is_null() => ok(&job.progress["plan"]),
                _ => return missing("Плана нет"),
            },
            Handler::MigrationReport => match jobs::finished(self.db)? {
                Some(job) => ok(view::report(&job)),
                None => return missing("Отчёта нет"),
            },
            Handler::MigrationCount(id) => return crate::migration::desk::count(self.db, *id),
            _ => ok(jobs::shown(self.db)?.as_ref().map(view::slim)),
        })
    }
}
// Примеры в тексте проверяет тест help_examples_pass (import/settings.rs).
pub(crate) use crate::import_input::HELP;
