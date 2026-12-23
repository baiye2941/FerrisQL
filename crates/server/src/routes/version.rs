pub(crate) async fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
