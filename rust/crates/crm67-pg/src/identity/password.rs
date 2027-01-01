use super::*;

impl Accounts {
    /// A password change requires a live browser session and the current password.
    pub async fn change_password(
        &self,
        h: &HeaderMap,
        current: String,
        next: String,
    ) -> Result<bool> {
        if h.contains_key(http::header::AUTHORIZATION)
            || current == next
            || !(10..=1024).contains(&next.encode_utf16().count())
        {
            return Ok(false);
        }
        let Some(token) = auth::session_digest(h) else {
            return Ok(false);
        };
        let _slot = self.passwords.acquire().await?;
        let initial: Option<(i64, String, String)> = query_as(
            "SELECT u.id,u.email,u.password_hash FROM users u JOIN sessions s ON s.user_id=u.id
             JOIN roles r ON r.id=u.role_id WHERE s.token_hash=$1 AND s.expires_at>$2
             AND u.disabled_at IS NULL AND (u.access_until IS NULL OR u.access_until>$3)",
        )
        .bind(&token)
        .bind(now())
        .bind(now() / 1000)
        .fetch_optional(&self.pool)
        .await?;
        let Some((id, email, old)) = initial else {
            return Ok(false);
        };
        let key = auth::hash(&email);
        if self.attempts.blocked(&key, now()) != 0 {
            return Ok(false);
        }
        let checked = tokio::task::spawn_blocking(move || -> Result<_> {
            if !auth::verify_password(current, &old)? {
                return Ok(None);
            }
            Ok(Some((old, auth::encode_password(&next)?)))
        })
        .await??;
        let Some((old, digest)) = checked else {
            self.attempts.fail(&key, now());
            return Ok(false);
        };
        let mut tx = self.pool.begin().await?;
        let valid:Option<i64>=query_scalar(
            "SELECT u.id FROM users u JOIN sessions s ON s.user_id=u.id JOIN roles r ON r.id=u.role_id
             WHERE u.id=$1 AND u.password_hash=$2 AND s.token_hash=$3 AND s.expires_at>$4
             AND u.disabled_at IS NULL AND (u.access_until IS NULL OR u.access_until>$5)
             FOR UPDATE OF u,s")
            .bind(id).bind(old).bind(&token).bind(now()).bind(now()/1000)
            .fetch_optional(&mut *tx).await?;
        if valid.is_none() {
            return Ok(false);
        }
        query("UPDATE users SET password_hash=$1 WHERE id=$2")
            .bind(digest)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        query("DELETE FROM sessions WHERE user_id=$1 AND token_hash<>$2")
            .bind(id)
            .bind(token)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.attempts.clear(&key);
        Ok(true)
    }
}
