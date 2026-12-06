// Adjust fields to match services/api/src/payments/dto.rs

pub fn valid_payment() -> serde_json::Value {
    serde_json::json!({
        "amount": 10000,
        "currency": "INR",
        "metadata":{
            "order_id":"360"
        },
        "description":"testing payment"
    })
}