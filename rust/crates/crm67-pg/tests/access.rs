use crm_core::{
    access::{Policy, catalog::SETTINGS_USERS, route::Declaration},
    auth,
};
use crm67_pg::{Result, identity::Accounts, migrate, transfer};
use http::{HeaderMap, Method};
use rusqlite::{Connection, params};
use sqlx_core::{query::query, query_scalar::query_scalar};
use sqlx_postgres::PgPool;

fn cookie(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("cookie", format!("today_session={token}").parse().unwrap());
    h
}
fn bearer(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("authorization", format!("Bearer {token}").parse().unwrap());
    h
}

#[tokio::test]
#[ignore = "run scripts/test-crm67-pg.sh with a disposable database"]
async fn access_parity() -> Result<()> {
    let path = std::env::var("CRM67_TEST_FIXTURE")?;
    let db = Connection::open(&path)?;
    crm_core::schema::prepare(&db)?;
    db.execute_batch("INSERT INTO pipelines(id,name) VALUES(2,'Private');
        INSERT INTO user_groups(id,name) VALUES(7,'Sales');
        UPDATE roles SET deal_scope='group',pipeline_scope='assigned',rights_json='[\"deals.edit\"]' WHERE builtin='manager';
        UPDATE roles SET pipeline_scope='all', rights_json='[\"settings.users\",\"see.notes\"]' WHERE builtin='guest';")?;
    let password = "test credential";
    let digest = auth::encode_password(password)?;
    for (id, role, group) in [
        (1, "owner", None),
        (2, "manager", Some(7)),
        (3, "guest", None),
        (4, "manager", Some(7)),
        (5, "manager", None),
    ] {
        db.execute(
            "INSERT INTO users(id,name,email,password_hash,role_id,group_id)
            SELECT ?1,?2,?3,?4,id,?5 FROM roles WHERE builtin=?2",
            params![id, role, format!("u{id}@example.test"), digest, group],
        )?;
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,4102444800000)",
            params![auth::hash(&format!("session{id}")), id],
        )?;
    }
    db.execute_batch(
        "INSERT INTO user_pipelines VALUES(2,1),(3,2);
        INSERT INTO pipeline_favorites VALUES(2,1,1);
        INSERT INTO access_activity(target_type,target_id,event) VALUES('role',99,'deleted');",
    )?;
    let key = format!("tcrm_{}", "a".repeat(43));
    let personal = format!("tcrm_{}", "b".repeat(43));
    for (token, kind, user) in [
        (&key, "integration", None),
        (&personal, "personal", Some(1)),
    ] {
        db.execute("INSERT INTO api_keys(name,token_hash,prefix,scopes_json,user_id,kind) VALUES('Example',?1,'tcrm_','[\"leads:write\"]',?2,?3)",params![auth::hash(token),user,kind])?;
    }
    let pool = PgPool::connect(&std::env::var("CRM67_TEST_URL")?).await?;
    migrate(&pool).await?;
    transfer::import(&pool, &path, false).await?;
    query("UPDATE pipelines SET name='Other' WHERE id=2")
        .execute(&pool)
        .await?;
    assert!(transfer::import(&pool, &path, true).await.is_err());
    query("UPDATE pipelines SET name='Private' WHERE id=2")
        .execute(&pool)
        .await?;
    transfer::import(&pool, &path, true).await?;
    assert!(transfer::import(&pool, &path, true).await.is_err());
    assert_eq!(
        query_scalar::<_, i64>("INSERT INTO roles(name,kind) VALUES('Extra','staff') RETURNING id")
            .fetch_one(&pool)
            .await?,
        100
    );
    let authn = Accounts::new(pool.clone());
    let read = Declaration::signed_in().with_handler(());
    let users = Declaration::need(&[SETTINGS_USERS]).with_handler(());
    for id in 1..=5 {
        let h = cookie(&format!("session{id}"));
        let old = auth::authenticate(&db, &h, "/api/me", "local", read.auth_route())?
            .outcome
            .unwrap();
        let p = Policy::load(&db, &old)?.unwrap();
        let mut req = authn
            .request(&h, &Method::GET, "/api/me", "local", &read)
            .await?;
        assert_eq!(
            serde_json::to_value(req.authentication().outcome.as_ref().unwrap())?,
            serde_json::to_value(&old)?
        );
        assert_eq!(req.people().await?.as_deref(), p.people());
        let pipes = req
            .pipelines()
            .await?
            .into_iter()
            .map(|x| x.0)
            .collect::<Vec<_>>();
        assert_eq!(pipes, p.pipelines().unwrap_or(&[1, 2]));
        for (route, method) in [(&users, Method::GET), (&read, Method::POST)] {
            let allowed = route.authorize(&method, Some(&p), None)?.is_ok();
            let pg = authn
                .request(&h, &method, "/api/users", "local", route)
                .await?;
            assert_eq!(pg.user().is_some(), allowed);
            if id == 3 {
                assert!(!allowed);
            }
        }
    }
    let api = Declaration::api_key("leads:write", &[]).with_handler(());
    let denied = Declaration::api_key("crm:read", &[]).with_handler(());
    for (route, ok) in [(&api, true), (&denied, false), (&read, false)] {
        let req = authn
            .request(
                &bearer(&key),
                &Method::POST,
                "/api/v1/leads",
                "local",
                route,
            )
            .await?;
        assert_eq!(req.authentication().outcome.is_ok(), ok);
    }
    let check = async |h: HeaderMap| -> Result<bool> {
        Ok(authn
            .request(&h, &Method::GET, "/api/me", "local", &read)
            .await?
            .user()
            .is_some())
    };
    assert!(check(bearer(&personal)).await?);
    query("UPDATE api_keys SET revoked_at=now()")
        .execute(&pool)
        .await?;
    assert!(!check(bearer(&personal)).await?);
    assert!(
        authn
            .login("u2@example.test", "incorrect".into())
            .await?
            .is_none()
    );
    let token = authn
        .login(" U2@example.test ", password.into())
        .await?
        .unwrap();
    assert!(check(cookie(&token)).await?);
    authn.logout(&cookie(&token)).await?;
    assert!(!check(cookie(&token)).await?);
    let replacement = "second test credential";
    let other = authn
        .login("u5@example.test", password.into())
        .await?
        .unwrap();
    assert!(
        authn
            .change_password(&cookie("session5"), password.into(), replacement.into())
            .await?
    );
    assert!(check(cookie("session5")).await?);
    assert!(!check(cookie(&other)).await?);
    assert!(
        authn
            .login("u5@example.test", password.into())
            .await?
            .is_none()
    );
    assert!(
        authn
            .login("u5@example.test", replacement.into())
            .await?
            .is_some()
    );
    let owner = cookie("session1");
    assert!(authn.set_enabled(&owner, 1, false).await.is_err());
    assert!(
        authn
            .set_enabled(&cookie("session2"), 4, false)
            .await
            .is_err()
    );
    let role = authn
        .create_staff_role(
            &owner,
            "Sales team",
            &[crm_core::access::catalog::DEALS_EDIT],
            crm_core::access::Scope::Own,
            true,
        )
        .await?;
    assert!(authn.assign(&owner, 1, role, &[1]).await.is_err());
    assert!(authn.assign(&owner, 3, role, &[1]).await.is_err());
    let staff = authn
        .create_staff(
            &owner,
            crm67_pg::identity::Staff {
                name: "New",
                email: "new@example.test",
                password: password.into(),
                group_id: Some(7),
                role_id: role,
                pipelines: &[1],
            },
        )
        .await?;
    assert!(staff > 5);
    assert!(authn.assign(&owner, 2, role, &[12345]).await.is_err());
    let inspect = async || -> Result<_> {
        let mut req = authn
            .request(&cookie("session2"), &Method::GET, "/api/me", "local", &read)
            .await?;
        Ok((req.user().unwrap().role_id, req.pipelines().await?[0].0))
    };
    let before = inspect().await?;
    assert_ne!(before.0, role);
    assert_eq!(before.1, 1);
    authn.assign(&owner, 2, role, &[2]).await?;
    assert_eq!(inspect().await?, (role, 2));
    query("INSERT INTO api_keys(name,token_hash,prefix,scopes_json,user_id,kind) VALUES('test','unused','x','[]',2,'personal')").execute(&pool).await?;
    authn.set_enabled(&owner, 2, false).await?;
    assert_eq!(
        query_scalar::<_, i64>(
            "SELECT count(*) FROM api_keys WHERE user_id=2 AND revoked_at IS NULL"
        )
        .fetch_one(&pool)
        .await?,
        0
    );
    authn.set_enabled(&owner, 2, true).await?;
    assert!(!check(cookie("session2")).await?);
    authn.set_enabled(&owner, 2, false).await?;
    query("UPDATE users SET access_until=1 WHERE id=3")
        .execute(&pool)
        .await?;
    query("UPDATE sessions SET expires_at=1 WHERE user_id=4")
        .execute(&pool)
        .await?;
    for id in 2..=4 {
        assert!(!check(cookie(&format!("session{id}"))).await?);
    }
    assert!(
        authn
            .login("u2@example.test", password.into())
            .await?
            .is_none()
    );
    query("UPDATE users SET role_id=NULL WHERE id=1")
        .execute(&pool)
        .await?;
    assert!(!check(cookie("session1")).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "run scripts/test-crm67-pg.sh with a disposable database"]
async fn setup_once() -> Result<()> {
    let pool = PgPool::connect(&std::env::var("CRM67_TEST_FRESH")?).await?;
    let accounts = Accounts::new(pool.clone());
    let make = |email: &'static str| accounts.setup("Owner", email, "test credential".into());
    let (a, b) = tokio::join!(make("a@example.test"), make("b@example.test"));
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM users")
            .fetch_one(&pool)
            .await?,
        1
    );
    Ok(())
}
