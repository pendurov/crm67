// CRM 67 — изменённая версия today CRM, 2027-01-01.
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
    writes(&accounts, &pool).await?;
    tasks(&accounts, &pool).await?;
    rules(&accounts, &pool).await?;
    Ok(())
}

async fn writes(a: &Accounts, pool: &PgPool) -> Result<()> {
    use Kind::*;
    use serde_json::json;
    let h = cookie(1);
    let mgr = cookie(2);
    let guest = cookie(3);
    query("INSERT INTO custom_fields(id,name,entity_type,field_type,api_only) VALUES
        (10,'ИНН','company','text',0),(11,'Internal','company','text',1),(12,'Дата','contact','date',0)")
        .execute(pool).await?;
    let company=a.save_sales(&h,Company,None,&json!({
        "name":"Test","website":"https://www.example.test/catalog","fields":{"10":"1234567890"}
    })).await?;
    for bad in [
        json!({"name":"Other","website":"example.test"}),
        json!({"name":"Other","fields":{"10":"123 456 7890"}}),
        json!({"name":"Other","fields":{"11":"x"}}),
        json!({"name":"Other","fields":{"12":"2024-01-01"}}),
        json!({"name":"Other","owner_id":3}),
        json!({"name":"Other","duplicate_ok":1}),
    ] {
        assert!(a.save_sales(&h, Company, None, &bad).await.is_err());
    }
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM companies")
            .fetch_one(pool)
            .await?,
        4
    );
    a.save_sales(
        &h,
        Company,
        Some(company),
        &json!({"address":"New","email":"sales@example.test"}),
    )
    .await?;
    assert!(
        a.save_sales(
            &h,
            Company,
            Some(1),
            &json!({"email2":"SALES@example.test"})
        )
        .await
        .is_err()
    );
    let contact=a.save_sales(&h,Contact,None,&json!({
        "first_name":"Ivan","last_name":"Test","company_id":company,"phone":"8 (912) 123-45-67",
        "email":"IVAN@example.test","notes":"private","fields":{"12":"2028-02-29"}
    })).await?;
    let second = a
        .save_sales(
            &h,
            Contact,
            None,
            &json!({"name":"Jane","company_id":company,"phone":"+79121234567"}),
        )
        .await?;
    for bad in [
        json!({"name":"Test Ivan","company_id":company,"work_phone":"+79121234567"}),
        json!({"name":"Office","phone":"89121234567"}),
        json!({"name":"Person","email3":"other@example.test, ivan@example.test"}),
        json!({"name":"Joe","fields":{"12":"2027-02-29"}}),
    ] {
        assert!(a.save_sales(&h, Contact, None, &bad).await.is_err());
    }
    assert!(
        a.save_sales(&h, Contact, Some(second), &json!({"company_id":null}))
            .await
            .is_err()
    );
    a.save_sales(
        &h,
        Contact,
        Some(contact),
        &json!({"email":"updated@example.test"}),
    )
    .await?;
    a.save_sales(&h, Contact, None, &json!({"email":"ivan@example.test"}))
        .await?;
    let deal=a.save_sales(&h,Deal,None,&json!({
        "stage_id":1,"company_id":company,"contact_id":contact,"contact_ids":[second,second],
        "owner_id":2,"price":300,"fields":{"1":"B"}
    })).await?;
    let read = Declaration::signed_in().with_handler(());
    {
        let mut req = a
            .request(&h, &Method::GET, "/api/deals", "local", &read)
            .await?;
        let card = req.sales_card(Deal, deal).await?.unwrap();
        assert_eq!(card["contact_ids"], json!([contact, second]));
        assert_eq!(card["created_by"], 1);
        assert_eq!(card["name"], format!("#{deal}"));
        let person = req.sales_card(Contact, contact).await?.unwrap();
        assert_eq!(person["name"], "Ivan Test");
        assert_eq!(person["email"], "updated@example.test");
    }
    query(
        r#"UPDATE roles SET rights_json='["deals.edit","contacts.edit"]' WHERE builtin='manager'"#,
    )
    .execute(pool)
    .await?;
    a.save_sales(
        &mgr,
        Contact,
        Some(contact),
        &json!({
            "email":"","notes":"","position":"Engineer"
        }),
    )
    .await?;
    let mut req = a
        .request(&h, &Method::GET, "/api/contacts", "local", &read)
        .await?;
    let updated = req.sales_card(Contact, contact).await?.unwrap();
    assert_eq!(updated["position"], "Engineer");
    assert_eq!(updated["notes"], "private");
    assert_eq!(updated["email"], "updated@example.test");
    drop(req);
    for body in [
        json!({"owner_id":1}),
        json!({"contact_id":5}),
        json!({"contact_ids":[5]}),
        json!({"fields":{"1":"Invalid"},"price":450}),
        json!({"updated_by":1}),
        json!({"stage_id":20}),
        json!({"price":-1}),
    ] {
        assert!(a.save_sales(&mgr, Deal, Some(deal), &body).await.is_err());
    }
    assert!(
        a.save_sales(&guest, Deal, None, &json!({"stage_id":20}))
            .await
            .is_err()
    );
    assert_eq!(
        query_scalar::<_, i64>("SELECT price FROM deals WHERE id=$1")
            .bind(deal)
            .fetch_one(pool)
            .await?,
        300
    );
    a.save_sales(
        &mgr,
        Deal,
        Some(deal),
        &json!({"name":"Updated","fields":{"1":"A"},"contact_ids":[],"owner_id":4}),
    )
    .await?;
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM deal_contacts WHERE deal_id=$1")
            .bind(deal)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(query_scalar::<_,i64>("SELECT count(*) FROM deal_field_history WHERE deal_id=$1 AND field='custom:1' AND user_id=2 AND new_value='A'").bind(deal).fetch_one(pool).await?,1);
    let candidate = json!({"name":"Race","email":"race@example.test"});
    let (one, two) = tokio::join!(
        a.save_sales(&h, Contact, None, &candidate),
        a.save_sales(&h, Contact, None, &candidate)
    );
    assert_ne!(one.is_ok(), two.is_ok());
    let error = one.err().or(two.err()).unwrap();
    assert!(error.to_string().contains("уже существует"), "{error}");
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM contacts WHERE email='race@example.test'")
            .fetch_one(pool)
            .await?,
        1
    );
    Ok(())
}

async fn tasks(a: &Accounts, pool: &PgPool) -> Result<()> {
    use serde_json::json;
    let owner = cookie(1);
    let mgr = cookie(2);
    let guest = cookie(3);
    query(
        r#"UPDATE roles SET rights_json='["tasks.create","tasks.edit"]' WHERE builtin='manager'"#,
    )
    .execute(pool)
    .await?;
    let task = json!({"title":"Call","owner_id":2,"deal_id":1,"duration_minutes":30,"due_at":"2027-01-03T13:00:00+03:00"});
    let id = a.save_task(&owner, None, &task).await?;
    let read = Declaration::signed_in().with_handler(());
    let mut r = a
        .request(&mgr, &Method::GET, "/api/tasks", "local", &read)
        .await?;
    let rows = r.tasks(0, 20, true).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["due_at"], "2027-01-03T10:00:00.000Z");
    drop(r);
    let mut r = a
        .request(&guest, &Method::GET, "/api/tasks", "local", &read)
        .await?;
    assert!(r.tasks(0, 20, false).await?.is_empty());
    drop(r);
    assert!(
        a.save_task(&mgr, Some(id), &json!({"owner_id":5}))
            .await
            .is_err()
    );
    assert!(
        a.save_task(&mgr, Some(id), &json!({"duration_minutes":1441}))
            .await
            .is_err()
    );
    assert!(
        a.save_task(&guest, Some(id), &json!({"completed":true}))
            .await
            .is_err()
    );
    a.save_task(&mgr, Some(id), &json!({"completed":true,"result":"Done"}))
        .await?;
    let mut r = a
        .request(&mgr, &Method::GET, "/api/tasks", "local", &read)
        .await?;
    assert!(r.tasks(0, 20, true).await?.is_empty());
    assert_eq!(r.tasks(0, 20, false).await?[0]["completion_result"], "Done");
    drop(r);
    a.save_task(&owner, Some(id), &json!({"completed":false,"all_day":true}))
        .await?;
    assert!(
        a.save_task(&mgr, Some(id), &json!({"deleted":true}))
            .await
            .is_err()
    );
    a.save_task(&owner, Some(id), &json!({"deleted":true}))
        .await?;
    assert!(a.save_task(&owner, Some(id), &task).await.is_err());
    Ok(())
}

async fn rules(a: &Accounts, pool: &PgPool) -> Result<()> {
    use serde_json::json;
    query(
        r#"INSERT INTO stage_triggers(stage_id,event,idle_days,action,config_json,position) VALUES
        (1,'enter',0,'stage','{"stage_id":2}',1),
        (2,'enter',0,'owner','{"user_id":2}',1),
        (2,'enter',0,'task','{"title":"Call {сделка}","due_days":1,"important":true}',2),
        (1,'enter',0,'tag','{"tags":"VIP,vip"}',2),
        (3,'idle',2,'task','{"title":"Follow up"}',1)"#,
    )
    .execute(pool)
    .await?;
    let h = cookie(1);
    let id = a
        .save_sales(&h, Kind::Deal, None, &json!({"stage_id":1,"name":"Lead"}))
        .await?;
    assert!(
        query_scalar::<_, bool>(
            "SELECT stage_id=2 AND owner_id=2 AND tags='VIP' FROM deals WHERE id=$1"
        )
        .bind(id)
        .fetch_one(pool)
        .await?
    );
    assert!(
        query_scalar::<_, bool>(
            "SELECT important=1 AND title='Call Lead' AND owner_id=2 FROM tasks WHERE deal_id=$1"
        )
        .bind(id)
        .fetch_one(pool)
        .await?
    );
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM stage_trigger_runs WHERE deal_id=$1")
            .bind(id)
            .fetch_one(pool)
            .await?,
        4
    );
    let idle = a
        .save_sales(&h, Kind::Deal, None, &json!({"stage_id":3,"name":"Idle"}))
        .await?;
    query("UPDATE deals SET created_at=now()-interval '4 days',updated_at=now()-interval '4 days' WHERE id=$1").bind(idle).execute(pool).await?;
    query("UPDATE deal_stage_history SET created_at=now()-interval '4 days' WHERE deal_id=$1")
        .bind(idle)
        .execute(pool)
        .await?;
    assert_eq!(a.idle_rules().await?, 1);
    assert_eq!(a.idle_rules().await?, 0);
    assert_eq!(
        query_scalar::<_, String>("SELECT title FROM tasks WHERE deal_id=$1")
            .bind(idle)
            .fetch_one(pool)
            .await?,
        "Follow up"
    );
    Ok(())
}
