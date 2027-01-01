// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;
use std::sync::Arc;
use subtle::ConstantTimeEq;

#[cfg(test)]
mod races;

include!("password/digest.rs");

// Один и тот же обработчик дважды проходит проверки до места вычисления.
// На читателе Need описывает работу без побочных эффектов, на писателе
// означает, что исходный снимок устарел и нужен новый проход.
pub(crate) enum Stop {
    Sql(rusqlite::Error),
    Need(Plan),
}
impl From<rusqlite::Error> for Stop {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(error)
    }
}
pub(crate) type Step = std::result::Result<JsonResponse, Stop>;

#[derive(Default)]
pub(crate) struct Prepared {
    checked: Option<(String, bool)>,
    new: Option<String>,
}

impl Prepared {
    pub(super) fn failed(&self) -> bool {
        matches!(self.checked, Some((_, false)))
    }
}

impl Request<'_> {
    pub(super) fn verified(
        &self,
        stored: String,
        change: bool,
        key: &str,
    ) -> std::result::Result<bool, Stop> {
        if let Some((before, matched)) = self.password.and_then(|p| p.checked.as_ref())
            && bool::from(before.as_bytes().ct_eq(stored.as_bytes()))
        {
            return Ok(*matched);
        }
        Err(Stop::Need(Plan::Verify {
            stored,
            change,
            key: key.to_owned(),
        }))
    }

    pub(super) fn encoded(&self) -> std::result::Result<&str, Stop> {
        self.password
            .and_then(|p| p.new.as_deref())
            .ok_or(Stop::Need(Plan::Create))
    }
}

pub(crate) enum Plan {
    Skip,
    Verify {
        stored: String,
        change: bool,
        key: String,
    },
    Create,
}
impl Plan {
    pub(crate) fn compute(
        self,
        body: &Value,
        attempts: Arc<Attempts>,
        ip: String,
    ) -> Result<Prepared> {
        let mut result = Prepared::default();
        match self {
            Self::Skip => (),
            Self::Verify {
                stored,
                change,
                key,
            } => {
                let current = &body[if change { "current" } else { "password" }];
                let matched = matches(current, &stored)?;
                result.checked = Some((stored, matched));
                if !matched {
                    // Длительность уже выдаёт исход проверки. Учитываем её под
                    // references, даже если сессия или хеш изменятся до записи.
                    attempts.fail(&key, ms());
                    if !change {
                        log::failure(&ip, "login");
                    }
                }
                if change
                    && matched
                    && let Some(next) = body["next"].as_str()
                    && (10..=1024).contains(&len(next))
                    && next != current
                {
                    result.new = Some(encode(next)?);
                }
            }
            Self::Create => {
                let password = body["password"]
                    .as_str()
                    .ok_or(rusqlite::Error::InvalidQuery)?;
                result.new = Some(encode(password)?);
            }
        }
        Ok(result)
    }
}

impl Action {
    pub(crate) fn needs_password(&self) -> bool {
        matches!(
            self,
            Self::Setup
                | Self::Login
                | Self::Password
                | Self::Accept(_)
                | Self::User(None, _)
                | Self::User(_, users::Edit::Reset)
        )
    }
}
