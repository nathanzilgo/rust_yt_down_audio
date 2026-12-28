use std::net::SocketAddr;
use std::sync::{Arc, LazyLock};

use axum::{
    extract::ConnectInfo,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Router,
};
use tower_http::cors::CorsLayer;

use yt_down::{api, ratelimit};

static LIMITER: LazyLock<Arc<ratelimit::RateLimiter>> =
    LazyLock::new(|| Arc::new(ratelimit::RateLimiter::from_env()));

async fn index() -> Html<&'static str> {
    Html(include_str!("../../static/index.html"))
}

async fn health() -> &'static str {
    "ok"
}

/// Unauthenticated endpoint kept for the bundled browser UI. Rate limited per client
/// IP because it spends the server's YouTube cookies; `/api/v1` is gated by API key.
async fn download(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    payload: Result<axum::extract::Json<api::UrlRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Err(wait) = LIMITER.check(ratelimit::client_ip(&headers, peer)) {
        let secs = wait.as_secs().max(1);
        let mut res = api::ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!(
                "Limit of {} downloads per hour reached. Try again in {} min.",
                LIMITER.limit(),
                secs.div_ceil(60)
            ),
        )
        .into_response();
        if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
            res.headers_mut().insert(header::RETRY_AFTER, v);
        }
        return res;
    }
    api::download(payload).await.into_response()
}

#[tokio::main]
async fn main() {
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".to_string());
    let addr = format!("0.0.0.0:{}", port);

    println!("🎵 yt_down web server starting on http://{}", addr);
    if api::api_key_is_configured() {
        println!("🔐 /api/v1 requires an API key");
    } else {
        println!("⚠️  API_KEY is not set — /api/v1 is open to anyone who can reach this server");
    }

    match LIMITER.limit() {
        0 => println!("⚠️  RATE_LIMIT_PER_HOUR=0 — public /download is unlimited"),
        n => println!("⏱️  Public /download limited to {} per hour per IP", n),
    }

    let app = Router::new()
        .route("/", get(index))
        .route("/health", get(health))
        .route("/download", post(download))
        .nest("/api/v1", api::router())
        .layer(CorsLayer::permissive());

    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .unwrap();
}
