use crm_core::{
    access::{Policy, Record, Trash, route::Declaration},
    auth,
};
use crm67_pg::{
    Result,
    identity::{Accounts, sales::Kind},
    migrate, transfer,
};
use http::{HeaderMap, Method};
use rusqlite::{Connection, params};
use sqlx_core::{query::query, query_scalar::query_scalar};
use sqlx_postgres::PgPool;

fn cookie(id: i64) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("cookie", format!("today_session=test{id}").parse().unwrap());
    h
}

fn fixture(path: &str) -> Result<Connection> {
    let db = Connection::open(path)?;
    crm_core::schema::prepare(&db)?;
    db.execute_batch(r#"INSERT INTO pipelines(id,name) VALUES(2,'Private');
        INSERT INTO stages(id,pipeline_id,name) VALUES(20,2,'Private');
        INSERT INTO user_groups(id,name) VALUES(9,'Team');
        UPDATE roles SET deal_scope='group',pipeline_scope='assigned',rights_json='["deals.edit"]' WHERE builtin='manager';
        UPDATE roles SET rights_json='["see.notes"]' WHERE builtin='guest';"#)?;
    for (id, role, group) in [
        (1, "owner", None),
        (2, "manager", Some(9)),
        (3, "guest", None),
        (4, "manager", Some(9)),
        (5, "manager", None),
    ] {
        db.execute(
            "INSERT INTO users(id,name,email,password_hash,role_id,group_id)
            SELECT ?1,?2,?3,'disabled',id,?4 FROM roles WHERE builtin=?2",
            params![id, role, format!("u{id}@example.test"), group],
        )?;
        db.execute(
            "INSERT INTO sessions VALUES(?1,?2,4102444800000)",
            params![auth::hash(&format!("test{id}")), id],
        )?;
    }
    db.execute_batch(r#"INSERT INTO user_pipelines VALUES(2,1),(3,2),(5,1);
        INSERT INTO companies(id,name,owner_id) VALUES(1,'One',1),(2,'Two',1),(3,'Private',1);
        INSERT INTO contacts(id,name,owner_id,company_id,email,phone,notes) VALUES
            (1,'Alice',1,1,'alice@example.test','+79999999999','Internal'),
            (2,'Bob',1,1,'bob@example.test','',''),(3,'Guest contact',1,2,'','',''),
            (4,'Unlinked',2,NULL,'','',''),(5,'Hidden',1,3,'','','');
        INSERT INTO deals(id,name,stage_id,owner_id,company_id,contact_id,price) VALUES
            (1,'Team deal',1,4,1,1,100),(2,'Guest deal',20,2,2,3,200),(3,'Other',1,5,3,5,300),
            (4,'Trash',1,2,NULL,NULL,0);
        INSERT INTO deal_contacts(deal_id,contact_id) VALUES(1,1),(1,2),(2,3),(3,5);
        UPDATE deals SET price=120,stage_id=2 WHERE id=1;
        UPDATE deals SET deleted_at=CURRENT_TIMESTAMP WHERE id=4;
        INSERT INTO custom_fields(id,entity_type,name,field_type,options_json) VALUES
            (1,'deal','Level','select','["A","B"]'),(2,'contact','Telegram','text','[]'),(3,'company','Code','text','[]');
        INSERT INTO custom_field_values VALUES(1,1,'B'),(2,1,'private'),(3,1,'ABC');
        INSERT INTO deal_card_layouts(pipeline_id,fields_json) VALUES(1,'["price","source"]');
        INSERT INTO tag_colors(tag_key,color) VALUES('vip','#06b6d4');
        INSERT INTO duplicate_dismissals(kind,a_id,b_id,user_id) VALUES('contact',1,2,1);
        INSERT INTO entity_merges(kind,target_id,source_ids_json,label,snapshot_json,user_id)
            VALUES('company',1,'[8]','Sample','{"test":true}',1);
        INSERT INTO notes(deal_id,user_id,body) VALUES(1,2,'Note');
        INSERT INTO entity_activity(entity_type,entity_id,event) VALUES('company',1,'Event');
        INSERT INTO activity(deal_id,user_id,event) VALUES(1,2,'Event');
        INSERT INTO entity_notes(entity_type,entity_id,body) VALUES('contact',1,'Note');"#)?;
    Ok(db)
}

#[tokio::test]
#[ignore = "run scripts/test-crm67-pg.sh"]
async fn sales_parity() -> Result<()> {
    let path = std::env::var("CRM67_SALES_FIXTURE")?;
    let db = fixture(&path)?;
    let pool = PgPool::connect(&std::env::var("CRM67_SALES_URL")?).await?;
    migrate(&pool).await?;
    transfer::import(&pool, &path, true).await?;
    query("UPDATE roles SET rights_json='[]' WHERE builtin='manager'")
        .execute(&pool)
        .await?;
    assert!(transfer::import_sales(&pool, &path).await.is_err());
    query(r#"UPDATE roles SET rights_json='["deals.edit"]' WHERE builtin='manager'"#)
        .execute(&pool)
        .await?;
    db.execute("INSERT INTO custom_field_values VALUES(1,9999,'A')", [])?;
    assert!(transfer::import_sales(&pool, &path).await.is_err());
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM companies")
            .fetch_one(&pool)
            .await?,
        0
    );
    db.execute("DELETE FROM custom_field_values WHERE entity_id=9999", [])?;
    transfer::import_sales(&pool, &path).await?;
    assert!(transfer::import_sales(&pool, &path).await.is_err());
    for table in [
        "deals",
        "companies",
        "contacts",
        "activity",
        "entity_activity",
        "deal_contacts",
        "notes",
        "entity_notes",
        "custom_field_values",
        "deal_field_history",
        "deal_stage_history",
        "entity_keys",
        "custom_fields",
        "loss_reasons",
        "deal_card_layouts",
        "tag_colors",
        "entity_merges",
        "duplicate_dismissals",
    ] {
        let sql = format!("SELECT count(*) FROM {table}");
        assert_eq!(
            db.query_row(&sql, [], |r| r.get::<_, i64>(0))?,
            query_scalar::<_, i64>(&sql).fetch_one(&pool).await?,
            "{table}"
        );
    }
    let accounts = Accounts::new(pool.clone());
    let read = Declaration::signed_in().with_handler(());
    for id in 1..=5 {
        let h = cookie(id);
        let old = auth::authenticate(&db, &h, "/api/deals", "local", read.auth_route())?
            .outcome
            .unwrap();
        let p = Policy::load(&db, &old)?.unwrap();
        let mut req = accounts
            .request(&h, &Method::GET, "/api/deals", "local", &read)
            .await?;
        for (kind, record) in [
            (Kind::Deal, Record::Deal),
            (Kind::Company, Record::Company),
            (Kind::Contact, Record::Contact),
        ] {
            let mut expected = vec![];
            for n in 1..=5 {
                let allowed = p.visible(record, n, Trash::Live)?;
                if allowed {
                    expected.push(n)
                }
                assert_eq!(
                    req.sales_card(kind, n).await?.is_some(),
                    allowed,
                    "{id} {record:?} {n}"
                );
            }
            let mut ids = vec![];
            while let Some(row) = req
                .sales_page(kind, *ids.last().unwrap_or(&0), 1)
                .await?
                .first()
            {
                ids.push(row["id"].as_i64().unwrap());
                assert!(ids.len() <= 5);
            }
            assert_eq!(ids, expected);
        }
        if id == 2 {
            let contact = req.sales_card(Kind::Contact, 1).await?.unwrap();
            assert_eq!(contact["phone"], "");
            assert_eq!(contact["email"], "");
            assert_eq!(contact["notes"], "");
            assert!(contact["fields"].as_array().unwrap().is_empty());
            assert!(req.stage_history(1, None).await?.is_empty());
            assert!(req.field_history(1, None).await?.is_empty());
        }
        if id == 1 {
            let card = req.sales_card(Kind::Deal, 1).await?.unwrap();
            assert_eq!(card["contact_ids"], serde_json::json!([1, 2]));
            assert_eq!(card["fields"][0]["value"], "B");
            assert_eq!(req.stage_history(1, None).await?.len(), 2);
            assert!(
                req.field_history(1, None)
                    .await?
                    .iter()
                    .any(|v| v["field"] == "price" && v["new_value"] == "120")
            );
        }
    }
    assert!(
        accounts
            .update_deal(&cookie(3), 2, 20, 400, "")
            .await
            .is_err()
    );
    assert!(
        accounts
            .update_deal(&cookie(2), 3, 1, 400, "")
            .await
            .is_err()
    );
    assert!(
        accounts
            .update_deal(&cookie(2), 1, 20, 400, "")
            .await
            .is_err()
    );
    assert!(
        accounts
            .update_deal(&cookie(2), 1, 10, 400, "")
            .await
            .is_err()
    );
    accounts.update_deal(&cookie(2), 1, 3, 400, "").await?;
    accounts.update_deal(&cookie(2), 1, 3, 400, "").await?;
    for sql in [
        "SELECT count(*) FROM deal_stage_history WHERE deal_id=1 AND from_stage_id=2 AND to_stage_id=3 AND user_id=2",
        "SELECT count(*) FROM deal_field_history WHERE field='price' AND new_value='400' AND old_value='120' AND user_id=2",
        "SELECT count(*) FROM deals WHERE id=1 AND price=400 AND updated_by=2",
    ] {
        assert_eq!(query_scalar::<_, i64>(sql).fetch_one(&pool).await?, 1);
    }
    query("UPDATE custom_field_values SET value='A' WHERE field_id=1")
        .execute(&pool)
        .await?;
    assert_eq!(query_scalar::<_,i64>("SELECT count(*) FROM deal_field_history WHERE field='custom:1' AND old_value='B' AND new_value='A'").fetch_one(&pool).await?,1);
    query("DELETE FROM custom_field_values WHERE field_id=1")
        .execute(&pool)
        .await?;
    assert_eq!(query_scalar::<_,i64>(
        "SELECT count(*) FROM deal_field_history WHERE field='custom:1' AND old_value='A' AND new_value IS NULL"
    ).fetch_one(&pool).await?,1);
    let id: i64 =
        query_scalar("INSERT INTO deals(name,stage_id,contact_id) VALUES('New',1,1) RETURNING id")
            .fetch_one(&pool)
            .await?;
    assert!(id > 4);
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM deal_contacts WHERE deal_id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await?,
        1
    );
    Ok(())
}
