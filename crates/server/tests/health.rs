use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use ferrisql_server::app;
use tower::ServiceExt;

#[tokio::test]
async fn live_returns_ok() -> Result<(), Box<dyn std::error::Error>> {
    let req = Request::get("/health/live").body(Body::empty())?;

    let res = app().oneshot(req).await?;
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = to_bytes(res.into_body(), 1024).await?;
    assert_eq!(bytes.as_ref(), b"ok");
    Ok(())
}

#[tokio::test]
async fn live_rejects_post() -> Result<(), Box<dyn std::error::Error>> {
    let req = Request::post("/health/live").body(Body::empty())?;

    let res = app().oneshot(req).await?;
    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    Ok(())
}

#[tokio::test]
async fn unknown_route_returns_not_found() -> Result<(), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .uri("/health/unknown")
        .body(Body::empty())?;
    let res = app().oneshot(req).await?;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    Ok(())
}
