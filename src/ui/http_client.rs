use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use gpui::http_client::{HttpClient, HttpResponse};
use http::StatusCode;

const USER_AGENT: &str = "Muzeeka/0.1.0";
const MAX_BODY: u64 = 8 * 1024 * 1024;

/// Blocking ureq GET used by GPUI when a page image has an http URL.
pub struct UreqHttpClient;

impl HttpClient for UreqHttpClient {
    fn get(
        &self,
        url: &str,
        follow_redirects: bool,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<HttpResponse>> + Send + 'static>> {
        let url = url.to_string();
        Box::pin(async move { fetch(&url, follow_redirects) })
    }
}

fn fetch(url: &str, follow_redirects: bool) -> anyhow::Result<HttpResponse> {
    let redirects = if follow_redirects { 10 } else { 0 };
    let config = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(USER_AGENT)
        .max_redirects(redirects)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent.get(url).call()?;
    let code = response.status().as_u16();
    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_vec()?;
    Ok(HttpResponse { status, body })
}
