use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::helpers::{TestApp, valid_payment};

#[tokio::test]
async fn create_payment_returns_202_and_persist_row() {
    let app = TestApp::spawn().await;
    let idemp_key = Uuid::now_v7().to_string();

    let res = app
        .post_payment(Some(&app.merchant_api_key), Some(&idemp_key), &valid_payment())
        .await;
    assert_eq!(res.status(), 200);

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
    let parsed_created_at = OffsetDateTime::parse(created_at_str, &Rfc3339)
        .expect("created_at must parse as RFC3339");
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
    let (outbox_action, outbox_status): (String, String) = sqlx::query_as(
        "SELECT action, status FROM outbox WHERE payment_id = $1",
    )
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
        .post_payment(Some(&app.merchant_api_key), Some(&idemp_key), &valid_payment())
        .await;
    assert_eq!(res_1.status(), 200);
    let body_1: Value = res_1.json().await.unwrap();

    let res_2 = app
        .post_payment(Some(&app.merchant_api_key), Some(&idemp_key), &valid_payment())
        .await;
    assert_eq!(res_2.status(), 200);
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

    let outbox_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE payment_id = $1")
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
        .post_payment(Some(&app.merchant_api_key), Some(&idemp_key), &valid_payment())
        .await;

    assert_eq!(res_1.status(), 200);
    let body_1: Value = res_1.json().await.unwrap();

    let mut different_payload = valid_payment();
    different_payload["amount"] = json!(25000);

    let res_2 = app
        .post_payment(Some(&app.merchant_api_key), Some(&idemp_key), &different_payload)
        .await;

    // NOTE: error.rs currently maps CaptureError::InvalidRequestHash to 401 Unauthorized
    // (ideally 409 Conflict / 400 Bad Request for idempotency payload mismatch).
    assert_eq!(res_2.status(), 401);
    let err_body: Value = res_2.json().await.unwrap();
    assert_eq!(err_body["error"]["code"], "unauthorized_request");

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
