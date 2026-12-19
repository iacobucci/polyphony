#[tokio::main]
async fn main() -> anyhow::Result<()> {
    polyphony::log::init();
    polyphony::search_provider::run_search_provider_daemon().await
}
