use crate::config::paths::Paths;
use goose_providers::canonical::{fetch_remote_catalog, load_cached_catalog};
use std::path::PathBuf;
use tokio::task::JoinHandle;

const CATALOG_URL: &str = "https://models.dev/api.json";
const DISABLE_FETCH_ENV: &str = "GOOSE_DISABLE_MODEL_CATALOG_FETCH";

fn cache_dir() -> PathBuf {
    Paths::in_data_dir("model_catalog")
}

pub fn initialize() {
    let cache_dir = cache_dir();
    if let Err(error) = load_cached_catalog(&cache_dir) {
        tracing::warn!(%error, "ignoring invalid cached model catalog");
    }

    spawn_refresh(CATALOG_URL, cache_dir);
}

/// Returns `None`, and makes no connection, when the fetch is disabled.
fn spawn_refresh(url: &'static str, cache_dir: PathBuf) -> Option<JoinHandle<()>> {
    if std::env::var_os(DISABLE_FETCH_ENV).is_some() {
        return None;
    }

    Some(tokio::spawn(async move {
        if let Err(error) = refresh(url, cache_dir).await {
            tracing::warn!(%error, "failed to refresh remote model catalog");
        }
    }))
}

async fn refresh(url: &str, cache_dir: PathBuf) -> anyhow::Result<()> {
    let Some(catalog) = fetch_remote_catalog(url, &cache_dir).await? else {
        return Ok(());
    };
    // Parsing the catalog is slow enough to stall the runtime's timers. Only
    // this step goes to the blocking pool, so shutting the runtime down still
    // cancels the download instead of waiting for it.
    tokio::task::spawn_blocking(move || catalog.install(&cache_dir)).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // 304 leaves the process-wide registry as it is for the other tests.
    async fn requests_made(disable: Option<&str>) -> usize {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(304))
            .mount(&server)
            .await;
        let cache = tempfile::tempdir().unwrap();
        let url: &'static str = Box::leak(server.uri().into_boxed_str());

        let handle = {
            let _guard = env_lock::lock_env([(DISABLE_FETCH_ENV, disable)]);
            spawn_refresh(url, cache.path().to_path_buf())
        };
        if let Some(handle) = handle {
            handle.await.unwrap();
        }
        server.received_requests().await.unwrap().len()
    }

    #[tokio::test]
    async fn fetches_unless_disabled() {
        assert_eq!(requests_made(None).await, 1);
    }

    #[tokio::test]
    async fn any_value_disables_the_fetch() {
        for value in ["1", "true", "0"] {
            assert_eq!(requests_made(Some(value)).await, 0, "{value}");
        }
    }
}
