//! `spatial-control`: the control room's local server (spec 04 *Protocols*).
//! Binds 127.0.0.1:7862. The page at `/` (files from `page/`, the studio's
//! UI kit at `/sa3/ui/`, both read per request: no build step, no restart
//! for a page edit). `GET/PATCH /api/state`, `POST /api/cmd/<name>`,
//! `GET /api/devices`, `GET /api/bluetooth`, `GET /api/files?dir=`, `GET /api/scenes`,
//! `GET /api/overview?n=`, and `/ws` (the same patches and commands in,
//! `state` + `telemetry` out). A request whose `Host` isn't
//! this server, and any mutating call or WebSocket from a foreign `Origin`,
//! is refused: otherwise any web page open in the browser could drive the
//! speakers.

mod app;
mod bt;

use app::{App, Paths};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use spatial_engine::{Command, Engine};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::broadcast;

type Shared = Arc<App>;

fn reply(r: Result<Value, app::Fail>) -> Response {
    match r {
        Ok(v) => Json(v).into_response(),
        Err((code, msg)) => (
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
            Json(json!({"error": msg})),
        )
            .into_response(),
    }
}

async fn get_state(State(app): State<Shared>) -> Response {
    Json(app.doc()).into_response()
}

/// The body as JSON, whatever its content type (curl's `-d` sends a form
/// type). Cross-site requests are stopped by the Origin guard, not by this.
fn body_json(body: &Bytes) -> Result<Value, app::Fail> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| (400, format!("body is not JSON: {e}")))
}

async fn blocking(f: impl FnOnce() -> Result<Value, app::Fail> + Send + 'static) -> Response {
    reply(
        tokio::task::spawn_blocking(f)
            .await
            .unwrap_or_else(|e| Err((500, e.to_string()))),
    )
}

async fn patch_state(State(app): State<Shared>, body: Bytes) -> Response {
    match body_json(&body) {
        Ok(patch) => blocking(move || app.patch(&patch, "http")).await,
        Err(e) => reply(Err(e)),
    }
}

async fn cmd(State(app): State<Shared>, Path(name): Path<String>, body: Bytes) -> Response {
    match body_json(&body) {
        Ok(args) => blocking(move || app.command(&name, &args, "http")).await,
        Err(e) => reply(Err(e)),
    }
}

/// `curl …/cmd/pause` without `-X POST` or `-d` is a GET: say so instead of
/// an empty 405 that reads as "ignored". Commands never run on GET (a
/// foreign page could fire one with an `<img>`).
async fn cmd_get(Path(name): Path<String>) -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(
            json!({"error": format!("{name}: commands are POST (curl -X POST …/api/cmd/{name})")}),
        ),
    )
        .into_response()
}

async fn devices() -> Response {
    Json(
        tokio::task::spawn_blocking(Engine::devices)
            .await
            .unwrap_or_default(),
    )
    .into_response()
}

/// Paired Bluetooth audio devices, connected or not, with any connect state.
async fn bluetooth(State(app): State<Shared>) -> Response {
    Json(
        tokio::task::spawn_blocking(move || app.bt.list_json())
            .await
            .unwrap_or_default(),
    )
    .into_response()
}

async fn files(State(app): State<Shared>, Query(q): Query<HashMap<String, String>>) -> Response {
    reply(app.files(q.get("dir").map(String::as_str)))
}

async fn telemetry(State(app): State<Shared>) -> Response {
    Json(
        app.telemetry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
    )
    .into_response()
}

async fn scenes(State(app): State<Shared>) -> Response {
    Json(app.scenes()).into_response()
}

async fn overview(State(app): State<Shared>, Query(q): Query<HashMap<String, String>>) -> Response {
    let n = q.get("n").and_then(|n| n.parse().ok()).unwrap_or(800);
    blocking(move || {
        app.engine
            .command(Command::Overview(n))
            .map_err(|e| (500, e))
    })
    .await
}

/// A file under `root`, read now (edits show on reload). Never outside it.
fn serve(root: &std::path::Path, rel: &str) -> Response {
    let found = root.canonicalize().ok().and_then(|r| {
        let p = r.join(rel).canonicalize().ok()?;
        (p.starts_with(&r) && p.is_file()).then_some(p)
    });
    let Some(p) = found else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let ct = match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "png" => "image/png",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };
    match std::fs::read(&p) {
        Ok(b) => (
            [
                (header::CONTENT_TYPE, ct),
                (header::CACHE_CONTROL, "no-store"),
            ],
            b,
        )
            .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn index(State(app): State<Shared>) -> Response {
    serve(&app.paths.page, "index.html")
}

async fn page_file(State(app): State<Shared>, Path(p): Path<String>) -> Response {
    serve(&app.paths.page, &p)
}

async fn kit_file(State(app): State<Shared>, Path(p): Path<String>) -> Response {
    serve(&app.paths.kit, &p)
}

async fn ws(State(app): State<Shared>, up: WebSocketUpgrade) -> Response {
    up.max_message_size(1 << 20)
        .on_upgrade(move |socket| client(app, socket))
}

static NEXT_CLIENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// One WebSocket client: the full document first, then every broadcast;
/// inbound `{"op":"patch","doc":…}` and `{"op":"cmd","name":…,"args":…}`
/// are answered with a `reply` frame (echoing `id` when given).
async fn client(app: Shared, mut socket: WebSocket) {
    let by = format!(
        "ws:{}",
        NEXT_CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let mut rx = app.tx.subscribe();
    let hello = json!({"channel": "state", "doc": app.doc()}).to_string();
    if socket.send(Message::Text(hello.into())).await.is_err()
        || socket
            .send(Message::Text(app.latest_telemetry().into()))
            .await
            .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Ok(text) => if socket.send(Message::Text(text.into())).await.is_err() { return },
                // Telemetry frames are diffs: after a gap, resend the whole.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if socket.send(Message::Text(app.latest_telemetry().into())).await.is_err() { return }
                }
                Err(_) => return,
            },
            inp = socket.recv() => {
                let Some(Ok(msg)) = inp else { return };
                let Message::Text(text) = msg else { continue };
                let (app2, by2) = (app.clone(), by.clone());
                let res = tokio::task::spawn_blocking(move || handle_ws(&app2, &text, &by2)).await;
                let frame = res.unwrap_or_else(|e| json!({"channel": "reply", "ok": false, "error": e.to_string()}));
                if socket.send(Message::Text(frame.to_string().into())).await.is_err() { return }
            }
        }
    }
}

fn handle_ws(app: &App, text: &str, by: &str) -> Value {
    let msg: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let res = match msg["op"].as_str() {
        Some("patch") => app.patch(&msg["doc"], by).map(|_| json!(null)),
        Some("cmd") => {
            let args = if msg["args"].is_object() {
                msg["args"].clone()
            } else {
                json!({})
            };
            app.command(msg["name"].as_str().unwrap_or(""), &args, by)
        }
        _ => Err((400, "op must be patch or cmd".into())),
    };
    match res {
        Ok(v) => json!({"channel": "reply", "id": msg["id"], "ok": true, "result": v}),
        Err((_, e)) => json!({"channel": "reply", "id": msg["id"], "ok": false, "error": e}),
    }
}

/// Host must be this server (blocks DNS rebinding); a mutating call or a
/// WebSocket with an `Origin` must come from this server's own page. curl
/// sends no Origin and passes.
async fn guard(State(port): State<u16>, req: Request, next: Next) -> Response {
    let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let (host, origin) = {
        let get = |h| {
            req.headers()
                .get(h)
                .and_then(|v| v.to_str().ok())
                .map(String::from)
        };
        (get(header::HOST), get(header::ORIGIN))
    };
    if !host.is_some_and(|h| hosts.contains(&h)) {
        return (StatusCode::FORBIDDEN, "foreign Host").into_response();
    }
    let mutating = req.method() != Method::GET || req.uri().path() == "/ws";
    if mutating
        && let Some(origin) = origin
        && !hosts.iter().any(|h| origin == format!("http://{h}"))
    {
        return (StatusCode::FORBIDDEN, "foreign Origin").into_response();
    }
    next.run(req).await
}

#[tokio::main]
async fn main() {
    let mut port: u16 = 7862;
    let control = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut root = control.join("../..");
    let mut state = control.join("state");
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|p| p.parse().ok())
                    .expect("--port <n>")
            }
            "--root" => root = args.next().expect("--root <AI_Audio dir>").into(),
            // A test instance keeps its rig away from the live one.
            "--state" => state = args.next().expect("--state <dir for rig.json>").into(),
            _ => {
                eprintln!(
                    "usage: spatial-control [--port 7862] [--root <AI_Audio dir>] [--state <dir>]"
                );
                std::process::exit(2);
            }
        }
    }
    let root = root.canonicalize().expect("repo root");
    let control = control.canonicalize().expect("control dir");
    let paths = Paths {
        rig: state.join("rig.json"),
        scenes: root.join("outputs/spatial/scenes"),
        measure: root.join("outputs/spatial/measure"),
        page: control.join("page"),
        kit: root.join("sa3lab/ui"),
        root,
    };
    let doc = App::initial_doc(&paths);
    let rig_path = paths.rig.display().to_string();
    let (engine, tele_rx) = Engine::start();
    engine.apply(spatial_engine::Session::from_value(&doc).expect("initial document validated"));
    let (tx, _) = broadcast::channel(256);
    let app = Arc::new(App::new(doc, engine, tx, paths));
    // Bluetooth: build the helper, then keep the rig's speakers connected.
    let (app3, control2) = (app.clone(), control.clone());
    std::thread::spawn(move || {
        app3.bt.build(&control2);
        crate::bt::watch(&app3);
    });
    let app2 = app.clone();
    std::thread::spawn(move || {
        while let Ok(t) = tele_rx.recv() {
            app2.on_telemetry(t);
        }
    });

    let router = Router::new()
        .route("/", get(index))
        .route("/page/{*path}", get(page_file))
        .route("/sa3/ui/{*path}", get(kit_file))
        .route("/api/scenes", get(scenes))
        .route("/api/overview", get(overview))
        .route("/ws", get(ws))
        .route("/api/state", get(get_state).patch(patch_state))
        .route("/api/cmd/{name}", post(cmd).get(cmd_get))
        .route("/api/devices", get(devices))
        .route("/api/bluetooth", get(bluetooth))
        .route("/api/files", get(files))
        .route("/api/telemetry", get(telemetry))
        .with_state(app)
        .layer(middleware::from_fn_with_state(port, guard));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("bind 127.0.0.1");
    println!("spatial-control on http://127.0.0.1:{port} (rig: {rig_path})");
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("serve");
}
