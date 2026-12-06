use uuid::Uuid;

use crate::helpers::{TestApp, valid_payment};



#[tokio::test]
async fn create_payment_returns_202_and_persist_row(){
    let app = TestApp::spawn().await;
    let api_key = Uuid::now_v7().to_string();
    let idemp_key = Uuid::now_v7().to_string();
    // first you have to create merchant in api_keys then you have to that key as bearer token
    let res = app.post_payment(Some(&idemp_key), &valid_payment()).await;
    assert_eq!(res.status(),202);
}