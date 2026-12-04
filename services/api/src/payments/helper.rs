use crate::error::ApiError;

pub fn validate_amount(amount: &i64) -> Result<(), ApiError> {
    if *amount <= 0 {
        return Err(ApiError::BadRequest(
            "Amount should be greater than 0".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::payments::helper::validate_amount;
    #[test]
    fn validate_negative_amount() {
        assert!(validate_amount(&-1).is_err())
    }
}
