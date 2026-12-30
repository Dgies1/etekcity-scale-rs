//! A small web dashboard: one page with the weight trend and body
//! composition, a JSON endpoint it reads, and one to mark a reading as the
//! user's or not. The readings come from the JSON-lines readings file, so
//! history survives restarts.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::config::DashboardConfig;
use crate::history::{self, Overrides};

const PAGE: &str = include_str!("dashboard.html");

/// The page loads nothing from other origins.
const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
                   connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; \
                   frame-ancestors 'none'";

struct AppState {
    cfg: DashboardConfig,
    readings_path: PathBuf,
    overrides_path: PathBuf,
    /// Serializes read-modify-write of the overrides file.
    overrides_lock: Mutex<()>,
}

impl AppState {
    fn new(cfg: DashboardConfig, readings_path: PathBuf) -> Self {
        Self {
            cfg,
            overrides_path: history::overrides_path(&readings_path),
            readings_path,
            overrides_lock: Mutex::new(()),
        }
    }
}

/// Bind the listening socket now, so a bad address fails at startup, and
/// serve in the background.
pub async fn start(cfg: DashboardConfig, readings_path: PathBuf) -> Result<JoinHandle<()>> {
    let listener = TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("cannot listen on {} for the dashboard", cfg.listen))?;
    tracing::info!("Dashboard at http://{}/", listener.local_addr()?);
    let app = router(Arc::new(AppState::new(cfg, readings_path)));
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
        .route("/api/counted", post(set_counted))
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
    let overrides = history::load_overrides(&state.overrides_path).await?;
    Ok(payload(&state.cfg, &text, &overrides))
}

/// The JSON the page reads: settings, then every reading in the file, each
/// with its final `counted` value.
fn payload(cfg: &DashboardConfig, text: &str, overrides: &Overrides) -> Value {
    let mut readings = history::parse_readings(text);
    history::apply_overrides(&mut readings, overrides);
    let readings: Vec<Value> = readings.into_iter().map(Value::Object).collect();
    json!({
        "title": cfg.title,
        "unit": cfg.unit.map(|u| u.as_str()),
        "goal_kg": cfg.goal_kg,
        "readings": readings,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetCounted {
    timestamp: String,
    counted: bool,
}

fn json_error(status: StatusCode, message: &str) -> Response {
    with_headers(
        (status, json!({ "error": message }).to_string()).into_response(),
        "application/json",
    )
}

/// Mark one reading as the user's or not. Only same-origin JSON requests are
/// accepted, so another web page open in the browser cannot change readings.
async fn set_counted(State(state): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
        });
    if !is_json {
        return json_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "expected application/json");
    }
    if !same_origin(&headers) {
        return json_error(StatusCode::FORBIDDEN, "cross-origin request");
    }
    let Ok(req) = serde_json::from_slice::<SetCounted>(&body) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "expected {\"timestamp\": ..., \"counted\": true|false}",
        );
    };
    match update_counted(&state, req).await {
        Ok(true) => with_headers(
            json!({ "ok": true }).to_string().into_response(),
            "application/json",
        ),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "no reading with that timestamp"),
        Err(e) => {
            tracing::error!("Dashboard could not save the change: {e:#}");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "could not save the change")
        }
    }
}

/// True unless the browser says the request came from another origin.
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
        .and_then(|v| v.to_str().ok());
    let origin_host = origin.split_once("://").map(|(_, rest)| rest);
    matches!((origin_host, host), (Some(o), Some(h)) if o.eq_ignore_ascii_case(h))
}

async fn update_counted(state: &AppState, req: SetCounted) -> Result<bool> {
    let _guard = state.overrides_lock.lock().await;
    let readings = history::load_readings(&state.readings_path).await?;
    let Some(reading) = readings
        .iter()
        .find(|r| r.get("timestamp").and_then(Value::as_str) == Some(req.timestamp.as_str()))
    else {
        return Ok(false);
    };
    let mut overrides = history::load_overrides(&state.overrides_path).await?;
    // Store only what differs from the filter's own decision.
    let stored = reading.get("counted").and_then(Value::as_bool).unwrap_or(true);
    if req.counted == stored {
        overrides.remove(&req.timestamp);
    } else {
        overrides.insert(req.timestamp.clone(), req.counted);
    }
    history::save_overrides(&state.overrides_path, &overrides).await?;
    tracing::info!(
        "Reading at {} marked as {}",
        req.timestamp,
        if req.counted {
            "the user's"
        } else {
            "someone else's"
        }
    );
    Ok(true)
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
        let v = payload(&cfg(), text, &Overrides::new());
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
        let app = router(Arc::new(AppState::new(cfg(), path.clone())));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let page = get_raw(addr, "/").await;
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains("content-type: text/html"));
        assert!(page.contains("content-security-policy"));
        assert!(page.contains("api/readings"));

        let api = get_raw(addr, "/api/readings").await;
        assert!(api.starts_with("HTTP/1.1 200"), "{api}");
        assert!(api.contains("\"weight_kg\":80.1"));

        // Marking a reading: same-origin JSON only, and only real timestamps.
        let ts = "2026-12-30T02:48:14+00:00";
        let body = format!("{{\"timestamp\":\"{ts}\",\"counted\":false}}");
        let ok = post_raw(addr, "/api/counted", "application/json", None, &body).await;
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(get_raw(addr, "/api/readings").await.contains("\"counted\":false"));
        let overrides = history::overrides_path(&path);
        assert!(std::fs::read_to_string(&overrides).unwrap().contains(ts));
        let form = post_raw(addr, "/api/counted", "text/plain", None, &body).await;
        assert!(form.starts_with("HTTP/1.1 415"), "{form}");
        let cross = post_raw(
            addr,
            "/api/counted",
            "application/json",
            Some("https://evil.example"),
            &body,
        )
        .await;
        assert!(cross.starts_with("HTTP/1.1 403"), "{cross}");
        let same = post_raw(addr, "/api/counted", "application/json", Some("http://x"), &body).await;
        assert!(same.starts_with("HTTP/1.1 200"), "{same}");
        let missing = body.replace("02:48:14", "02:48:15");
        assert!(
            post_raw(addr, "/api/counted", "application/json", None, &missing)
                .await
                .starts_with("HTTP/1.1 404")
        );
        // Back to the filter's own decision: the override goes away.
        let back = body.replace("false", "true");
        assert!(
            post_raw(addr, "/api/counted", "application/json", None, &back)
                .await
                .starts_with("HTTP/1.1 200")
        );
        assert!(!std::fs::read_to_string(&overrides).unwrap().contains(ts));
        std::fs::remove_file(&overrides).unwrap();

        std::fs::remove_file(&path).unwrap();
        let empty = get_raw(addr, "/api/readings").await;
        assert!(empty.contains("\"readings\":[]"), "{empty}");

        assert!(get_raw(addr, "/nope").await.starts_with("HTTP/1.1 404"));
        server.abort();
        let _ = std::fs::remove_dir(&dir);
    }

    async fn post_raw(
        addr: std::net::SocketAddr,
        path: &str,
        content_type: &str,
        origin: Option<&str>,
        body: &str,
    ) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let origin = origin.map_or(String::new(), |o| format!("Origin: {o}\r\n"));
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: x\r\n{origin}Content-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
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
