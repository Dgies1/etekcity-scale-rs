//! A small web dashboard: one page with the weight trend and body
//! composition, plus a JSON endpoint it reads. The readings come from the
//! JSON-lines readings file, so history survives restarts.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Map, Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::config::DashboardConfig;

const PAGE: &str = include_str!("dashboard.html");

/// The page loads nothing from other origins.
const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
                   connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; \
                   frame-ancestors 'none'";

struct AppState {
    cfg: DashboardConfig,
    readings_path: PathBuf,
}

/// Bind the listening socket now, so a bad address fails at startup, and
/// serve in the background.
pub async fn start(cfg: DashboardConfig, readings_path: PathBuf) -> Result<JoinHandle<()>> {
    let listener = TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("cannot listen on {} for the dashboard", cfg.listen))?;
    tracing::info!("Dashboard at http://{}/", listener.local_addr()?);
    let app = router(Arc::new(AppState { cfg, readings_path }));
    Ok(tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("Dashboard server stopped: {e}");
        }
    }))
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/readings", get(readings))
        .with_state(state)
}

fn with_headers(mut response: Response, content_type: &'static str) -> Response {
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    response
}

async fn index() -> Response {
    with_headers(PAGE.into_response(), "text/html; charset=utf-8")
}

async fn readings(State(state): State<Arc<AppState>>) -> Response {
    match load(&state).await {
        Ok(body) => with_headers(body.to_string().into_response(), "application/json"),
        Err(e) => {
            tracing::error!("Dashboard could not read readings: {e:#}");
            let body = json!({ "error": "could not read the readings file" }).to_string();
            with_headers(
                (StatusCode::INTERNAL_SERVER_ERROR, body).into_response(),
                "application/json",
            )
        }
    }
}

async fn load(state: &AppState) -> Result<Value> {
    let text = match tokio::fs::read_to_string(&state.readings_path).await {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(e).with_context(|| format!("cannot read {}", state.readings_path.display()));
        }
    };
    Ok(payload(&state.cfg, &text))
}

/// The JSON the page reads: settings, then every reading in the file. Lines
/// that are not JSON objects (a torn last line, say) are skipped.
fn payload(cfg: &DashboardConfig, text: &str) -> Value {
    let readings: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Map<String, Value>>(line).ok())
        .map(Value::Object)
        .collect();
    json!({
        "title": cfg.title,
        "unit": cfg.unit.map(|u| u.as_str()),
        "goal_kg": cfg.goal_kg,
        "readings": readings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use etekcity_scale::WeightUnit;

    fn cfg() -> DashboardConfig {
        DashboardConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            title: "Weight".into(),
            unit: Some(WeightUnit::Lb),
            goal_kg: Some(80.0),
        }
    }

    #[test]
    fn payload_skips_bad_lines() {
        let text = "{\"weight_kg\":80.1}\nnot json\n[1]\n\n{\"weight_kg\":79.9}\n{\"weight_k";
        let v = payload(&cfg(), text);
        assert_eq!(v["readings"].as_array().unwrap().len(), 2);
        assert_eq!(v["readings"][1]["weight_kg"], 79.9);
        assert_eq!(v["unit"], "lb");
        assert_eq!(v["goal_kg"], 80.0);
        assert_eq!(v["title"], "Weight");
    }

    #[tokio::test]
    async fn serves_page_and_readings() {
        let dir = std::env::temp_dir().join(format!("etekcity-dash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("readings.jsonl");
        std::fs::write(
            &path,
            "{\"weight_kg\":80.1,\"timestamp\":\"2026-12-30T02:48:14+00:00\"}\n",
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = router(Arc::new(AppState {
            cfg: cfg(),
            readings_path: path.clone(),
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let page = get_raw(addr, "/").await;
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains("content-type: text/html"));
        assert!(page.contains("content-security-policy"));
        assert!(page.contains("api/readings"));

        let api = get_raw(addr, "/api/readings").await;
        assert!(api.starts_with("HTTP/1.1 200"), "{api}");
        assert!(api.contains("\"weight_kg\":80.1"));

        std::fs::remove_file(&path).unwrap();
        let empty = get_raw(addr, "/api/readings").await;
        assert!(empty.contains("\"readings\":[]"), "{empty}");

        assert!(get_raw(addr, "/nope").await.starts_with("HTTP/1.1 404"));
        server.abort();
        let _ = std::fs::remove_dir(&dir);
    }

    async fn get_raw(addr: std::net::SocketAddr, path: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }
}
