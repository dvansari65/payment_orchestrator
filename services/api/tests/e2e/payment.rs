use std::{
    collections::HashSet,
    sync::{Arc, Barrier},
};

use reqwest::Response;
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::helpers::{TestApp, valid_payment};

#[tokio::test]
async fn create_payment_returns_202_and_persist_row() {
    let app = TestApp::spawn().await;
    let idemp_key = Uuid::now_v7().to_string();

    let res = app
        .post_payment(
            Some(&app.merchant_api_key),
            Some(&idemp_key),
            &valid_payment(),
        )
        .await;
    assert_eq!(res.status(), 202);

    let body: Value = res.json().await.unwrap();

    // 1. Validate every returned field & initial state invariants
    let payment_id = Uuid::parse_str(
        body["id"]
            .as_str()
            .expect("response id must be a UUID string"),
    )
    .expect("response id must be valid UUID");
    assert!(!payment_id.is_nil());

    assert_eq!(body["status"], "Initiated");
    assert_eq!(body["amount"], 10000);
    assert_eq!(body["currency"], "INR");
    assert_eq!(body["authorized_amount"], 0);
    assert_eq!(body["captured_amount"], 0);
    assert_eq!(body["refunded_amount"], 0);
    assert_eq!(body["metadata"], json!({ "order_id": "360" }));
    assert_eq!(body["description"], "testing payment");

    let created_at_str = body["created_at"]
        .as_str()
        .expect("created_at must be an RFC3339 string");
    let parsed_created_at =
        OffsetDateTime::parse(created_at_str, &Rfc3339).expect("created_at must parse as RFC3339");
    assert!(parsed_created_at <= OffsetDateTime::now_utc());

    // Internal DB-only fields should not leak in API response
    assert!(body.get("merchant_id").is_none());
    assert!(body.get("provider").is_none());

    // 2. Verify persisted payment row in DB
    assert_eq!(app.payment_count().await, 1);

    let (
        db_merchant_id,
        db_amount,
        db_currency,
        db_status,
        db_provider,
        db_authorized,
        db_captured,
        db_refunded,
        db_description,
        db_expires_at,
        db_created_at,
    ): (
        Uuid,
        i64,
        String,
        String,
        String,
        i64,
        i64,
        i64,
        Option<String>,
        OffsetDateTime,
        OffsetDateTime,
    ) = sqlx::query_as(
        r#"
        SELECT merchant_id, amount, currency, status::text, provider::text,
               authorized_amount, captured_amount, refunded_amount,
               description, expires_at, created_at
        FROM payments
        WHERE id = $1
        "#,
    )
    .bind(payment_id)
    .fetch_one(&app.db)
    .await
    .expect("payment row must exist in DB");

    assert_eq!(db_merchant_id, app.merchant_id);
    assert_eq!(db_amount, 10000);
    assert_eq!(db_currency, "INR");
    assert_eq!(db_status, "initiated");
    assert_eq!(db_provider, "stripe");
    assert_eq!(db_authorized, 0);
    assert_eq!(db_captured, 0);
    assert_eq!(db_refunded, 0);
    assert_eq!(db_description.as_deref(), Some("testing payment"));
    assert!(db_expires_at > db_created_at);

    // 3. Verify atomic outbox + idempotency side-effects
    let (outbox_action, outbox_status): (String, String) =
        sqlx::query_as("SELECT action, status FROM outbox WHERE payment_id = $1")
            .bind(payment_id)
            .fetch_one(&app.db)
            .await
            .expect("outbox authorize job must be enqueued");
    assert_eq!(outbox_action, "authorize");
    assert_eq!(outbox_status, "pending");

    let (idemp_resource_type, idemp_resource_id): (String, Uuid) = sqlx::query_as(
        "SELECT resource_type, resource_id FROM idempotency_keys WHERE merchant_id = $1 AND idemp_key = $2",
    )
    .bind(app.merchant_id)
    .bind(&idemp_key)
    .fetch_one(&app.db)
    .await
    .expect("idempotency key record must be persisted");
    assert_eq!(idemp_resource_type, "payment");
    assert_eq!(idemp_resource_id, payment_id);
}

#[tokio::test]
async fn create_payment_without_api_key_returns_401() {
    let app = TestApp::spawn().await;
    let idemp_key = Uuid::now_v7().to_string();

    let res = app
        .post_payment(None, Some(&idemp_key), &valid_payment())
        .await;

    assert_eq!(res.status(), 401);

    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "unauthorized_request");
    assert_eq!(body["error"]["message"], "Unauthorized request");
    assert_eq!(app.payment_count().await, 0);
}

#[tokio::test]
async fn create_payment_without_idempotency_key_returns_400() {
    let app = TestApp::spawn().await;

    let res = app
        .post_payment(Some(&app.merchant_api_key), None, &valid_payment())
        .await;

    assert_eq!(res.status(), 400);

    let body: Value = res.json().await.unwrap();
    assert_eq!(body["error"]["code"], "bad_request");
    assert_eq!(body["error"]["message"], "Idempotency header is required!");
    assert_eq!(app.payment_count().await, 0);
}

#[tokio::test]
async fn create_payment_twice_with_same_idemp_key() {
    let app = TestApp::spawn().await;
    let idemp_key = Uuid::now_v7().to_string();

    let res_1 = app
        .post_payment(
            Some(&app.merchant_api_key),
            Some(&idemp_key),
            &valid_payment(),
        )
        .await;
    assert_eq!(res_1.status(), 202);
    let body_1: Value = res_1.json().await.unwrap();

    let res_2 = app
        .post_payment(
            Some(&app.merchant_api_key),
            Some(&idemp_key),
            &valid_payment(),
        )
        .await;
    assert_eq!(res_2.status(), 202);
    let body_2: Value = res_2.json().await.unwrap();

    // Retry must return the exact same payment resource without creating duplicates
    assert_eq!(body_2["id"], body_1["id"]);
    assert_eq!(body_2["status"], body_1["status"]);
    assert_eq!(body_2["amount"], body_1["amount"]);
    assert_eq!(body_2["currency"], body_1["currency"]);
    assert_eq!(body_2["authorized_amount"], body_1["authorized_amount"]);
    assert_eq!(body_2["captured_amount"], body_1["captured_amount"]);
    assert_eq!(body_2["refunded_amount"], body_1["refunded_amount"]);
    assert_eq!(body_2["metadata"], body_1["metadata"]);
    assert_eq!(body_2["description"], body_1["description"]);
    assert_eq!(body_2["created_at"], body_1["created_at"]);
    assert_eq!(body_2, body_1);

    let payment_id = Uuid::parse_str(body_1["id"].as_str().unwrap()).unwrap();
    assert_eq!(app.payment_count().await, 1);

    let outbox_count: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE payment_id = $1")
        .bind(payment_id)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(outbox_count, 1);
}

#[tokio::test]
async fn create_payment_retry_with_different_body_rejects_mismatched_hash() {
    let app = TestApp::spawn().await;
    let idemp_key = Uuid::now_v7().to_string();

    let res_1 = app
        .post_payment(
            Some(&app.merchant_api_key),
            Some(&idemp_key),
            &valid_payment(),
        )
        .await;

    assert_eq!(res_1.status(), 202);
    let body_1: Value = res_1.json().await.unwrap();

    let mut different_payload = valid_payment();
    different_payload["amount"] = json!(25000);

    let res_2 = app
        .post_payment(
            Some(&app.merchant_api_key),
            Some(&idemp_key),
            &different_payload,
        )
        .await;

    // NOTE: error.rs currently maps CaptureError::InvalidRequestHash to 401 Unauthorized
    // (ideally 409 Conflict / 400 Bad Request for idempotency payload mismatch).
    assert_eq!(res_2.status(), 409);
    let err_body: Value = res_2.json().await.unwrap();
    assert_eq!(err_body["error"]["code"], "conflict");

    // Original payment must remain untouched and no second row created
    assert_eq!(app.payment_count().await, 1);
    let payment_id = Uuid::parse_str(body_1["id"].as_str().unwrap()).unwrap();
    let persisted_amount: i64 = sqlx::query_scalar("SELECT amount FROM payments WHERE id = $1")
        .bind(payment_id)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(persisted_amount, 10000);
}

async fn fire_concurrent(
    app: &Arc<TestApp>,
    idemp_key: &str,
    bodies: Vec<serde_json::Value>,
) -> Vec<(u16, String)> {
    let barrier = Arc::new(Barrier::new(bodies.len()));
    let handles: Vec<_> = bodies
        .into_iter()
        .map(|body| {
            let app = app.clone();
            let key = idemp_key.to_string();
            let barrier = barrier.clone();
            tokio::spawn(async move {
                barrier.wait(); // everyone starts together
                let res = app
                    .post_payment(Some(&app.merchant_api_key), Some(&key), &body)
                    .await;
                let status = res.status().as_u16();
                (status, res.text().await.unwrap())
            })
        })
        .collect();

    let mut out = Vec::new();
    for h in handles {
        out.push(h.await.unwrap());
    }
    out
}

async fn count(app: &TestApp, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(&app.db)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_same_key_same_body_creates_exactly_one_payment() {
    let app = Arc::new(TestApp::spawn().await);
    let rounds = 10; // repeat with fresh keys so a race has many chances to show up

    for round in 0..rounds {
        let key = Uuid::now_v7().to_string();
        let results = fire_concurrent(&app, &key, vec![valid_payment(); 4]).await;

        let mut ids = HashSet::new();
        for (status, body) in &results {
            assert_eq!(*status, 202, "round {round}: status {status}, body {body}");
            let json: serde_json::Value = serde_json::from_str(body).unwrap();
            ids.insert(json["id"].as_str().unwrap().to_string());
        }
        assert_eq!(
            ids.len(),
            1,
            "round {round}: different payment ids: {ids:?}"
        );
    }

    // one payment + one idempotency row + one outbox row per round, nothing extra
    assert_eq!(count(&app, "payments").await, rounds);
    assert_eq!(count(&app, "idempotency_keys").await, rounds);
    assert_eq!(count(&app, "outbox").await, rounds);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_same_key_different_bodies_only_one_wins() {
    let app = Arc::new(TestApp::spawn().await);
    let key = Uuid::now_v7().to_string();
    let bodies: Vec<_> = (1..=4)
        .map(|i| json!({ "amount": 1000 * i, "currency": "INR" }))
        .collect();

    let results = fire_concurrent(&app, &key, bodies).await;

    let winners = results.iter().filter(|(s, _)| *s == 202).count();
    assert_eq!(winners, 1, "results: {results:?}");
    for (status, body) in &results {
        if *status != 202 {
            assert!(
                (400..500).contains(status),
                "expected 4xx, got {status}: {body}"
            );
        }
    }
    assert_eq!(count(&app, "payments").await, 1);
    assert_eq!(count(&app, "idempotency_keys").await, 1);
    assert_eq!(count(&app, "outbox").await, 1);
}

// GET PAYMENT API tests
#[tokio::test]
async fn test_get_payment_for_invalid_id() {
    let app = TestApp::spawn().await;
    let idemp_key = Uuid::now_v7();
    let merchant_key = app.merchant_api_key.clone();
    let res = app
        .post_payment(
            Some(&merchant_key),
            Some(&idemp_key.to_string()),
            &valid_payment(),
        )
        .await;
    assert_eq!(res.status(), 202);
    let created: serde_json::Value = res.json().await.unwrap();
    let id = created["id"].as_str().unwrap();
    println!("payment id:{:?}", id);
    let get_payment_res = app.get_payment(Some(&merchant_key), id).await;
    assert_eq!(get_payment_res.status(), 200);
    let fetched: serde_json::Value = get_payment_res.json().await.unwrap();
    assert_eq!(fetched["amount"], 10000);
    assert_eq!(id, fetched["id"]);
    assert_eq!(fetched["currency"], "INR");
    assert_eq!(fetched["status"], created["status"]);
    assert_eq!(fetched["metadata"], created["metadata"])
}

#[tokio::test]
async fn test_payment_list() {
    let app = TestApp::spawn().await;
    for _ in 0..25 {
        let idemp_key = Uuid::now_v7().to_string();
        app.post_payment(
            Some(&app.merchant_api_key),
            Some(&idemp_key),
            &valid_payment(),
        )
        .await;
    }
    let payment_list_res = app
        .get_payment_lists(Some(&app.merchant_api_key), Some(10), None, None, None)
        .await;
    assert_eq!(payment_list_res.status(), 200);
    let result: serde_json::Value = payment_list_res.json().await.unwrap();
    let payments = result["data"].as_array().expect("expecting an array");
    let has_more = result["has_more"].as_bool().expect("expecting bool");

    assert_eq!(10, payments.len());
    assert_eq!(true, has_more);
    let next_cursor = result["next_cursor"].as_str().expect("expecting cursor");

    let paymet_list_res_2 = app
        .get_payment_lists(
            Some(&app.merchant_api_key),
            Some(15),
            Some(next_cursor),
            None,
            None,
        )
        .await;
    assert_eq!(paymet_list_res_2.status(), 200);
    let result_2: serde_json::Value = paymet_list_res_2.json().await.unwrap();
    let data = result_2["data"].as_array().expect("expecting array");

    let is_data_available = result_2["has_more"].as_bool().expect("expecting bool");
    assert_eq!(data.len(), 15);
    assert_eq!(false, is_data_available);
}
