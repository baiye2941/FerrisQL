use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use ferrisql_server::app;
use tower::ServiceExt;

#[tokio::test]
async fn version_returns_package_version() -> Result<(), Box<dyn std::error::Error>> {
    let req = Request::get("/version").body(Body::empty())?;
    let res = app().oneshot(req).await?;
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = to_bytes(res.into_body(), 1024).await?;
    assert_eq!(bytes.as_ref(), env!("CARGO_PKG_VERSION").as_bytes());
    Ok(())
}
