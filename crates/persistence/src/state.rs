use std::collections::HashMap;

use sqlx::types::Json;
use time::OffsetDateTime;
use uuid::Uuid;

pub struct NewPayment<'a> {
    pub merchant_id: Uuid,
    pub idemp_key: &'a str,
    pub amount: i64,
    pub metadata: Option<&'a HashMap<String, String>>,
    pub description: Option<&'a str>,
    pub currency: &'a str,
    pub request_hash: &'a str,
}
#[derive(Debug, sqlx::FromRow)]
pub struct PaymentRow {
    pub id: Uuid,
    pub amount: i64,
    pub currency: String,
    pub status: String,
    pub merchant_id: Uuid,
    pub metadata: Option<Json<HashMap<String, String>>>,
    pub description: Option<String>,
    pub provider: String,
    pub authorized_amount: i64,
    pub captured_amount: i64,
    pub refunded_amount: i64,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("payment not found!")]
    NotFound,
    #[error("payment is {0}; only authorized payment can be captured!")]
    InvalidStatus(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("Invalid amount!")]
    InvalidAmount,
    #[error("request hash not matched!")]
    InvalidRequestHash,
    #[error("Idempotency key expired!")]
    IdempotencyKeyExpired,
    #[error("Bad Request {e}")]
    BadRequest { e:String},
}
#[derive(Debug, thiserror::Error)]
pub enum RefundError {
    #[error("Payment not found!")]
    NotFound,
    #[error("payment is {0}; only captured amount can be refundable!")]
    NotRefundable(String),
    #[error("request hash not matched!")]
    InvalidRequestHash,
    #[error("already refunded!")]
    AlreadyRefunded,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("Already in Progress!")]
    AlreadyInProgress,
    #[error("Invalid amount!")]
    InvalidAmount,
    #[error("Zero amount left in your account!")]
    NothingToRefund,
    #[error("refund of {requested} exceeds the refundable balance of {available}")]
    ExceedsRefundable { requested: i64, available: i64 },
}

pub struct New<'a> {
    pub payment_id: Uuid,
    pub reason: Option<&'a str>,
    pub merchant_id: Uuid,
    pub idemp_key: &'a str,
    pub amount: Option<i64>,
    pub request_hash: &'a str,
}

#[derive(Debug, sqlx::FromRow)]
pub struct RefundRow {
    pub id: Uuid,
    pub payment_id: Uuid,
    pub amount: i64,
    pub status: String,
    pub reason: Option<String>,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, sqlx::FromRow)]
pub struct RefundablePayment {
    pub id: Uuid,
    pub status: String,
    pub captured_amount: i64,
    pub refunded_amount: i64,
}
/// Filters for one page. Every field except `limit` is optional:
/// `None` means "don't filter on this".
pub struct PaymentListFilter<'a> {
    pub cursor: Option<Uuid>,
    pub limit: i64,
    pub status: Option<&'a str>,
    pub created_gte: Option<OffsetDateTime>,
    pub created_lt: Option<OffsetDateTime>,
}

pub struct PaymentPage {
    pub rows: Vec<PaymentRow>,
    pub has_more: bool,
}

pub struct CancelPaymemt<'a> {
    pub payment_id: Uuid,
    pub request_hash: &'a str,
    pub idemp_key: &'a str,
    pub merchant_id: Uuid,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResourceType {
    Payment,
    Refund,
    Cancel,
}

#[derive(Debug, sqlx::FromRow)]
pub struct CapturedPayment {
    pub merchant_id:Uuid,
    pub payment_id:Uuid
}

impl TryFrom<String> for ResourceType {
    type Error = CaptureError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "payment" => Ok(ResourceType::Payment),
            "refund" => Ok(ResourceType::Refund),
            "cancel" => Ok(ResourceType::Cancel),
            other => Err(CaptureError::InvalidStatus(other.to_string())),
        }
    }
}

impl ResourceType {
    pub fn to_string(&self) -> String {
        match self {
            Self::Cancel => "cancel".to_string(),
            Self::Payment => "payment".to_string(),
            Self::Refund => "refund".to_string(),
        }
    }
}
