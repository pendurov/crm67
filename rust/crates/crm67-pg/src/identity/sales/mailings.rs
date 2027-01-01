// CRM 67 — изменённая версия today CRM, 2027-01-01.
use super::*;

impl Accounts {
    pub async fn mailing_contact(
        &self,
        h: &HeaderMap,
        deal: i64,
        key: &str,
        update: Option<&Value>,
    ) -> Result<Value> {
        if h.contains_key(http::header::AUTHORIZATION) {
            return Err("Нет прав".into());
        }
        if key.len() != 22
            || !key
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-'))
        {
            return Err("Проверьте разговор".into());
        }
        let route = Declaration::need(&[DEALS_EDIT, SEE_NOTES]).with_handler(());
        let method = if update.is_some() {
            Method::PUT
        } else {
            Method::GET
        };
        let mut r = self
            .request(h, &method, "/api/deals", "local", &route)
            .await?;
        let details = can(r.user().ok_or("Нет прав")?, SEE_CONTACT_DETAILS);
        r.require_visible(Kind::Deal, deal).await?;
        let found:Option<(i64,String,bool)>=query_as("SELECT c.id,c.name,o.contact_id IS NOT NULL
          FROM comms_chats t JOIN deals d ON d.id=t.place
          JOIN deal_communications last ON last.id=t.last_id
          LEFT JOIN LATERAL (SELECT i.contact_id FROM deal_communications i WHERE i.deal_id=t.place AND i.conv_key=t.conv_key
             AND i.integration_id=t.integration_id AND i.channel=t.channel AND i.kind='message' AND i.source='integration'
             AND i.direction='incoming' AND i.peer<>'' ORDER BY i.id DESC LIMIT 1) m ON true
          JOIN contacts c ON c.id=coalesce(m.contact_id,last.contact_id,d.contact_id) AND c.deleted_at IS NULL
          LEFT JOIN mailing_optouts o ON o.contact_id=c.id WHERE t.place=$1 AND t.conv_key=$2 AND d.deleted_at IS NULL")
          .bind(deal).bind(key).fetch_optional(&mut *r.tx).await?;
        let Some((id, name, mut blocked)) = found else {
            return Ok(json!({"available":false}));
        };
        if r.sales_rows(Kind::Contact, 0, 1, Some(id))
            .await?
            .is_empty()
        {
            return Ok(json!({"available":false}));
        }
        if let Some(b) = update {
            blocked = b["blocked"]
                .as_bool()
                .filter(|_| b["contact_id"] == id)
                .ok_or("Контакт переписки изменился")?;
            query(if blocked {
                "INSERT INTO mailing_optouts(contact_id) VALUES($1) ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM mailing_optouts WHERE contact_id=$1"
            })
            .bind(id)
            .execute(&mut *r.tx)
            .await?;
            r.tx.commit().await?;
        }
        Ok(
            json!({"available":true,"contact_id":id,"contact_name":if details{name}else{crm_core::sql::mask(&name)},"blocked":blocked}),
        )
    }
}
