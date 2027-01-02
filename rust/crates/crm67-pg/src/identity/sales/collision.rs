// CRM 67 — изменённая версия today CRM, 2027-01-02.
//! All identifiers are fixed here. Input values are bound, including partial updates.
use super::write::text;
use super::*;
use crm_core::sales_values as values;

#[derive(Debug)]
pub struct DuplicateConflict(pub Value);
impl std::fmt::Display for DuplicateConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Запись с такими реквизитами уже существует")
    }
}
impl std::error::Error for DuplicateConflict {}

impl Request {
    async fn conflict(&mut self, kind: Kind, id: i64, key: &str) -> Result<DuplicateConflict> {
        let (table, label) = kind.names();
        let by = key.split(':').next().unwrap_or_default();
        let reason = match by {
            "phone" => "тот же телефон",
            "email" => "та же почта",
            "inn" => "тот же ИНН",
            "site" => "тот же сайт",
            _ => "",
        };
        let message = if kind == Kind::Contact {
            "Такой контакт уже есть"
        } else {
            "Такая компания уже есть"
        };
        let hidden = matches!(by, "phone" | "email")
            && !self.user().is_some_and(|u| can(u, SEE_CONTACT_DETAILS));
        let row = if hidden {
            None
        } else {
            self.sales_rows(kind, 0, 1, Some(id)).await?.pop()
        };
        let owner: Option<String> = if hidden {
            None
        } else {
            query_scalar(&format!("SELECT u.name FROM {table} e JOIN users u ON u.id=e.owner_id WHERE e.id=$1 AND u.name<>''")).bind(id).fetch_optional(&mut *self.tx).await?
        };
        Ok(DuplicateConflict(
            json!({"error":format!("{message}: {reason}"),
            "duplicate":{"kind":label,"by":by,"reason":reason,"id":row.as_ref().map(|_|id),"visible":row.is_some(),
            "name":row.map(|r|r["name"].clone()),"owner_name":owner,"force":self.can_force_duplicate()}}),
        ))
    }

    pub(super) async fn index_entity(&mut self, kind: Kind, id: i64, row: &Value) -> Result<()> {
        self.index_checked(kind, id, row, false).await.map(|_| ())
    }

    pub(super) fn can_force_duplicate(&self) -> bool {
        self.user().is_some_and(|u| u.role_kind == "owner") && !self.personal_key()
    }

    pub(super) async fn index_checked(
        &mut self,
        kind: Kind,
        id: i64,
        row: &Value,
        force: bool,
    ) -> Result<Option<i64>> {
        let (table, label) = kind.names();
        let mail = ["email", "email2", "email3"]
            .map(|k| text(&row[k]))
            .join(",");
        let office = row["company_id"].as_i64();
        let person = if kind == Kind::Contact {
            values::person_key(text(&row["name"]))
        } else {
            String::new()
        };
        let mut keys = values::dup_keys(
            label,
            text(&row["phone"]),
            text(&row["work_phone"]),
            &mail,
            text(&row["website"]),
        );
        let fields: Vec<(String, String)> = query_as(
            "SELECT f.name,v.value FROM custom_field_values v
            JOIN custom_fields f ON f.id=v.field_id WHERE f.entity_type=$1 AND v.entity_id=$2",
        )
        .bind(label)
        .bind(id)
        .fetch_all(&mut *self.tx)
        .await?;
        for (name, value) in fields {
            if values::inn_field(&name) {
                let inn = values::inn(&value);
                if !inn.is_empty() {
                    keys.push(format!("inn:{inn}"))
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        keys.retain(|key| seen.insert(key.clone()));
        // Keep previously acknowledged collisions, but never exempt a new key.
        // A shared office is only an exception for distinct people, never for a tax id.
        let duplicate: Option<(i64,String)> = query_as(
            "SELECT k.entity_id,k.key FROM entity_keys k WHERE k.kind=$1 AND k.key=ANY($2)
              AND k.entity_id<>$3
              AND NOT ($4::bigint IS NOT NULL AND k.company_id IS NOT DISTINCT FROM $4
                       AND k.person<>$5 AND k.key NOT LIKE 'inn:%')
              AND NOT EXISTS(SELECT FROM entity_keys prev
                  WHERE prev.kind=$1 AND prev.entity_id=$3 AND prev.key=k.key
                    AND (k.key LIKE 'inn:%' OR prev.company_id IS DISTINCT FROM k.company_id
                         OR prev.company_id IS NULL OR prev.person=k.person)) ORDER BY array_position($2,k.key),k.entity_id LIMIT 1",
        )
        .bind(label)
        .bind(&keys)
        .bind(id)
        .bind(office)
        .bind(&person)
        .fetch_optional(&mut *self.tx)
        .await?;
        let mut accepted = None;
        if let Some((other, key)) = duplicate {
            if !force {
                return Err(self.conflict(kind, other, &key).await?.into());
            }
            query(&format!("UPDATE {table} SET duplicate_ok=1 WHERE id=$1"))
                .bind(id)
                .execute(&mut *self.tx)
                .await?;
            accepted = Some(other);
        }
        if kind == Kind::Company {
            let name = values::company(text(&row["name"]));
            if !name.is_empty() {
                keys.push(format!("name:{name}"))
            }
        }
        query("DELETE FROM entity_keys WHERE kind=$1 AND entity_id=$2")
            .bind(label)
            .bind(id)
            .execute(&mut *self.tx)
            .await?;
        query(
            "INSERT INTO entity_keys(kind,key,entity_id,company_id,person)
            SELECT $1,unnest($2::text[]),$3,$4,$5",
        )
        .bind(label)
        .bind(keys)
        .bind(id)
        .bind(office)
        .bind(person)
        .execute(&mut *self.tx)
        .await?;
        Ok(accepted)
    }
}
