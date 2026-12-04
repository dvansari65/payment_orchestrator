use common::state::Currency;

use crate::error::ApiError;

const INR_MAX_AMOUNT: i32 = 5_00_000;
const USD_MAX_AMOUNT: i32 = 999_999_999;

pub fn validate_amount(amount: &i32, currency: &Currency) -> Result<(), ApiError> {
    if *amount <= 0 {
        return Err(ApiError::BadRequest(
            "Amount should be greater than 0".to_string(),
        ));
    }
    // remainder : database must not save the amounts in floating numbers
    match currency {
        Currency::INR => {
            if *amount > INR_MAX_AMOUNT {
                return Err(ApiError::BadRequest("Amount limit reached!".to_string()));
            }
        }
        Currency::USD => {
            if *amount > USD_MAX_AMOUNT {
                return Err(ApiError::BadRequest("Amount limit reached !".to_string()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::test;

use crate::payments::helper::validate_amount;
    #[test]
    async fn validate_negative_amount() {
        assert!(validate_amount(&-1,&common::state::Currency::INR).is_err())
    }
    #[test]
    async fn validate_inr_max_amount(){
        assert!(validate_amount(&500001, &common::state::Currency::INR).is_err())
    }
    #[test]
    async fn validate_usd_max_amount(){
        assert!(validate_amount(&1000000000, &common::state::Currency::USD).is_err())
    }
}
