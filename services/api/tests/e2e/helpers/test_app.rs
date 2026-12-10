use api::{error::ApiError, router::create_router, state::AppState};
use persistence::db::connect_db;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, PgPool};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::net::TcpListener;
use uuid::Uuid;

pub struct TestApp {
    pub base_url: String,
    pub db: PgPool,
    pub client: reqwest::Client,
    pub merchant_id: Uuid,
    pub merchant_api_key: String,
}

impl TestApp {
    pub async fn spawn() -> Self {
        crate::helpers::init_tracing();
        dotenv::dotenv().ok();
        let base = std::env::var("TEST_DB_BASE_URL").expect(
            "TEST_DB_BASE_URL must be set in .env, e.g. postgres://user:pass@localhost:5432",
        );
        let db_name = format!("test_{}", Uuid::new_v4().simple());

        // 1. brand-new database for this test
        let mut admin = PgConnection::connect(&format!("{base}/postgres"))
            .await
            .unwrap();

        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"CREATE DATABASE "{db_name}""#
        )))
        .execute(&mut admin)
        .await
        .unwrap();

        // 2. connect and run your real migrations
        let db = connect_db(&format!("{base}/{db_name}")).await.unwrap();
        sqlx::migrate!("../../crates/persistence/migrations")
            .run(&db)
            .await
            .unwrap();

        // 3. serve the real router on a random free port
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let merchant_id = Uuid::now_v7();
        let merchant_api_key = format!("test_key_{}", Uuid::new_v4().simple());
        let key_hash = hex::encode(Sha256::digest(merchant_api_key.as_bytes()));

        // only if api_keys.merchant_id has a foreign key to a merchants table:
        sqlx::query("INSERT INTO merchants (id, name) VALUES ($1, 'Test Merchant')")
            .bind(merchant_id)
            .execute(&db)
            .await
            .unwrap();

        sqlx::query(
            "INSERT INTO api_keys (id,merchant_id, key_hash,key_prefix) VALUES ($1, $2,$3,$4)",
        )
        .bind(Uuid::now_v7())
        .bind(merchant_id)
        .bind(&key_hash)
        .bind(&merchant_api_key[..8])
        .execute(&db)
        .await
        .unwrap();

        let app = create_router(AppState::new(db.clone()));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            db,
            client: reqwest::Client::new(),
            merchant_id,
            merchant_api_key: merchant_api_key,
        }
    }

    pub async fn post_payment(
        &self,
        api_key: Option<&str>,
        idemp_key: Option<&str>,
        body: &serde_json::Value,
    ) -> reqwest::Response {
        let mut req = self
            .client
            .post(format!("{}/api/v1/payments", self.base_url))
            .json(body);
        if let Some(key) = api_key {
            req = req.bearer_auth(key);
        }
        if let Some(k) = idemp_key {
            req = req.header("Idempotency-Key", k);
        }

        req.send().await.unwrap()
    }
    pub async fn get_payment(&self, api_key: Option<&str>, id: &str) -> reqwest::Response {
        let mut req = self
            .client
            .get(format!("{}/api/v1/payments/{}", self.base_url, id));
        if let Some(key) = api_key {
            req = req.bearer_auth(key)
        }
        req.send().await.unwrap()
    }
    pub async fn get_payment_lists(
        &self,
        api_key: Option<&str>,
        limit: Option<i64>,
        cursor: Option<&str>,
        created_gte: Option<OffsetDateTime>,
        created_lt: Option<OffsetDateTime>,
    )-> reqwest::Response {
        let mut params:Vec<(&str,String)> = Vec::new();
        if let Some(limit) = limit {
            params.push(("limit",limit.to_string()));
        }
        if let Some(c) = cursor {
            params.push(("cursor",c.to_string()));
        }
        if let Some(g) = created_gte {
            params.push(("created_gte",g.format(&Rfc3339).unwrap()));
        }
        if let Some(l) = created_lt {
            params.push(("created_lt",l.format(&Rfc3339).unwrap()));
        }
        let mut req: reqwest::RequestBuilder = self.client.get(format!(
            "{}/api/v1/payments",
            self.base_url
        ))
        .query(&params);

        if let Some(key) = api_key {
            req = req.bearer_auth(key)
        }
        req.send().await.unwrap()
    }

    pub async fn payment_count(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM payments")
            .fetch_one(&self.db)
            .await
            .unwrap()
    }
}
