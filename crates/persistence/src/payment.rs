use crate::{
    db::DbPool, state::{
        CancelPaymemt, CaptureError, CapturedPayment, New, NewPayment, PaymentListFilter, PaymentPage, PaymentRow, RefundError, RefundRow, RefundablePayment, ResourceType,
    },
};
use common::state::PaymentStatus;
use sqlx::types::Json;
use time::OffsetDateTime;
use uuid::Uuid;

pub async fn insert_payment(
    pool: &DbPool,
    new: NewPayment<'_>,
) -> Result<PaymentRow, CaptureError> {
    let payment_id = Uuid::now_v7();
    // why we are not inserting row in payment_attempts
    let mut tx = pool.begin().await?;
    let new_claim: Option<Uuid> = sqlx::query_scalar(
        r#"
        INSERT INTO idempotency_keys
            (  merchant_id , idemp_key , request_hash ,resource_id, expires_at,resource_type )
        VALUES 
            ( $1 , $2 , $3 , $4  ,now() + interval '24 hours','payment' )
        ON CONFLICT ( merchant_id , idemp_key ) DO NOTHING
        RETURNING resource_id
        "#,
    )
    .bind(new.merchant_id)
    .bind(new.idemp_key)
    .bind(new.request_hash)
    .bind(payment_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(payment_id) = new_claim else {
        let (request_hash, resource_type, resource_id, expires_at): (
            String,
            String,
            Uuid,
            OffsetDateTime,
        ) = sqlx::query_as(
            r#"
                SELECT request_hash, resource_type, resource_id, expires_at
                FROM idempotency_keys
                WHERE merchant_id = $1 AND idemp_key = $2
            "#,
        )
        .bind(new.merchant_id)
        .bind(new.idemp_key)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(CaptureError::NotFound)?;

        if request_hash != new.request_hash {
            return Err(CaptureError::InvalidRequestHash);
        }
        let current_time = OffsetDateTime::now_utc();
        // NOTE: work on this tomorrow it has bug , you have to handle carefully if idemp key expired
        if expires_at <= current_time {
            return Err(CaptureError::IdempotencyKeyExpired);
        }

        let resource_type = ResourceType::try_from(resource_type)?;

        if resource_type != ResourceType::Payment {
            return Err(CaptureError::BadRequest {
                e: "Invalid resource type".to_string(),
            });
        }

        let payment: PaymentRow = sqlx::query_as::<_, PaymentRow>(
            r#"
                SELECT
                    id, merchant_id, amount, currency, status::text AS status,
                    provider::text AS provider,
                    authorized_amount, captured_amount, refunded_amount,
                    description, metadata, expires_at, created_at, updated_at
                FROM payments
                WHERE id = $1 AND merchant_id = $2
            "#,
        )
        .bind(resource_id)
        .bind(new.merchant_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(CaptureError::NotFound)?;

        return Ok(payment);
    };

    let payment = sqlx::query_as::<_,PaymentRow>(
        r#"
            INSERT INTO payments
                ( id , amount , currency , status , merchant_id, metadata , description , expires_at )
            VALUES
                ( $1 , $2 , $3 , 'initiated' , $4 , $5 , $6 , now() + interval '30 minutes')
            RETURNING 
                id, merchant_id, amount, currency, status::text AS status,
                provider::text AS provider,
                authorized_amount, captured_amount, refunded_amount,
                description, metadata, expires_at, created_at, updated_at
        "#
    )
    .bind(payment_id)
    .bind(new.amount)
    .bind(new.currency)
    .bind(new.merchant_id)
    .bind(new.metadata.map(Json))
    .bind(new.description)
    .fetch_one(&mut *tx)
    .await?;

    sqlx::query(
        r#"
    INSERT INTO outbox (id, payment_id, action)
    VALUES ($1, $2, 'authorize')
    "#,
    )
    .bind(Uuid::now_v7())
    .bind(payment_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(payment)
}

pub async fn find_payment(
    pool: &DbPool,
    payment_id: &Uuid,
    merchant_id: &Uuid,
) -> Result<Option<PaymentRow>, sqlx::Error> {
    println!("payment id :{:?} and merchant id :{:?}",payment_id,merchant_id);
    let payment = sqlx::query_as(
        r#"
        SELECT id, merchant_id, amount, currency, status::text AS status ,
               authorized_amount, captured_amount, refunded_amount,
               description, metadata, expires_at,updated_at, created_at,provider::text AS provider
        FROM payments
        WHERE id = $1 AND merchant_id = $2
        "#,
    )
    .bind(payment_id)
    .bind(merchant_id)
    .fetch_optional(pool)
    .await?;
    Ok(payment)
}

pub async fn list_payments(
    pool: &DbPool,
    merchant_id: &Uuid,
    filter_params: &PaymentListFilter<'_>,
) -> Result<PaymentPage, sqlx::Error> {
    let mut payment_list = sqlx::query_as(
        r#"
            SELECT id, merchant_id, amount, currency, status::text AS status,
               authorized_amount, captured_amount, refunded_amount,
               description, metadata, expires_at, created_at, provider::text AS provider, updated_at
            FROM payments
            WHERE merchant_id = $1
                AND ($2::uuid        IS NULL OR id < $2)
                AND ($3::text        IS NULL OR status::text = $3)
                AND ($4::timestamptz IS NULL OR created_at >= $4)
                AND ($5::timestamptz IS NULL OR created_at < $5)
            ORDER BY id DESC
            LIMIT $6
        "#,
    )
    .bind(merchant_id)
    .bind(filter_params.cursor)
    .bind(filter_params.status)
    .bind(filter_params.created_gte)
    .bind(filter_params.created_lt)
    .bind(filter_params.limit + 1)
    .fetch_all(pool)
    .await?;

    let has_more = payment_list.len() as i64 > filter_params.limit;
    payment_list.truncate(filter_params.limit as usize);
    Ok(PaymentPage {
        rows: payment_list,
        has_more,
    })
}

pub async fn find_authorized_payment_to_capture(
    pool: &DbPool,
    payment_id: &Uuid,
    merchant_id: &Uuid,
    amount: Option<i64>,
) -> Result<PaymentRow, CaptureError> {
    let mut tx = pool.begin().await?;

    let payment = sqlx::query_as::<_, PaymentRow>(
        r#"
            SELECT id, merchant_id, amount, currency, status::text AS status,
               authorized_amount, captured_amount, refunded_amount,
               description, metadata, expires_at, created_at
            FROM payments
            WHERE id = $1 AND merchant_id = $2
        "#,
    )
    .bind(payment_id)
    .bind(merchant_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(CaptureError::NotFound)?;

    // make sure db status matching with your custom status
    if payment.status != PaymentStatus::Authorized.as_str() {
        return Err(CaptureError::InvalidStatus(payment.status));
    }
    let amount = amount.unwrap_or(payment.authorized_amount);
    if amount <= 0 || amount > payment.authorized_amount {
        return Err(CaptureError::InvalidAmount);
    }

    sqlx::query(
        r#"
            INSERT INTO outbox (id , payment_id , action )
            VALUES ($1, $2, 'capture')
        "#,
    )
    .bind(Uuid::now_v7())
    .bind(payment_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(payment)
}

// NOTE: research why we need request hash during canceling the payment
pub async fn cancel_payment(
    pool: &DbPool,
    cancel_payment_input: CancelPaymemt<'_>,
) -> Result<(), CaptureError> {
    let mut tx = pool.begin().await?;
    let claimed: Option<Uuid> = sqlx::query_scalar(
        r#"
            INSERT INTO idempotency_keys (
                merchant_id , idemp_key ,request_hash,resource_type , resource_id , expires_at 
            )
            VALUES ( $1 , $2 , $3 , 'cancel' , $4 , now() + interval '24 hours' )
            ON CONFLICT  ( merchant_id , idemp_key ) DO NOTHING
            RETURNING resource_id
        "#,
    )
    .bind(cancel_payment_input.merchant_id)
    .bind(cancel_payment_input.idemp_key)
    .bind(cancel_payment_input.request_hash)
    .bind(cancel_payment_input.payment_id)
    .fetch_optional(&mut *tx)
    .await?;

    if claimed.is_none() {
        let (request_hash, resource_type, expires_at): (String, String, OffsetDateTime) =
            sqlx::query_as(
                r#"
                SELECT request_hash, resource_type , expires_at  FROM idempotency_keys
                WHERE merchant_id = $1 AND idemp_key = $2
            "#,
            )
            .bind(cancel_payment_input.merchant_id)
            .bind(cancel_payment_input.idemp_key)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(CaptureError::NotFound)?;

        if request_hash != cancel_payment_input.request_hash {
            return Err(CaptureError::InvalidRequestHash);
        }
        let resource_type = ResourceType::try_from(resource_type)?;

        if resource_type != ResourceType::Cancel {
            return Err(CaptureError::InvalidStatus(ResourceType::to_string(
                &resource_type,
            )));
        }
        let current_time = OffsetDateTime::now_utc();

        if expires_at < current_time {
            return Err(CaptureError::IdempotencyKeyExpired);
        }
        return Ok(());
    }
    let payment_row = sqlx::query_as::<_, PaymentRow>(
        r#"
            SELECT id, merchant_id, amount, currency, status,
               authorized_amount, captured_amount, refunded_amount,
               description, metadata, expires_at, created_at
            FROM payments
            WHERE id = $1 AND merchant_id = $2
            FOR UPDATE
        "#,
    )
    .bind(cancel_payment_input.payment_id)
    .bind(cancel_payment_input.merchant_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(CaptureError::NotFound)?;

    // cross check that we are performing right action by checking only settled and authorized status
    // Is it feasible to cancel payment when status is other than  authorized and settled
    if payment_row.status != PaymentStatus::Authorized.as_str() {
        return Err(CaptureError::InvalidStatus(payment_row.status));
    }
    sqlx::query(
        r#"
            INSERT INTO outbox ( id , payment_id, action )
            VALUES ($1 , $2 , 'void' )
        "#,
    )
    .bind(Uuid::now_v7())
    .bind(payment_row.id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    Ok(())
}

// partial refund allowed
pub async fn queue_refund(new: &New<'_>, pool: &DbPool) -> Result<RefundRow, RefundError> {
    let refund_id = Uuid::now_v7();
    let amount = new.amount;

    if amount.is_none() || amount.unwrap() <= 0 {
        return Err(RefundError::InvalidAmount);
    }

    let mut tx = pool.begin().await?;
    // NOTE : i think we have to give resource_id from the input not newly generated uuid
    let claimed: Option<Uuid> = sqlx::query_scalar(
        r#"
            INSERT INTO idempotency_keys (merchant_id,idemp_key,request_hash,
            resource_type,resource_id, expires_at )
            VALUES ($1 , $2 , $3, 'refund', $4 , now() + interval '24 hours' )
            ON CONFLICT ( merchant_id , idemp_key ) DO NOTHING
            RETURNING resource_id
        "#,
    )
    .bind(new.merchant_id)
    .bind(new.idemp_key)
    .bind(new.request_hash)
    .bind(refund_id)
    .fetch_optional(&mut *tx)
    .await?;

    if claimed.is_none() {
        let (request_hash, resource_id): (String, Uuid) = sqlx::query_as(
            r#"
            SELECT  request_hash , resource_id FROM idempotency_keys
            WHERE idemp_key = $1 AND merchant_id = $2
            "#,
        )
        .bind(new.idemp_key)
        .bind(new.merchant_id)
        .fetch_one(&mut *tx)
        .await?;

        if request_hash != new.request_hash {
            return Err(RefundError::InvalidRequestHash);
        }
        let existing = sqlx::query_as::<_, RefundRow>(
            r#"
                SELECT id , payment_id, amount, status::TEXT AS status, reason, created_at
                FROM refunds
                WHERE id  = $1
            "#,
        )
        .bind(resource_id)
        .fetch_one(&mut *tx)
        .await?;
        return Ok(existing);
    }

    let payment = sqlx::query_as::<_, RefundablePayment>(
        r#"
            SELECT id , status::TEXT AS status , captured_amount, refunded_amount
            FROM payments
            WHERE id = $1 AND merchant_id = $2
            FOR UPDATE
        "#,
    )
    .bind(new.payment_id)
    .bind(new.merchant_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(RefundError::NotFound)?;

    let refundable = [
        PaymentStatus::Settled.as_str(),
        PaymentStatus::Captured.as_str(),
    ];

    if !refundable.contains(&payment.status.as_str()) {
        return Err(RefundError::NotRefundable(payment.status.to_string()));
    }
    let in_flight: i64 = sqlx::query_scalar(
        r#"
            SELECT COALESCE (SUM(amount),0)
            FROM refunds
            WHERE payment_id = $1 AND status = 'pending'
        "#,
    )
    .bind(payment.id)
    .fetch_one(&mut *tx)
    .await?;

    let available = payment
        .captured_amount
        .checked_sub(payment.refunded_amount)
        .and_then(|v| v.checked_sub(in_flight))
        .ok_or_else(|| RefundError::Database(sqlx::Error::Protocol("amount overflow".into())))?;

    if available <= 0 {
        return Err(RefundError::NothingToRefund);
    }
    let amount = amount.unwrap_or(available);
    if amount > available {
        return Err(RefundError::ExceedsRefundable {
            requested: amount,
            available: available,
        });
    }
    let refund = sqlx::query_as::<_, RefundRow>(
        r#"
            INSERT INTO refunds (id , payment_id, merchant_id, amount ,reason)
            VALUES ($1 , $2 , $3 , $4, $5 )
            RETURNING id, payment_id, amount, status::TEXT AS status, reason, created_at
        "#,
    )
    .bind(refund_id)
    .bind(payment.id)
    .bind(new.merchant_id)
    .bind(new.amount)
    .bind(new.reason)
    .fetch_one(&mut *tx)
    .await?;

    let queue =  sqlx::query(
        r#"
            INSERT INTO outbox ( id , payment_id, refund_id , status::TEXT AS status, amount , action )
            VALUES ( $1, $2 , $3 , 'pending' , $4 , 'refund' )
        "#
    )
    .bind(refund_id)
    .bind(payment.id)
    .bind(refund.id)
    .bind(refund.amount)
    .execute(&mut *tx)
    .await;
    match queue {
        Ok(_) => {}
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            return Err(RefundError::AlreadyInProgress);
        }
        Err(e) => return Err(e.into()),
    }
    tx.commit().await?;
    Ok(refund)
}

// get captured payment
pub async fn captured_payment(input_data:&CapturedPayment,pool:&DbPool)-> Result<PaymentRow,CaptureError>{
    let mut tx = pool.begin().await?;
    let authorized_payment = sqlx::query_as::<_,PaymentRow>(
        r#"
            SELECT id, merchant_id, amount, currency, status::text AS status,
               authorized_amount, captured_amount, refunded_amount,
               description, metadata, expires_at, created_at
            FROM payments
            WHERE id = $1 AND merchant_id = $2 AND status = 'authorized'
        "#
    )
    .bind(&input_data.payment_id)
    .bind(&input_data.merchant_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(CaptureError::NotFound)?;

    tx.commit().await?;
    Ok(authorized_payment)
}