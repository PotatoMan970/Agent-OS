//! Interactive browser tools backed by a live Chrome/Chromium session.
//!
//! When Xvfb is available, Chrome runs in a normal visible window on a private
//! virtual display. Some sign-in pages, including Google, reject headless
//! browsers. Set `AGENT_OS_BROWSER_HEADLESS=1` to force headless mode.
//!
//! Each agent gets its own persistent Chromium profile under the server data
//! folder, so cookies and signed-in sessions survive between runs. The live
//! page is controlled over the Chrome DevTools Protocol, and every browser
//! loads the uBlock Origin Lite extension. The session stays open across tool
//! calls so the agent can click, type, press keys, scroll, capture screenshots,
//! and record a WebM video. Page content is returned as untrusted data.
//!
//! Security: URLs pass the same policy check as before. Chromium sends every
//! request through a local proxy that checks the host and every DNS answer, so
//! pages can load their own scripts, styles, and sign-in hosts while private
//! network targets stay blocked unless the owner allows them. A new
//! `browser.open` on a different host replaces the session.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde_json::{Value, json};
use sqlx::Row as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex as AsyncMutex, broadcast, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use crate::agents;
use crate::artifacts;
use crate::error::ApiError;
use crate::policy;
use crate::state::AppState;
use crate::util::{new_id, truncate};

const VIEWPORT_WIDTH: i64 = 1280;
const VIEWPORT_HEIGHT: i64 = 900;
/// Keep an open browser page alive for a day of agent work. The user may need
/// hours to notice a CAPTCHA alert and solve it before returning control.
const SESSION_IDLE: Duration = Duration::from_secs(24 * 60 * 60);

const VIDEO_FPS: u32 = 10;
const MAX_VIDEO_FRAMES: usize = 1200;

const PAGE_INFO_JS: &str = r#"(() => {
  const clean = (value) => (value || '').split(/\s+/).filter(Boolean).join(' ').trim();
  const text = document.body ? clean(document.body.innerText) : '';
  const links = Array.from(document.querySelectorAll('a[href]'))
    .slice(0, 60)
    .map((link) => ({ text: clean(link.innerText).slice(0, 100), href: link.href }))
    .filter((link) => link.text || link.href);
  return {
    title: clean(document.title).slice(0, 200),
    url: location.href,
    text: text.slice(0, 9000),
    links
  };
})()"#;

type WsSink = futures_util::stream::SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, Message>;
type PendingSender = oneshot::Sender<Result<Value, String>>;
type PendingMap = Arc<Mutex<HashMap<u64, PendingSender>>>;
type SessionHandle = Arc<AsyncMutex<BrowserSession>>;

#[derive(Debug, Clone)]
struct ScreencastFrame {
    at: Instant,
    bytes: Vec<u8>,
}

#[derive(Clone)]
struct CdpClient {
    sink: Arc<AsyncMutex<WsSink>>,
    pending: PendingMap,
    next_id: Arc<AtomicU64>,
    frames: Arc<Mutex<Vec<ScreencastFrame>>>,
    recording: Arc<AtomicBool>,
    stream: Arc<AsyncMutex<Option<LiveStream>>>,
    cursor: Arc<Mutex<Option<(f64, f64)>>>,
}

struct LiveStream {
    tx: broadcast::Sender<Vec<u8>>,
    viewers: usize,
}

impl CdpClient {
    async fn connect(ws_url: &str) -> Result<Self, String> {
        let (ws, _) = connect_async(ws_url)
            .await
            .map_err(|error| format!("Could not connect to Chromium DevTools: {error}"))?;
        let (sink, mut stream) = ws.split();
        let sink = Arc::new(AsyncMutex::new(sink));
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let next_id = Arc::new(AtomicU64::new(1));
        let frames = Arc::new(Mutex::new(Vec::new()));
        let recording = Arc::new(AtomicBool::new(false));
        let live_stream: Arc<AsyncMutex<Option<LiveStream>>> = Arc::new(AsyncMutex::new(None));
        let cursor: Arc<Mutex<Option<(f64, f64)>>> = Arc::new(Mutex::new(None));

        let reader_sink = sink.clone();
        let reader_pending = pending.clone();
        let reader_next_id = next_id.clone();
        let reader_frames = frames.clone();
        let reader_recording = recording.clone();
        let reader_stream = live_stream.clone();
        tokio::spawn(async move {
            while let Some(message) = stream.next().await {
                let text = match message {
                    Ok(Message::Text(text)) => text,
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => continue,
                };
                let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                if let Some(id) = value.get("id").and_then(Value::as_u64) {
                    let sender = reader_pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&id);
                    if let Some(sender) = sender {
                        let result = if let Some(error) = value.get("error") {
                            let message = error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("browser command failed");
                            Err(message.to_owned())
                        } else {
                            Ok(value.get("result").cloned().unwrap_or(Value::Null))
                        };
                        let _ = sender.send(result);
                    }
                } else if value.get("method").and_then(Value::as_str)
                    == Some("Page.screencastFrame")
                    && let Some(params) = value.get("params")
                {
                    if let Some(data) = params.get("data").and_then(Value::as_str)
                        && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
                    {
                        if reader_recording.load(Ordering::SeqCst) {
                            reader_frames
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .push(ScreencastFrame {
                                    at: Instant::now(),
                                    bytes: bytes.clone(),
                                });
                        }
                        if let Some(stream) = reader_stream.lock().await.as_ref() {
                            let _ = stream.tx.send(bytes);
                        }
                    }
                    if let Some(session) = params.get("sessionId") {
                        let ack_id = reader_next_id.fetch_add(1, Ordering::Relaxed);
                        let ack = json!({
                            "id": ack_id,
                            "method": "Page.screencastFrameAck",
                            "params": {"sessionId": session}
                        });
                        let mut sink = reader_sink.lock().await;
                        if sink
                            .send(Message::Text(ack.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
            let senders: Vec<_> = reader_pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .drain()
                .map(|(_, sender)| sender)
                .collect();
            for sender in senders {
                let _ = sender.send(Err("Browser connection closed.".to_owned()));
            }
        });

        Ok(Self {
            sink,
            pending,
            next_id,
            frames,
            recording,
            stream: live_stream,
            cursor,
        })
    }

    fn cursor_position(&self) -> Option<(f64, f64)> {
        *self
            .cursor
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn set_cursor(&self, position: (f64, f64)) {
        *self
            .cursor
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(position);
    }

    /// Join the live frame stream. The first viewer starts a CDP screencast.
    async fn subscribe_stream(&self) -> Result<broadcast::Receiver<Vec<u8>>, String> {
        let (tx, rx, started) = {
            let mut guard = self.stream.lock().await;
            if let Some(stream) = guard.as_mut() {
                stream.viewers += 1;
                (stream.tx.clone(), stream.tx.subscribe(), false)
            } else {
                let (tx, rx) = broadcast::channel(8);
                *guard = Some(LiveStream {
                    tx: tx.clone(),
                    viewers: 1,
                });
                (tx, rx, true)
            }
        };
        if started {
            let started = self
                .command(
                    "Page.startScreencast",
                    json!({
                        "format": "jpeg",
                        "quality": 55,
                        "maxWidth": VIEWPORT_WIDTH,
                        "maxHeight": VIEWPORT_HEIGHT,
                        "everyNthFrame": 1
                    }),
                )
                .await;
            if let Err(error) = started {
                *self.stream.lock().await = None;
                return Err(error);
            }
        }
        // Chrome does not always send a screencast frame for a page that is
        // not changing. Send a still frame now so a new viewer sees the page.
        if let Ok(response) = self
            .command(
                "Page.captureScreenshot",
                json!({"format": "jpeg", "quality": 55}),
            )
            .await
            && let Some(data) = response.get("data").and_then(Value::as_str)
            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
        {
            let _ = tx.send(bytes);
        }
        Ok(rx)
    }

    /// Leave the live frame stream. The last viewer stops the CDP screencast.
    async fn unsubscribe_stream(&self) {
        let stop = {
            let mut guard = self.stream.lock().await;
            match guard.as_mut() {
                Some(stream) if stream.viewers > 1 => {
                    stream.viewers -= 1;
                    false
                }
                Some(_) => {
                    *guard = None;
                    true
                }
                None => false,
            }
        };
        if stop {
            let _ = self.command("Page.stopScreencast", json!({})).await;
        }
    }

    async fn command(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, sender);
        let payload = json!({"id": id, "method": method, "params": params});
        {
            let mut sink = self.sink.lock().await;
            sink.send(Message::Text(payload.to_string().into()))
                .await
                .map_err(|error| format!("Browser connection failed: {error}"))?;
        }
        match tokio::time::timeout(Duration::from_secs(30), receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("Browser connection closed.".to_owned()),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id);
                Err(format!("Browser command {method} timed out."))
            }
        }
    }

    async fn evaluate(&self, expression: &str) -> Result<Value, String> {
        let response = self
            .command(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
            )
            .await?;
        if let Some(details) = response.get("exceptionDetails") {
            let message = details
                .pointer("/exception/description")
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("page script failed");
            return Err(format!("Page script error: {}", truncate(message, 300)));
        }
        Ok(response
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }
}

struct BrowserSession {
    child: Child,
    display_child: Option<Child>,
    host: String,
    port: u16,
    cdp: CdpClient,
    proxy_task: JoinHandle<()>,
}

/// Build a curved, eased mouse path with small shakes, like a hand on a mouse.
/// Returns points with a delay before each move, ending exactly at the target.
fn human_path(from: (f64, f64), to: (f64, f64), rng: &mut impl Rng) -> Vec<(f64, f64, Duration)> {
    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let distance = (dx * dx + dy * dy).sqrt();
    if distance < 2.0 {
        return vec![(to.0, to.1, Duration::from_millis(rng.gen_range(30..90)))];
    }
    // Push two control points sideways so the path bends instead of going straight.
    let nx = -dy / distance;
    let ny = dx / distance;
    let side1 = if rng.gen_bool(0.5) { 1.0 } else { -1.0 };
    let side2 = if rng.gen_bool(0.5) { 1.0 } else { -1.0 };
    let bend1 = rng.gen_range(0.08..0.26) * distance * side1;
    let bend2 = rng.gen_range(0.04..0.18) * distance * side2;
    let c1 = (
        from.0 + dx * rng.gen_range(0.28..0.42) + nx * bend1,
        from.1 + dy * rng.gen_range(0.28..0.42) + ny * bend1,
    );
    let c2 = (
        from.0 + dx * rng.gen_range(0.58..0.72) + nx * bend2,
        from.1 + dy * rng.gen_range(0.58..0.72) + ny * bend2,
    );
    let steps = ((distance / rng.gen_range(9.0..15.0)).round() as usize).clamp(12, 42);
    // Longer moves take longer, but stay under about a second.
    let total_ms = (distance * 0.75).clamp(260.0, 900.0);
    let mut points = Vec::with_capacity(steps);
    for step in 1..=steps {
        let raw = step as f64 / steps as f64;
        // Slow at the start and end, fast in the middle.
        let t = raw * raw * (3.0 - 2.0 * raw);
        let u = 1.0 - t;
        let bx =
            u * u * u * from.0 + 3.0 * u * u * t * c1.0 + 3.0 * u * t * t * c2.0 + t * t * t * to.0;
        let by =
            u * u * u * from.1 + 3.0 * u * u * t * c1.1 + 3.0 * u * t * t * c2.1 + t * t * t * to.1;
        let (x, y) = if step == steps {
            to
        } else {
            // Small shakes that fade out as the mouse reaches the target.
            let shake = 1.6 * (1.0 - raw);
            (
                bx + rng.gen_range(-shake..shake),
                by + rng.gen_range(-shake..shake),
            )
        };
        let mut delay_ms = total_ms / steps as f64 * rng.gen_range(0.65..1.35);
        if rng.gen_bool(0.06) {
            delay_ms += rng.gen_range(40.0..110.0);
        }
        points.push((
            x,
            y,
            Duration::from_secs_f64((delay_ms / 1000.0).max(0.004)),
        ));
    }
    points
}

impl BrowserSession {
    async fn close(&mut self) {
        self.proxy_task.abort();
        let _ = self.child.kill().await;
        if let Some(mut display) = self.display_child.take() {
            let _ = display.kill().await;
        }
    }

    async fn wait_ready(&self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(Value::String(state)) = self.cdp.evaluate("document.readyState").await
                && state == "complete"
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("Page load timed out.".to_owned());
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
    }

    async fn navigate(&self, url: &str) -> Result<(), String> {
        let result = self
            .cdp
            .command("Page.navigate", json!({"url": url}))
            .await?;
        if let Some(error) = result.get("errorText").and_then(Value::as_str) {
            return Err(format!("Could not load the page: {error}"));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.wait_ready(Duration::from_secs(20)).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        Ok(())
    }

    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(350)).await;
        let _ = self.wait_ready(Duration::from_secs(10)).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    async fn snapshot(&self) -> Result<Value, String> {
        let info = self.cdp.evaluate(PAGE_INFO_JS).await?;
        Ok(json!({
            "url": info.get("url").cloned().unwrap_or(Value::Null),
            "title": info.get("title").cloned().unwrap_or(Value::Null),
            "text": info
                .get("text")
                .and_then(Value::as_str)
                .map(|text| truncate(text, 9000))
                .unwrap_or_default(),
            "links": info.get("links").cloned().unwrap_or_else(|| json!([])),
            "untrusted_page_content": true
        }))
    }

    async fn capture_screenshot(
        &self,
        full_page: bool,
        format: &str,
        quality: Option<u8>,
    ) -> Result<Vec<u8>, String> {
        let mut params = json!({
            "format": format,
            "fromSurface": true,
            "captureBeyondViewport": full_page
        });
        if let Some(quality) = quality {
            params["quality"] = json!(quality);
        }
        let result = self.cdp.command("Page.captureScreenshot", params).await?;
        let data = result
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "Chromium returned no screenshot data.".to_owned())?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|error| format!("Chromium returned invalid screenshot data: {error}"))
    }

    fn cursor_position(&self) -> Option<(f64, f64)> {
        self.cdp.cursor_position()
    }

    fn set_cursor(&self, position: (f64, f64)) {
        self.cdp.set_cursor(position);
    }

    /// Dispatch a human-like pointer path from `from` to the target point.
    async fn dispatch_human_path(
        &self,
        from: (f64, f64),
        to_x: f64,
        to_y: f64,
        buttons: i32,
    ) -> Result<(), String> {
        let path = {
            let mut rng = rand::thread_rng();
            human_path(from, (to_x, to_y), &mut rng)
        };
        self.set_cursor(from);
        for (x, y, delay) in path {
            tokio::time::sleep(delay).await;
            let mut params = json!({"type": "mouseMoved", "x": x, "y": y});
            if buttons != 0 {
                params["button"] = json!("left");
                params["buttons"] = json!(buttons);
            }
            self.cdp.command("Input.dispatchMouseEvent", params).await?;
            self.set_cursor((x, y));
        }
        self.set_cursor((to_x, to_y));
        Ok(())
    }

    /// Move the mouse along a human-like path to the target point.
    async fn move_mouse_human(&self, to_x: f64, to_y: f64, buttons: i32) -> Result<(), String> {
        let from = match self.cursor_position() {
            Some(position) => position,
            None => {
                // Start from a random resting spot when the mouse position is unknown.
                let mut rng = rand::thread_rng();
                let mut start = (
                    rng.gen_range(0.18..0.82) * VIEWPORT_WIDTH as f64,
                    rng.gen_range(0.18..0.82) * VIEWPORT_HEIGHT as f64,
                );
                if (start.0 - to_x).abs() < 80.0 && (start.1 - to_y).abs() < 80.0 {
                    start = (
                        rng.gen_range(0.1..0.9) * VIEWPORT_WIDTH as f64,
                        rng.gen_range(0.1..0.9) * VIEWPORT_HEIGHT as f64,
                    );
                }
                start
            }
        };
        self.dispatch_human_path(from, to_x, to_y, buttons).await
    }

    /// Move the pointer from its real current spot along a human-like path.
    /// Used for live pointer tracking from the owner's view.
    async fn move_pointer_human(&self, to_x: f64, to_y: f64) -> Result<(), String> {
        let Some(from) = self.cursor_position() else {
            return self.move_mouse_human(to_x, to_y, 0).await;
        };
        if (from.0 - to_x).abs() + (from.1 - to_y).abs() < 1.5 {
            return Ok(());
        }
        self.dispatch_human_path(from, to_x, to_y, 0).await
    }

    async fn click_at(&self, x: f64, y: f64) -> Result<(), String> {
        self.move_mouse_human(x, y, 0).await?;
        // Short human pause between arriving and pressing the button.
        let pause = rand::thread_rng().gen_range(40..130);
        tokio::time::sleep(Duration::from_millis(pause)).await;
        self.cdp
            .command(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mousePressed",
                    "x": x,
                    "y": y,
                    "button": "left",
                    "clickCount": 1
                }),
            )
            .await?;
        self.cdp
            .command(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseReleased",
                    "x": x,
                    "y": y,
                    "button": "left",
                    "clickCount": 1
                }),
            )
            .await?;
        Ok(())
    }

    async fn press_key(&self, key: &str) -> Result<(), String> {
        dispatch_key(&self.cdp, key).await
    }

    async fn take_frames(&self) -> Vec<ScreencastFrame> {
        let mut frames = self
            .cdp
            .frames
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *frames)
    }
}

struct SessionEntry {
    session: SessionHandle,
    last_used: Instant,
}

fn sessions() -> &'static AsyncMutex<HashMap<String, SessionEntry>> {
    static SESSIONS: OnceLock<AsyncMutex<HashMap<String, SessionEntry>>> = OnceLock::new();
    SESSIONS.get_or_init(|| AsyncMutex::new(HashMap::new()))
}

fn browser_error(message: String) -> ApiError {
    ApiError::service_unavailable("browser_failed", message)
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_in_playwright_cache(prefix: &str, subpaths: &[&str]) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let cache = PathBuf::from(home).join(".cache").join("ms-playwright");
    let entries = std::fs::read_dir(cache).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix))
        })
        .collect();
    dirs.sort();
    dirs.reverse();
    for dir in dirs {
        for sub in subpaths {
            let candidate = dir.join(sub);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn find_chromium(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured
        && path.is_file()
    {
        return Some(path.to_path_buf());
    }
    // Prefer a stable branded Chrome/Chromium over the Playwright Chrome for
    // Testing build. Google blocks sign-in from Chrome for Testing and from
    // headless shells.
    if let Some(path) = find_in_path(&[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "chrome",
    ]) {
        return Some(path);
    }
    find_in_playwright_cache(
        "chromium-",
        &[
            "chrome-linux64/chrome",
            "chrome-linux/chrome",
            "chrome-linux/headless_shell",
        ],
    )
    .or_else(|| {
        find_in_playwright_cache(
            "chromium_headless_shell-",
            &["chrome-headless-shell-linux64/chrome-headless-shell"],
        )
    })
}

pub fn find_ffmpeg() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("AGENT_OS_FFMPEG_PATH").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    if let Some(path) = find_in_path(&["ffmpeg"]) {
        return Some(path);
    }
    find_in_playwright_cache(
        "ffmpeg-",
        &["ffmpeg-linux", "ffmpeg-mac", "ffmpeg-win64.exe", "ffmpeg"],
    )
}

async fn wait_for_port(profile: &Path) -> Result<u16, String> {
    let port_file = profile.join("DevToolsActivePort");
    for _ in 0..120 {
        if let Ok(text) = tokio::fs::read_to_string(&port_file).await
            && let Some(port) = text
                .lines()
                .next()
                .and_then(|line| line.trim().parse::<u16>().ok())
        {
            return Ok(port);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(
        "Chromium did not open a DevTools port. Check that Chromium can start on this host."
            .to_owned(),
    )
}

async fn fetch_targets(port: u16) -> Result<Vec<Value>, String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|error| format!("Could not create the DevTools client: {error}"))?;
    let response = client
        .get(format!("http://127.0.0.1:{port}/json/list"))
        .send()
        .await
        .map_err(|error| format!("Could not query Chromium DevTools: {error}"))?;
    response
        .json::<Vec<Value>>()
        .await
        .map_err(|error| format!("Chromium DevTools returned invalid JSON: {error}"))
}

async fn wait_for_page(port: u16) -> Result<String, String> {
    for _ in 0..100 {
        if let Ok(targets) = fetch_targets(port).await
            && let Some(url) = targets
                .iter()
                .filter(|target| target.get("type").and_then(Value::as_str) == Some("page"))
                .find_map(|target| {
                    target
                        .get("webSocketDebuggerUrl")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
        {
            return Ok(url);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("Chromium did not expose a page target.".to_owned())
}

/// File that remembers the last open page for an agent so a server restart or
/// a closed browser process can bring the same page back for the live view.
fn session_state_path(data_dir: &Path, agent_id: &str) -> PathBuf {
    agent_profile_dir(data_dir, agent_id).join("agent-os-session.json")
}

pub async fn save_session_state(data_dir: &Path, agent_id: &str, url: &str) {
    if url.is_empty() || url == "about:blank" {
        return;
    }
    let host = url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
        .unwrap_or_default();
    let path = session_state_path(data_dir, agent_id);
    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let body = json!({
        "open": true,
        "url": url,
        "host": host,
        "updated_at": crate::util::now_iso()
    });
    let _ = tokio::fs::write(&path, body.to_string()).await;
}

pub async fn clear_session_state(data_dir: &Path, agent_id: &str) {
    let _ = tokio::fs::remove_file(session_state_path(data_dir, agent_id)).await;
}

async fn read_saved_session(data_dir: &Path, agent_id: &str) -> Option<Value> {
    let path = session_state_path(data_dir, agent_id);
    let text = tokio::fs::read_to_string(&path).await.ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let open = value.get("open").and_then(Value::as_bool) == Some(true);
    let url = value.get("url").and_then(Value::as_str).unwrap_or("");
    if open && !url.is_empty() && url != "about:blank" {
        Some(value)
    } else {
        None
    }
}

/// Reopen the saved page for an agent after a server restart or a closed
/// browser. Cookies and sign-ins come from the persistent profile.
async fn restore_session(state: &AppState, agent_id: &str) -> Option<SessionHandle> {
    static RESTORE_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    let lock = RESTORE_LOCK.get_or_init(|| AsyncMutex::new(()));
    let _guard = lock.lock().await;
    if let Some(entry) = sessions().lock().await.get(agent_id) {
        return Some(entry.session.clone());
    }
    let saved = read_saved_session(&state.config.data_dir, agent_id).await?;
    let url = saved.get("url").and_then(Value::as_str)?.to_owned();
    let allow_private = crate::settings::load_settings(&state.pool)
        .await
        .map(|settings| settings.risk.allow_private_network)
        .unwrap_or(false);
    let parsed = policy::check_url(&url, allow_private).ok()?;
    let host = parsed.host_str()?.to_owned();
    let chromium = find_chromium(state.config.chromium_path.as_deref())?;
    let extension = crate::browser_extensions::ensure_ublock_extension(&state.config.data_dir)
        .await
        .ok();
    let profile = agent_profile_dir(&state.config.data_dir, agent_id);
    ensure_reaper();
    let mut session = launch_session(
        &chromium,
        &host,
        &profile,
        extension.as_deref(),
        allow_private,
    )
    .await
    .ok()?;
    if session.navigate(&url).await.is_err() {
        session.close().await;
        return None;
    }
    let handle = Arc::new(AsyncMutex::new(session));
    sessions().lock().await.insert(
        agent_id.to_owned(),
        SessionEntry {
            session: handle.clone(),
            last_used: Instant::now(),
        },
    );
    Some(handle)
}

fn agent_profile_dir(data_dir: &Path, agent_id: &str) -> PathBuf {
    let safe: String = agent_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let name = if safe.is_empty() {
        "agent".to_owned()
    } else {
        safe
    };
    data_dir.join("browser-profiles").join(name)
}

#[cfg(unix)]
fn restrict_profile_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn restrict_profile_permissions(_path: &Path) {}

fn ensure_reaper() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_ok() {
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                cleanup_idle_sessions().await;
            }
        });
    }
}

/// Start a loopback HTTP proxy for one browser session. Chromium routes every
/// request through it, so each host and DNS answer is checked against the
/// network policy. This lets a page load its own CDN and sign-in hosts without
/// opening direct access to private networks.
async fn start_proxy(allow_private: bool) -> Result<(u16, JoinHandle<()>), String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|error| format!("Could not start the browser proxy: {error}"))?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("Could not read the browser proxy port: {error}"))?
        .port();
    let task = tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            tokio::spawn(handle_proxy_client(client, allow_private));
        }
    });
    Ok((port, task))
}

fn parse_host_port(target: &str) -> Option<(String, u16)> {
    let target = target.trim();
    if let Some(rest) = target.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let port = rest.strip_prefix(':')?.parse().ok()?;
        return Some((host.to_owned(), port));
    }
    let (host, port) = target.rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    if host.is_empty() {
        return None;
    }
    Some((host.to_owned(), port))
}

async fn resolve_public_host(
    host: &str,
    port: u16,
    allow_private: bool,
) -> Result<std::net::SocketAddr, String> {
    let checked_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    policy::check_url(&format!("http://{checked_host}:{port}/"), allow_private)
        .map_err(str::to_owned)?;
    let resolved = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .map_err(|_| "dns_timeout".to_owned())?
    .map_err(|_| "dns_failed".to_owned())?
    .collect::<Vec<_>>();
    let ips: Vec<IpAddr> = resolved.iter().map(|address| address.ip()).collect();
    if !policy::resolved_ips_allowed(&ips, allow_private) {
        return Err("private_network_denied".to_owned());
    }
    Ok(resolved[0])
}

fn proxy_error_response(reason: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        reason.len(),
        reason
    )
    .into_bytes()
}

async fn handle_proxy_client(mut client: TcpStream, allow_private: bool) {
    let _ = client.set_nodelay(true);
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if buffer.len() > 64 * 1024 {
            return;
        }
        match client.read(&mut chunk).await {
            Ok(0) | Err(_) => return,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
        if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break index;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let Some(method) = parts.next() else {
        return;
    };
    let Some(target) = parts.next() else {
        return;
    };
    let leftover = buffer[header_end + 4..].to_vec();

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_host_port(target) else {
            let _ = client
                .write_all(&proxy_error_response("invalid target"))
                .await;
            return;
        };
        let Ok(address) = resolve_public_host(&host, port, allow_private).await else {
            let _ = client
                .write_all(&proxy_error_response("blocked by network policy"))
                .await;
            return;
        };
        let Ok(mut upstream) = TcpStream::connect(address).await else {
            let _ = client
                .write_all(&proxy_error_response("could not connect"))
                .await;
            return;
        };
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
        if !leftover.is_empty() && upstream.write_all(&leftover).await.is_err() {
            return;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        return;
    }

    let Ok(url) = url::Url::parse(target) else {
        let _ = client
            .write_all(&proxy_error_response("invalid target"))
            .await;
        return;
    };
    if !matches!(url.scheme(), "http" | "https") {
        let _ = client
            .write_all(&proxy_error_response("blocked by network policy"))
            .await;
        return;
    }
    let Some(host) = url.host_str().map(str::to_owned) else {
        let _ = client
            .write_all(&proxy_error_response("missing host"))
            .await;
        return;
    };
    let port = url.port_or_known_default().unwrap_or(80);
    let Ok(address) = resolve_public_host(&host, port, allow_private).await else {
        let _ = client
            .write_all(&proxy_error_response("blocked by network policy"))
            .await;
        return;
    };
    let Ok(mut upstream) = TcpStream::connect(address).await else {
        let _ = client
            .write_all(&proxy_error_response("could not connect"))
            .await;
        return;
    };
    let mut path = url.path().to_owned();
    if path.is_empty() {
        path.push('/');
    }
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let mut request = format!("{method} {path} HTTP/1.1\r\n");
    for line in lines {
        if line.to_ascii_lowercase().starts_with("connection:")
            || line.to_ascii_lowercase().starts_with("proxy-connection:")
        {
            continue;
        }
        request.push_str(line);
        request.push_str("\r\n");
    }
    request.push_str("Connection: close\r\n\r\n");
    if upstream.write_all(request.as_bytes()).await.is_err() {
        return;
    }
    if !leftover.is_empty() && upstream.write_all(&leftover).await.is_err() {
        return;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
}

/// Stop any Chromium process that still uses this profile. A server restart can
/// leave an old Chromium running. It holds the profile lock and blocks new launches.
async fn stop_stale_profile_browsers(profile: &Path) {
    let wanted = std::fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf());
    let Ok(mut entries) = tokio::fs::read_dir("/proc").await else {
        return;
    };
    let mut killed = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let Ok(bytes) = tokio::fs::read(format!("/proc/{pid}/cmdline")).await else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        // Chrome rewrites its process title to one space-separated string, while
        // other processes keep NUL-separated arguments. Accept both forms.
        let text = String::from_utf8_lossy(&bytes);
        let uses_profile = text
            .split(|c: char| c == '\0' || c == ' ')
            .filter_map(|arg| arg.strip_prefix("--user-data-dir="))
            .any(|value| {
                let path = Path::new(value);
                path == profile
                    || path == wanted
                    || std::fs::canonicalize(path)
                        .map(|resolved| resolved == wanted)
                        .unwrap_or(false)
            });
        if uses_profile {
            let _ = Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status()
                .await;
            killed.push(pid);
        }
    }
    if !killed.is_empty() {
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
}

async fn launch_session(
    chromium: &Path,
    host: &str,
    profile: &Path,
    extension_dir: Option<&Path>,
    allow_private: bool,
) -> Result<BrowserSession, String> {
    tokio::fs::create_dir_all(profile)
        .await
        .map_err(|error| format!("Could not create the browser profile: {error}"))?;
    restrict_profile_permissions(profile);
    // A leftover Chromium from an earlier server process blocks this profile.
    stop_stale_profile_browsers(profile).await;
    // An old profile can hold the DevTools port of an earlier Chromium process.
    // Remove it so wait_for_port reads the port of the new process.
    let _ = tokio::fs::remove_file(profile.join("DevToolsActivePort")).await;
    let _ = tokio::fs::remove_file(profile.join("SingletonLock")).await;
    let _ = tokio::fs::remove_file(profile.join("SingletonSocket")).await;
    let (proxy_port, proxy_task) = start_proxy(allow_private).await?;
    let user_data_arg = format!("--user-data-dir={}", profile.display());
    let proxy_arg = format!("--proxy-server=http://127.0.0.1:{proxy_port}");
    let window_arg = format!("--window-size={VIEWPORT_WIDTH},{VIEWPORT_HEIGHT}");
    let virtual_display = start_virtual_display().await;
    let mut command = Command::new(chromium);
    if virtual_display.is_some() {
        // A normal window on the virtual display instead of headless mode.
        command.args([
            "--window-position=0,0",
            "--password-store=basic",
            "--disable-session-crashed-bubble",
            "--hide-crash-restore-bubble",
            "--disable-search-engine-choice-screen",
        ]);
    } else {
        command.arg("--headless=new");
    }
    command.args([
        "--no-sandbox",
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
        "--disable-sync",
        "--disable-component-update",
        "--disable-default-apps",
        "--mute-audio",
        "--hide-scrollbars",
        "--disable-features=Translate,MediaRouter,OptimizationHints",
        // A remote debugging port turns on Chrome's automation mode. Google
        // sign-in then answers with "This browser or app may not be secure".
        // This flag keeps CDP working but keeps the page from seeing that mode.
        "--disable-blink-features=AutomationControlled",
        "--remote-debugging-port=0",
        "--remote-allow-origins=*",
        "--force-device-scale-factor=1",
        "--proxy-bypass-list=<-loopback>",
    ]);
    if let Some(dir) = extension_dir {
        let extension_path = dir.display().to_string();
        command.arg(format!("--disable-extensions-except={extension_path}"));
        command.arg(format!("--load-extension={extension_path}"));
    }
    if let Some((display, _)) = virtual_display.as_ref() {
        command.env("DISPLAY", display);
        command.env_remove("WAYLAND_DISPLAY");
    }
    command.arg("about:blank");
    command
        .args([&user_data_arg, &proxy_arg, &window_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            proxy_task.abort();
            if let Some((_, mut display)) = virtual_display {
                let _ = display.kill().await;
            }
            return Err(format!("Could not start Chromium: {error}"));
        }
    };

    let setup = async {
        let port = wait_for_port(profile).await?;
        let page_url = wait_for_page(port).await?;
        let cdp = CdpClient::connect(&page_url).await?;
        cdp.command("Page.enable", json!({})).await?;
        cdp.command(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": VIEWPORT_WIDTH,
                "height": VIEWPORT_HEIGHT,
                "deviceScaleFactor": 1,
                "mobile": false
            }),
        )
        .await?;
        Ok::<(CdpClient, u16), String>((cdp, port))
    }
    .await;

    match setup {
        Ok((cdp, port)) => Ok(BrowserSession {
            child,
            display_child: virtual_display.map(|(_, display)| display),
            host: host.to_owned(),
            port,
            cdp,
            proxy_task,
        }),
        Err(error) => {
            proxy_task.abort();
            let _ = child.kill().await;
            if let Some((_, mut display)) = virtual_display {
                let _ = display.kill().await;
            }
            Err(error)
        }
    }
}

/// Start a private Xvfb display for a visible Chrome window. Returns `None`
/// when Xvfb is missing, disabled by the owner, or cannot start; Chrome then
/// falls back to headless mode.
async fn start_virtual_display() -> Option<(String, Child)> {
    let force_headless = std::env::var("AGENT_OS_BROWSER_HEADLESS").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    });
    if force_headless {
        return None;
    }
    let xvfb = find_in_path(&["Xvfb"])?;
    for number in 90..130 {
        if Path::new(&format!("/tmp/.X{number}-lock")).exists()
            || Path::new(&format!("/tmp/.X11-unix/X{number}")).exists()
        {
            continue;
        }
        let mut command = Command::new(&xvfb);
        command.args([
            &format!(":{number}"),
            "-screen",
            "0",
            &format!("{VIEWPORT_WIDTH}x{VIEWPORT_HEIGHT}x24"),
            "-nolisten",
            "tcp",
            "-terminate",
        ]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let Ok(mut child) = command.spawn() else {
            return None;
        };
        let socket = format!("/tmp/.X11-unix/X{number}");
        let mut ready = false;
        for _ in 0..50 {
            if Path::new(&socket).exists() {
                ready = true;
                break;
            }
            if let Ok(Some(_)) = child.try_wait() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if ready {
            return Some((format!(":{number}"), child));
        }
        let _ = child.kill().await;
    }
    None
}

async fn cleanup_idle_sessions() {
    let stale: Vec<SessionHandle> = {
        let mut map = sessions().lock().await;
        let keys: Vec<String> = map
            .iter()
            .filter(|(_, entry)| entry.last_used.elapsed() > SESSION_IDLE)
            .map(|(key, _)| key.clone())
            .collect();
        keys.into_iter()
            .filter_map(|key| map.remove(&key).map(|entry| entry.session))
            .collect()
    };
    for handle in stale {
        let mut session = handle.lock().await;
        session.close().await;
    }
}

async fn session_for(agent_id: &str) -> Result<SessionHandle, ApiError> {
    let mut map = sessions().lock().await;
    let Some(entry) = map.get_mut(agent_id) else {
        return Err(ApiError::bad_request(
            "browser_not_open",
            "No browser page is open. Call browser.open first.",
        ));
    };
    entry.last_used = Instant::now();
    Ok(entry.session.clone())
}

/// Close every live browser session. Used by the full reset.
pub async fn close_all_sessions() -> usize {
    let removed: Vec<SessionHandle> = {
        let mut map = sessions().lock().await;
        map.drain().map(|(_, entry)| entry.session).collect()
    };
    let count = removed.len();
    for handle in removed {
        let mut session = handle.lock().await;
        session.close().await;
    }
    count
}

/// Close and remove the browser session for one agent, if it exists.
/// The agent's persistent profile stays on disk.
pub async fn close_session(agent_id: &str) -> bool {
    let removed = sessions().lock().await.remove(agent_id);
    if let Some(entry) = removed {
        let mut session = entry.session.lock().await;
        session.close().await;
        true
    } else {
        false
    }
}

async fn save_screenshot(
    state: &AppState,
    session: &BrowserSession,
    full_page: bool,
    project_id: Option<&str>,
    run_id: &str,
    actor: &str,
) -> Result<Value, ApiError> {
    let timestamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let mut bytes = session
        .capture_screenshot(full_page, "png", None)
        .await
        .map_err(browser_error)?;
    let mut name = format!("browser-{timestamp}.png");
    let mut mime = "image/png";
    if bytes.len() > artifacts::MAX_ARTIFACT_BYTES {
        bytes = session
            .capture_screenshot(full_page, "jpeg", Some(80))
            .await
            .map_err(browser_error)?;
        name = format!("browser-{timestamp}.jpg");
        mime = "image/jpeg";
    }
    artifacts::store_bytes(state, &name, &bytes, mime, project_id, Some(run_id), actor).await
}

#[allow(clippy::too_many_arguments)]
pub async fn browser_open(
    state: &AppState,
    agent_id: &str,
    run_id: &str,
    task_id: &str,
    url: &str,
    allow_private: bool,
    project_id: Option<&str>,
    actor: &str,
) -> Result<Value, ApiError> {
    let parsed = policy::check_url(url, allow_private)
        .map_err(|reason| ApiError::forbidden(reason, "URL is blocked by the network policy."))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| ApiError::bad_request("missing_url_host", "URL has no host."))?
        .to_owned();
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|_| ApiError::bad_request("dns_failed", "Could not resolve the URL host."))?
        .collect();
    let ips: Vec<IpAddr> = resolved.iter().map(|addr| addr.ip()).collect();
    if !policy::resolved_ips_allowed(&ips, allow_private) {
        return Err(ApiError::forbidden(
            "private_network_denied",
            "The URL host resolves to a blocked network address.",
        ));
    }
    let Some(chromium) = find_chromium(state.config.chromium_path.as_deref()) else {
        return Err(ApiError::service_unavailable(
            "browser_unavailable",
            "No Chrome or Chromium runtime was found. Install Google Chrome or set AGENT_OS_CHROMIUM_PATH.",
        ));
    };
    let target_url = parsed.to_string();
    ensure_reaper();
    cleanup_idle_sessions().await;

    let existing = sessions()
        .lock()
        .await
        .get(agent_id)
        .map(|entry| entry.session.clone());
    let reuse = match existing {
        Some(handle) => {
            let same_host = handle.lock().await.host == host;
            if same_host {
                Some(handle)
            } else {
                close_session(agent_id).await;
                None
            }
        }
        None => None,
    };
    let handle = match reuse {
        Some(handle) => handle,
        None => {
            let extension =
                crate::browser_extensions::ensure_ublock_extension(&state.config.data_dir)
                    .await
                    .map_err(|message| {
                        ApiError::service_unavailable("ublock_unavailable", message)
                    })?;
            let profile = agent_profile_dir(&state.config.data_dir, agent_id);
            let session =
                launch_session(&chromium, &host, &profile, Some(&extension), allow_private)
                    .await
                    .map_err(browser_error)?;
            let handle = Arc::new(AsyncMutex::new(session));
            sessions().lock().await.insert(
                agent_id.to_owned(),
                SessionEntry {
                    session: handle.clone(),
                    last_used: Instant::now(),
                },
            );
            handle
        }
    };

    let session = handle.lock().await;
    session.navigate(&target_url).await.map_err(browser_error)?;
    save_session_state(&state.config.data_dir, agent_id, &target_url).await;
    let mut result = session.snapshot().await.map_err(browser_error)?;
    match save_screenshot(state, &session, false, project_id, run_id, actor).await {
        Ok(artifact) => {
            result["screenshot_artifact_id"] = artifact["id"].clone();
            result["screenshot_download_url"] = artifact["download_url"].clone();
            result["screenshot_error"] = Value::Null;
        }
        Err(error) => result["screenshot_error"] = json!(error.message()),
    }
    let agent_name = agents::require_agent(&state.pool, agent_id)
        .await
        .map(|agent| agent.name)
        .unwrap_or_else(|_| "Agent".to_owned());
    if let Ok(Some(chat_id)) = crate::tasks::chat_for_task(&state.pool, task_id).await {
        let content = format!("{agent_name} has opened a browser");
        let _ = crate::tasks::append_chat_event(
            &state.pool,
            agent_id,
            Some(&chat_id),
            Some(task_id),
            "browser_opened",
            &content,
            json!({
                "url": target_url,
                "agent_id": agent_id,
                "agent_name": agent_name,
                "title": result.get("title").cloned().unwrap_or(Value::Null)
            }),
        )
        .await;
    }
    Ok(result)
}

/// Send one human input message from the live view straight to the page.
async fn dispatch_stream_input(cdp: &CdpClient, body: &Value) -> Result<(), String> {
    let action = body.get("action").and_then(Value::as_str).unwrap_or("");
    let number = |key: &str| body.get(key).and_then(Value::as_f64);
    match action {
        "move" => {
            let (Some(x), Some(y)) = (number("x"), number("y")) else {
                return Ok(());
            };
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y}),
            )
            .await?;
        }
        "click" => {
            let (Some(x), Some(y)) = (number("x"), number("y")) else {
                return Ok(());
            };
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y}),
            )
            .await?;
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mousePressed",
                    "x": x,
                    "y": y,
                    "button": "left",
                    "buttons": 1,
                    "clickCount": 1
                }),
            )
            .await?;
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseReleased",
                    "x": x,
                    "y": y,
                    "button": "left",
                    "buttons": 0,
                    "clickCount": 1
                }),
            )
            .await?;
        }
        "drag" => {
            let (Some(from_x), Some(from_y), Some(to_x), Some(to_y)) = (
                number("from_x"),
                number("from_y"),
                number("to_x"),
                number("to_y"),
            ) else {
                return Ok(());
            };
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": from_x, "y": from_y}),
            )
            .await?;
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mousePressed",
                    "x": from_x,
                    "y": from_y,
                    "button": "left",
                    "buttons": 1,
                    "clickCount": 1
                }),
            )
            .await?;
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseMoved",
                    "x": to_x,
                    "y": to_y,
                    "button": "left",
                    "buttons": 1
                }),
            )
            .await?;
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseReleased",
                    "x": to_x,
                    "y": to_y,
                    "button": "left",
                    "buttons": 0,
                    "clickCount": 1
                }),
            )
            .await?;
        }
        "type" => {
            if let Some(text) = body.get("text").and_then(Value::as_str) {
                cdp.command("Input.insertText", json!({"text": text}))
                    .await?;
            }
        }
        "press" => {
            if let Some(key) = body.get("key").and_then(Value::as_str) {
                dispatch_key(cdp, key).await?;
            }
        }
        "scroll" => {
            let direction = body
                .get("direction")
                .and_then(Value::as_str)
                .unwrap_or("down");
            let delta = body
                .get("delta_y")
                .and_then(Value::as_i64)
                .unwrap_or(700)
                .abs();
            let delta_y = if direction == "up" { -delta } else { delta };
            let (x, y) = cdp
                .cursor_position()
                .unwrap_or((VIEWPORT_WIDTH as f64 / 2.0, VIEWPORT_HEIGHT as f64 / 2.0));
            cdp.command(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": 0, "deltaY": delta_y}),
            )
            .await?;
        }
        _ => {}
    }
    Ok(())
}

/// Current browser state for a live viewer. No screenshot is sent here; video
/// frames travel as binary WebSocket messages from the CDP screencast.
async fn stream_meta(state: &AppState, agent_id: &str, cdp: &CdpClient) -> Value {
    let info = cdp
        .evaluate("({url: location.href, title: document.title || ''})")
        .await
        .unwrap_or(Value::Null);
    let cursor = cdp
        .cursor_position()
        .map(|(x, y)| json!({"x": x, "y": y}))
        .unwrap_or(Value::Null);
    let awaiting = handover_waiting(&state.pool, agent_id).await;
    json!({
        "open": true,
        "agent_id": agent_id,
        "streaming": true,
        "url": info.get("url").cloned().unwrap_or(Value::Null),
        "title": info.get("title").cloned().unwrap_or(Value::Null),
        "width": VIEWPORT_WIDTH,
        "height": VIEWPORT_HEIGHT,
        "cursor": cursor,
        "awaiting_user": awaiting,
        "updated_at": crate::util::now_iso()
    })
}

/// Live browser WebSocket. Pushes screencast frames to the viewer as binary
/// JPEG messages, sends small state updates as JSON text, and takes human
/// input from the same socket so pointer and key actions are immediate.
pub async fn browser_stream(
    state: AppState,
    agent_id: String,
    socket: axum::extract::ws::WebSocket,
) {
    use axum::extract::ws::Message as AxumMessage;

    let (mut sink, mut incoming) = socket.split();
    let closed_meta = json!({"open": false, "agent_id": agent_id, "streaming": true});
    let handle = {
        let mut map = sessions().lock().await;
        map.get_mut(&agent_id).map(|entry| {
            entry.last_used = Instant::now();
            entry.session.clone()
        })
    };
    let handle = match handle {
        Some(handle) => Some(handle),
        None => restore_session(&state, &agent_id).await,
    };
    let Some(handle) = handle else {
        let _ = sink
            .send(AxumMessage::Text(closed_meta.to_string().into()))
            .await;
        return;
    };
    let cdp = match tokio::time::timeout(Duration::from_secs(3), async {
        let session = handle.lock().await;
        session.cdp.clone()
    })
    .await
    {
        Ok(cdp) => cdp,
        Err(_) => {
            let _ = sink
                .send(AxumMessage::Text(closed_meta.to_string().into()))
                .await;
            return;
        }
    };
    let mut frames = cdp.subscribe_stream().await.ok();
    let subscribed = frames.is_some();
    let mut frames_open = frames.is_some();
    let mut meta_tick = tokio::time::interval(Duration::from_millis(600));
    meta_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_saved_url = String::new();
    let mut last_frame_sent: Option<Instant> = None;

    loop {
        tokio::select! {
            _ = meta_tick.tick() => {
                let still_open = {
                    let map = sessions().lock().await;
                    map.get(&agent_id).is_some()
                };
                let meta = if still_open {
                    stream_meta(&state, &agent_id, &cdp).await
                } else {
                    closed_meta.clone()
                };
                if still_open
                    && let Some(url) = meta.get("url").and_then(Value::as_str)
                    && !url.is_empty()
                    && url != "about:blank"
                    && url != last_saved_url
                {
                    save_session_state(&state.config.data_dir, &agent_id, url).await;
                    last_saved_url = url.to_owned();
                }
                let closing = !still_open;
                if sink
                    .send(AxumMessage::Text(meta.to_string().into()))
                    .await
                    .is_err()
                    || closing
                {
                    break;
                }
            }
            frame = recv_live_frame(&mut frames), if frames_open => {
                match frame {
                    Ok(bytes) => {
                        let now = Instant::now();
                        let due = last_frame_sent
                            .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(40));
                        if due {
                            last_frame_sent = Some(now);
                            if sink.send(AxumMessage::Binary(bytes.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        frames_open = false;
                    }
                }
            }
            message = incoming.next() => {
                match message {
                    Some(Ok(AxumMessage::Text(text))) => {
                        if let Ok(value) = serde_json::from_str::<Value>(text.as_str()) {
                            let _ = dispatch_stream_input(&cdp, &value).await;
                        }
                    }
                    Some(Ok(AxumMessage::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }
    if subscribed {
        cdp.unsubscribe_stream().await;
    }
}

async fn recv_live_frame(
    frames: &mut Option<broadcast::Receiver<Vec<u8>>>,
) -> Result<Vec<u8>, broadcast::error::RecvError> {
    match frames {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// Snapshot of an agent's live browser for the owner's live view.
pub async fn live_snapshot(agent_id: &str) -> Result<Value, ApiError> {
    let handle = {
        let mut map = sessions().lock().await;
        map.get_mut(agent_id).map(|entry| {
            entry.last_used = Instant::now();
            entry.session.clone()
        })
    };
    let Some(handle) = handle else {
        return Ok(json!({"open": false, "agent_id": agent_id}));
    };
    let session = handle.lock().await;
    let info = session
        .cdp
        .evaluate("({url: location.href, title: document.title || ''})")
        .await
        .unwrap_or(Value::Null);
    let bytes = match session.capture_screenshot(false, "jpeg", Some(70)).await {
        Ok(bytes) => bytes,
        Err(error) => {
            return Ok(json!({"open": false, "agent_id": agent_id, "error": error}));
        }
    };
    let screenshot = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    );
    let cursor = session
        .cursor_position()
        .map(|(x, y)| json!({"x": x, "y": y}))
        .unwrap_or(Value::Null);
    Ok(json!({
        "open": true,
        "agent_id": agent_id,
        "url": info.get("url").cloned().unwrap_or(Value::Null),
        "title": info.get("title").cloned().unwrap_or(Value::Null),
        "screenshot": screenshot,
        "width": VIEWPORT_WIDTH,
        "height": VIEWPORT_HEIGHT,
        "cursor": cursor,
        "updated_at": crate::util::now_iso()
    }))
}

/// True when at least one task for this agent is paused for browser help.
pub async fn handover_waiting(pool: &sqlx::SqlitePool, agent_id: &str) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM task WHERE assigned_agent_id = ?1 AND status = 'waiting_user'",
    )
    .bind(agent_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0)
        > 0
}

/// True when this tool call already asked the user for browser help.
pub async fn handover_requested(
    pool: &sqlx::SqlitePool,
    task_id: &str,
    call_id: &str,
) -> Result<bool, ApiError> {
    let rows = sqlx::query(
        "SELECT data_json FROM chat_event WHERE task_id = ?1 AND kind = 'browser_handover'",
    )
    .bind(task_id)
    .fetch_all(pool)
    .await
    .map_err(|e| ApiError::internal(e, "check browser handover"))?;
    Ok(rows.iter().any(|row| {
        let data = crate::util::parse_json(&row.get::<String, _>("data_json"));
        data.get("call_id").and_then(Value::as_str) == Some(call_id)
    }))
}

/// Ask the user to take over the live browser for a moment.
pub async fn start_handover(
    state: &AppState,
    agent_id: &str,
    task_id: &str,
    call_id: &str,
    reason: &str,
) -> Result<(), ApiError> {
    let agent_name = agents::require_agent(&state.pool, agent_id)
        .await
        .map(|agent| agent.name)
        .unwrap_or_else(|_| "Agent".to_owned());
    let reason = reason.trim();
    let content = if reason.is_empty() {
        format!("{agent_name} needs your help with the browser")
    } else {
        format!("{agent_name} needs your help with the browser: {reason}")
    };
    if let Ok(Some(chat_id)) = crate::tasks::chat_for_task(&state.pool, task_id).await {
        let _ = crate::tasks::append_chat_event(
            &state.pool,
            agent_id,
            Some(&chat_id),
            Some(task_id),
            "browser_handover",
            &content,
            json!({
                "agent_id": agent_id,
                "agent_name": agent_name,
                "task_id": task_id,
                "call_id": call_id,
                "reason": reason
            }),
        )
        .await;
    }
    let mentions_captcha = reason.to_ascii_lowercase().contains("captcha");
    let title = if mentions_captcha {
        "CAPTCHA needs your help"
    } else {
        "Browser needs your help"
    };
    let body = if reason.is_empty() {
        format!(
            "{agent_name} left the browser open and needs your help. Open the live browser, finish the step, then return control."
        )
    } else {
        format!(
            "{agent_name} left the browser open: {reason}. Open the live browser, finish the step, then return control."
        )
    };
    let deep_link = format!("/live-browser?agent={agent_id}");
    let _ = crate::notifications::create_notification(
        state,
        "approval_required",
        "critical",
        title,
        &body,
        Some(&deep_link),
        Some(&format!("browser_handover:{task_id}:{call_id}")),
    )
    .await;
    Ok(())
}

/// Page snapshot for the agent after the user returns control.
pub async fn handover_snapshot(agent_id: &str) -> Result<Value, ApiError> {
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    session.snapshot().await.map_err(browser_error)
}

/// Give control back to the agent and wake its paused task.
pub async fn complete_handover(state: &AppState, agent_id: &str) -> Result<Value, ApiError> {
    // A server restart closes the Chrome process but keeps the profile and the
    // saved page. Bring it back before the agent resumes.
    let _ = restore_session(state, agent_id).await;
    let now_text = crate::util::now_iso();
    let task_ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM task WHERE assigned_agent_id = ?1 AND status = 'waiting_user'",
    )
    .bind(agent_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| ApiError::internal(e, "find handed-over tasks"))?;
    if task_ids.is_empty() {
        return Err(ApiError::conflict(
            "no_browser_handover",
            "This agent is not waiting for browser help.",
        ));
    }
    let agent_name = agents::require_agent(&state.pool, agent_id)
        .await
        .map(|agent| agent.name)
        .unwrap_or_else(|_| "Agent".to_owned());
    for task_id in &task_ids {
        sqlx::query(
            "UPDATE agent_run SET status = 'queued', available_at = ?1, updated_at = ?1 WHERE task_id = ?2 AND status = 'waiting_user'",
        )
        .bind(&now_text)
        .bind(task_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "resume handed-over run"))?;
        sqlx::query(
            "UPDATE task SET status = 'queued', updated_at = ?1 WHERE id = ?2 AND status = 'waiting_user'",
        )
        .bind(&now_text)
        .bind(task_id)
        .execute(&state.pool)
        .await
        .map_err(|e| ApiError::internal(e, "resume handed-over task"))?;
        if let Ok(Some(chat_id)) = crate::tasks::chat_for_task(&state.pool, task_id).await {
            let _ = crate::tasks::append_chat_event(
                &state.pool,
                agent_id,
                Some(&chat_id),
                Some(task_id),
                "browser_handover_done",
                &format!("{agent_name} has control of the browser again"),
                json!({"agent_id": agent_id, "task_id": task_id}),
            )
            .await;
        }
    }
    Ok(json!({"resumed": true, "tasks": task_ids}))
}

pub async fn browser_click(
    agent_id: &str,
    selector: Option<&str>,
    text: Option<&str>,
    x: Option<f64>,
    y: Option<f64>,
) -> Result<Value, ApiError> {
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    let (target_x, target_y, label) = if let Some(selector) = selector {
        let selector = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".to_owned());
        let script = format!(
            r#"(() => {{
  const visible = (el) => {{
    const style = window.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }};
  const el = document.querySelector({selector});
  if (!el) return {{found: false, message: 'No element matches that selector.'}};
  if (!visible(el)) return {{found: false, message: 'The element is not visible.'}};
  el.scrollIntoView({{block: 'center', inline: 'center'}});
  const rect = el.getBoundingClientRect();
  const label = (el.innerText || el.getAttribute('aria-label') || el.value || el.getAttribute('title') || el.tagName || '').replace(/\s+/g, ' ').trim().slice(0, 120);
  return {{found: true, x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, label}};
}})()"#
        );
        let result = session.cdp.evaluate(&script).await.map_err(browser_error)?;
        if result.get("found").and_then(Value::as_bool) != Some(true) {
            return Err(ApiError::bad_request(
                "browser_target_not_found",
                result
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("No element matches that selector.")
                    .to_owned(),
            ));
        }
        (
            result.get("x").and_then(Value::as_f64).unwrap_or(0.0),
            result.get("y").and_then(Value::as_f64).unwrap_or(0.0),
            result
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        )
    } else if let Some(text) = text {
        let wanted = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned());
        let script = format!(
            r#"(() => {{
  const visible = (el) => {{
    const style = window.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }};
  const labelOf = (el) => ((el.innerText || el.getAttribute('aria-label') || el.value || el.getAttribute('title') || el.tagName || '')).replace(/\s+/g, ' ').trim().slice(0, 120);
  const pointOf = (el) => {{
    el.scrollIntoView({{block: 'center', inline: 'center'}});
    const rect = el.getBoundingClientRect();
    return {{found: true, x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, label: labelOf(el)}};
  }};
  const wanted = {wanted}.replace(/\s+/g, ' ').trim().toLowerCase();
  if (!wanted) return {{found: false, message: 'Text to click is empty.'}};
  const candidates = Array.from(document.querySelectorAll('a, button, [role="button"], [role="link"], [role="tab"], [role="menuitem"], input[type="submit"], input[type="button"], input[type="reset"], label, summary, [onclick]'));
  let el = candidates.find((item) => visible(item) && labelOf(item).toLowerCase() === wanted);
  if (!el) el = candidates.find((item) => visible(item) && labelOf(item).toLowerCase().includes(wanted));
  if (!el) {{
    const all = Array.from(document.querySelectorAll('body *')).filter((item) => visible(item) && labelOf(item).toLowerCase().includes(wanted));
    all.sort((a, b) => a.querySelectorAll('*').length - b.querySelectorAll('*').length);
    el = all[0];
  }}
  if (!el) return {{found: false, message: 'No visible element matches that text.'}};
  return pointOf(el);
}})()"#
        );
        let result = session.cdp.evaluate(&script).await.map_err(browser_error)?;
        if result.get("found").and_then(Value::as_bool) != Some(true) {
            return Err(ApiError::bad_request(
                "browser_target_not_found",
                result
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("No visible element matches that text.")
                    .to_owned(),
            ));
        }
        (
            result.get("x").and_then(Value::as_f64).unwrap_or(0.0),
            result.get("y").and_then(Value::as_f64).unwrap_or(0.0),
            result
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        )
    } else if let (Some(x), Some(y)) = (x, y) {
        if !x.is_finite() || !y.is_finite() {
            return Err(ApiError::bad_request(
                "invalid_coordinates",
                "`x` and `y` must be finite numbers.",
            ));
        }
        (x, y, format!("({x:.0}, {y:.0})"))
    } else {
        return Err(ApiError::bad_request(
            "missing_click_target",
            "Give a CSS `selector`, visible `text`, or both `x` and `y` coordinates.",
        ));
    };
    session
        .click_at(target_x, target_y)
        .await
        .map_err(browser_error)?;
    session.settle().await;
    let mut result = session.snapshot().await.map_err(browser_error)?;
    result["clicked"] = json!(label);
    result["x"] = json!(target_x.round());
    result["y"] = json!(target_y.round());
    Ok(result)
}

pub async fn browser_type(
    agent_id: &str,
    text: &str,
    selector: Option<&str>,
    submit: bool,
    clear: bool,
) -> Result<Value, ApiError> {
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    let selector_json = match selector {
        Some(selector) => serde_json::to_string(selector).unwrap_or_else(|_| "null".to_owned()),
        None => "null".to_owned(),
    };
    let script = format!(
        r#"(() => {{
  const selector = {selector_json};
  const clear = {clear};
  const el = selector ? document.querySelector(selector) : document.activeElement;
  if (!el) return {{found: false, message: selector ? 'No element matches that selector.' : 'No element has focus.'}};
  if (selector) el.scrollIntoView({{block: 'center', inline: 'center'}});
  if (typeof el.focus === 'function') el.focus();
  if (clear) {{
    if (el.isContentEditable) {{
      el.textContent = '';
    }} else if ('value' in el) {{
      const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
      if (setter) setter.call(el, ''); else el.value = '';
    }}
    el.dispatchEvent(new Event('input', {{bubbles: true}}));
  }}
  return {{found: true}};
}})()"#
    );
    let result = session.cdp.evaluate(&script).await.map_err(browser_error)?;
    if result.get("found").and_then(Value::as_bool) != Some(true) {
        return Err(ApiError::bad_request(
            "browser_target_not_found",
            result
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Could not find the field to type into.")
                .to_owned(),
        ));
    }
    session
        .cdp
        .command("Input.insertText", json!({"text": text}))
        .await
        .map_err(browser_error)?;
    if submit {
        session.press_key("Enter").await.map_err(browser_error)?;
    }
    session.settle().await;
    let mut result = session.snapshot().await.map_err(browser_error)?;
    result["typed_characters"] = json!(text.chars().count());
    result["submitted"] = json!(submit);
    Ok(result)
}

pub async fn browser_press(agent_id: &str, key: &str) -> Result<Value, ApiError> {
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    session.press_key(key).await.map_err(|message| {
        if key_definition(key).is_none() {
            ApiError::bad_request("invalid_key", message)
        } else {
            browser_error(message)
        }
    })?;
    session.settle().await;
    let mut result = session.snapshot().await.map_err(browser_error)?;
    result["pressed"] = json!(key);
    Ok(result)
}

pub async fn browser_scroll(
    agent_id: &str,
    direction: Option<&str>,
    delta_y: Option<i64>,
) -> Result<Value, ApiError> {
    let direction = direction.unwrap_or("down");
    if !matches!(direction, "up" | "down" | "top" | "bottom") {
        return Err(ApiError::bad_request(
            "invalid_scroll_direction",
            "`direction` must be up, down, top, or bottom.",
        ));
    }
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    let script = match delta_y {
        Some(delta) => format!("window.scrollBy(0, {});", delta.clamp(-100_000, 100_000)),
        None => match direction {
            "up" => "window.scrollBy(0, -Math.max(300, Math.floor(window.innerHeight * 0.8)));".to_owned(),
            "top" => "window.scrollTo(0, 0);".to_owned(),
            "bottom" => "window.scrollTo(0, Math.max(document.body.scrollHeight, document.documentElement.scrollHeight));".to_owned(),
            _ => "window.scrollBy(0, Math.max(300, Math.floor(window.innerHeight * 0.8)));".to_owned(),
        },
    };
    let position = session
        .cdp
        .evaluate(&format!(
            r#"(() => {{
  {script}
  return {{
    scrollY: Math.round(window.scrollY),
    scrollHeight: Math.max(document.body.scrollHeight, document.documentElement.scrollHeight),
    innerHeight: window.innerHeight
  }};
}})()"#
        ))
        .await
        .map_err(browser_error)?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let mut result = session.snapshot().await.map_err(browser_error)?;
    result["scroll_y"] = position.get("scrollY").cloned().unwrap_or(Value::Null);
    result["scroll_height"] = position.get("scrollHeight").cloned().unwrap_or(Value::Null);
    result["viewport_height"] = position.get("innerHeight").cloned().unwrap_or(Value::Null);
    result["direction"] = json!(direction);
    Ok(result)
}

/// Press, move, and release the left mouse button from one point to another.
/// Live CAPTCHA sliders need a real drag, not a single click.
/// Move the browser pointer to a point from the owner's live view.
pub async fn browser_pointer_move(agent_id: &str, x: f64, y: f64) -> Result<Value, ApiError> {
    if !x.is_finite() || !y.is_finite() {
        return Err(ApiError::bad_request(
            "invalid_coordinates",
            "Pointer coordinates must be finite numbers.",
        ));
    }
    let x = x.clamp(0.0, VIEWPORT_WIDTH as f64);
    let y = y.clamp(0.0, VIEWPORT_HEIGHT as f64);
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    session
        .move_pointer_human(x, y)
        .await
        .map_err(browser_error)?;
    Ok(json!({"moved": true, "cursor": {"x": x, "y": y}}))
}

pub async fn browser_drag(
    agent_id: &str,
    from_x: f64,
    from_y: f64,
    to_x: f64,
    to_y: f64,
) -> Result<Value, ApiError> {
    if ![from_x, from_y, to_x, to_y]
        .iter()
        .all(|value| value.is_finite())
    {
        return Err(ApiError::bad_request(
            "invalid_coordinates",
            "Drag coordinates must be finite numbers.",
        ));
    }
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    session
        .move_mouse_human(from_x, from_y, 0)
        .await
        .map_err(browser_error)?;
    let pause = rand::thread_rng().gen_range(40..130);
    tokio::time::sleep(Duration::from_millis(pause)).await;
    session
        .cdp
        .command(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mousePressed",
                "x": from_x,
                "y": from_y,
                "button": "left",
                "buttons": 1,
                "clickCount": 1
            }),
        )
        .await
        .map_err(browser_error)?;
    session
        .move_mouse_human(to_x, to_y, 1)
        .await
        .map_err(browser_error)?;
    let release_pause = rand::thread_rng().gen_range(50..140);
    tokio::time::sleep(Duration::from_millis(release_pause)).await;
    session
        .cdp
        .command(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mouseReleased",
                "x": to_x,
                "y": to_y,
                "button": "left",
                "buttons": 0,
                "clickCount": 1
            }),
        )
        .await
        .map_err(browser_error)?;
    session.settle().await;
    let mut result = session.snapshot().await.map_err(browser_error)?;
    result["dragged_from"] = json!({"x": from_x.round(), "y": from_y.round()});
    result["dragged_to"] = json!({"x": to_x.round(), "y": to_y.round()});
    Ok(result)
}

pub async fn browser_screenshot(
    state: &AppState,
    agent_id: &str,
    run_id: &str,
    full_page: bool,
    project_id: Option<&str>,
    actor: &str,
) -> Result<Value, ApiError> {
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    let artifact = save_screenshot(state, &session, full_page, project_id, run_id, actor).await?;
    let info = session
        .cdp
        .evaluate("({url: location.href, title: document.title || ''})")
        .await
        .unwrap_or(Value::Null);
    Ok(json!({
        "url": info.get("url").cloned().unwrap_or(Value::Null),
        "title": info.get("title").cloned().unwrap_or(Value::Null),
        "full_page": full_page,
        "screenshot_artifact_id": artifact["id"].clone(),
        "screenshot_download_url": artifact["download_url"].clone(),
        "size_bytes": artifact["size_bytes"].clone(),
        "untrusted_page_content": true
    }))
}

pub async fn browser_video(
    state: &AppState,
    agent_id: &str,
    run_id: &str,
    action: &str,
    project_id: Option<&str>,
    actor: &str,
) -> Result<Value, ApiError> {
    let handle = session_for(agent_id).await?;
    let session = handle.lock().await;
    match action {
        "start" => {
            if session.cdp.recording.swap(true, Ordering::SeqCst) {
                return Err(ApiError::conflict(
                    "browser_already_recording",
                    "A video recording is already in progress.",
                ));
            }
            let _ = session.take_frames().await;
            let started = session
                .cdp
                .command(
                    "Page.startScreencast",
                    json!({
                        "format": "jpeg",
                        "quality": 70,
                        "maxWidth": VIEWPORT_WIDTH,
                        "maxHeight": VIEWPORT_HEIGHT,
                        "everyNthFrame": 1
                    }),
                )
                .await;
            if let Err(message) = started {
                session.cdp.recording.store(false, Ordering::SeqCst);
                return Err(browser_error(message));
            }
            Ok(json!({"recording": true, "action": "start"}))
        }
        "stop" => {
            if !session.cdp.recording.swap(false, Ordering::SeqCst) {
                return Err(ApiError::conflict(
                    "browser_not_recording",
                    "No video recording is in progress.",
                ));
            }
            let _ = session.cdp.command("Page.stopScreencast", json!({})).await;
            let mut frames = session.take_frames().await;
            if frames.is_empty()
                && let Ok(bytes) = session.capture_screenshot(false, "jpeg", Some(70)).await
            {
                frames.push(ScreencastFrame {
                    at: Instant::now(),
                    bytes,
                });
            }
            if frames.is_empty() {
                return Err(ApiError::service_unavailable(
                    "video_failed",
                    "No video frames were recorded.",
                ));
            }
            let ffmpeg = find_ffmpeg().ok_or_else(|| {
                ApiError::service_unavailable(
                    "ffmpeg_unavailable",
                    "No ffmpeg runtime was found. Install ffmpeg or set AGENT_OS_FFMPEG_PATH to record video.",
                )
            })?;
            let (bytes, duration_ms, frame_count) = encode_video(&ffmpeg, &frames)
                .await
                .map_err(|message| ApiError::service_unavailable("video_failed", message))?;
            let name = format!(
                "browser-video-{}.webm",
                chrono::Utc::now().format("%Y%m%d-%H%M%S")
            );
            let artifact = artifacts::store_bytes(
                state,
                &name,
                &bytes,
                "video/webm",
                project_id,
                Some(run_id),
                actor,
            )
            .await?;
            let info = session
                .cdp
                .evaluate("({url: location.href, title: document.title || ''})")
                .await
                .unwrap_or(Value::Null);
            Ok(json!({
                "recording": false,
                "action": "stop",
                "url": info.get("url").cloned().unwrap_or(Value::Null),
                "title": info.get("title").cloned().unwrap_or(Value::Null),
                "duration_ms": duration_ms,
                "frame_count": frame_count,
                "video_artifact_id": artifact["id"].clone(),
                "video_download_url": artifact["download_url"].clone(),
                "size_bytes": artifact["size_bytes"].clone(),
                "untrusted_page_content": true
            }))
        }
        _ => Err(ApiError::bad_request(
            "invalid_video_action",
            "`action` must be start or stop.",
        )),
    }
}

pub async fn browser_close(agent_id: &str) -> Result<Value, ApiError> {
    Ok(json!({"closed": close_session(agent_id).await}))
}

fn browser_use_paths(state: &AppState) -> Result<(PathBuf, PathBuf), ApiError> {
    let python = std::env::var_os("AGENT_OS_BROWSER_USE_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            state
                .config
                .data_dir
                .join("browser-use-venv")
                .join("bin")
                .join("python")
        });
    let script = std::env::var_os("AGENT_OS_BROWSER_USE_SCRIPT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("services").join("browser_use_runner.py"));
    if !python.is_file() || !script.is_file() {
        return Err(ApiError::service_unavailable(
            "browser_use_unavailable",
            "browser-use is not installed. Run: uv venv data/browser-use-venv && uv pip install --python data/browser-use-venv/bin/python browser-use",
        ));
    }
    Ok((python, script))
}

/// Main browser tool: run one browser-use task on the shared live Chrome page.
/// The sidecar attaches over CDP to the same page, so cookies, the profile,
/// the network policy proxy, and the live view all stay shared.
#[allow(clippy::too_many_arguments)]
pub async fn browser_use(
    state: &AppState,
    agent_id: &str,
    run_id: &str,
    task_id: &str,
    url: Option<&str>,
    task: &str,
    max_steps: Option<u32>,
    allow_private: bool,
    project_id: Option<&str>,
    actor: &str,
) -> Result<Value, ApiError> {
    let task = task.trim();
    if task.is_empty() {
        return Err(ApiError::bad_request("missing_task", "`task` is required."));
    }
    if let Some(url) = url.map(str::trim).filter(|value| !value.is_empty()) {
        browser_open(
            state,
            agent_id,
            run_id,
            task_id,
            url,
            allow_private,
            project_id,
            actor,
        )
        .await?;
    }
    let handle = {
        let map = sessions().lock().await;
        map.get(agent_id).map(|entry| entry.session.clone())
    };
    let handle = match handle {
        Some(handle) => Some(handle),
        None => restore_session(state, agent_id).await,
    };
    let Some(handle) = handle else {
        return Err(ApiError::bad_request(
            "browser_not_open",
            "No browser page is open. Give a start `url` or call browser.open first.",
        ));
    };
    let (python, script) = browser_use_paths(state)?;
    let agent = agents::require_agent(&state.pool, agent_id).await?;
    let model = crate::providers::resolve_model(state, &agent.model_policy)
        .await
        .map_err(|message| {
            ApiError::service_unavailable("browser_use_model_unavailable", message)
        })?;
    if !matches!(
        model.kind.as_str(),
        "openai" | "openrouter" | "openai_compatible" | "ollama" | "llama_cpp"
    ) {
        return Err(ApiError::bad_request(
            "browser_use_unsupported_model",
            "browser.use supports OpenAI-compatible providers only.",
        ));
    }
    let cdp_url = {
        let session = handle.lock().await;
        format!("http://127.0.0.1:{}", session.port)
    };
    let steps = max_steps.unwrap_or(20).clamp(1, 100);
    let config = json!({
        "task": task,
        "cdp_url": cdp_url,
        "base_url": model.base_url,
        "api_key": model.api_key.clone().unwrap_or_default(),
        "model": model.model_name,
        "max_steps": steps,
        "timeout": 600,
        "extra": agent.instructions.chars().take(1200).collect::<String>()
    });
    let mut child = Command::new(&python)
        .arg(&script)
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| {
            ApiError::service_unavailable(
                "browser_use_failed",
                format!("Could not start browser-use: {error}"),
            )
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.to_string().as_bytes()).await;
    }
    let output = tokio::time::timeout(Duration::from_secs(660), child.wait_with_output())
        .await
        .map_err(|_| {
            ApiError::service_unavailable(
                "browser_use_timeout",
                "browser-use did not finish in time.",
            )
        })?
        .map_err(|error| {
            ApiError::service_unavailable(
                "browser_use_failed",
                format!("browser-use failed: {error}"),
            )
        })?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let marker = "AGENT_OS_RESULT ";
    let Some(line) = stdout.lines().rev().find(|line| line.starts_with(marker)) else {
        return Err(ApiError::service_unavailable(
            "browser_use_failed",
            format!(
                "browser-use returned no result. {}\n{}",
                truncate(stdout.trim(), 500),
                truncate(stderr.trim(), 900)
            ),
        ));
    };
    let report: Value = serde_json::from_str(line.trim_start_matches(marker)).map_err(|error| {
        ApiError::service_unavailable(
            "browser_use_failed",
            format!("browser-use returned invalid JSON: {error}"),
        )
    })?;
    let session = handle.lock().await;
    let snapshot = session.snapshot().await.unwrap_or(Value::Null);
    let result_url = snapshot.get("url").cloned().unwrap_or(Value::Null);
    if let Some(url) = result_url.as_str() {
        save_session_state(&state.config.data_dir, agent_id, url).await;
    }
    let mut result = json!({
        "ok": report.get("ok").and_then(Value::as_bool).unwrap_or(false),
        "result": report.get("final_result").cloned().unwrap_or(Value::Null),
        "steps": report.get("steps").cloned().unwrap_or(Value::Null),
        "errors": report.get("errors").cloned().unwrap_or_else(|| json!([])),
        "url": result_url,
        "title": snapshot.get("title").cloned().unwrap_or(Value::Null),
        "untrusted_page_content": true
    });
    if let Some(error) = report.get("error") {
        result["error"] = error.clone();
    }
    Ok(result)
}

struct KeyDefinition {
    key: &'static str,
    code: &'static str,
    virtual_key: i64,
    text: Option<&'static str>,
}

fn key_definition(key: &str) -> Option<KeyDefinition> {
    let (key, code, virtual_key, text) = match key {
        "Enter" | "Return" => ("Enter", "Enter", 13, Some("\r")),
        "Tab" => ("Tab", "Tab", 9, None),
        "Escape" | "Esc" => ("Escape", "Escape", 27, None),
        "Backspace" => ("Backspace", "Backspace", 8, None),
        "Delete" => ("Delete", "Delete", 46, None),
        "Space" | " " => (" ", "Space", 32, Some(" ")),
        "ArrowUp" => ("ArrowUp", "ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", "ArrowDown", 40, None),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", "ArrowRight", 39, None),
        "Home" => ("Home", "Home", 36, None),
        "End" => ("End", "End", 35, None),
        "PageUp" => ("PageUp", "PageUp", 33, None),
        "PageDown" => ("PageDown", "PageDown", 34, None),
        _ => return None,
    };
    Some(KeyDefinition {
        key,
        code,
        virtual_key,
        text,
    })
}

async fn dispatch_key(cdp: &CdpClient, key: &str) -> Result<(), String> {
    let Some(def) = key_definition(key) else {
        return Err(format!(
            "Unsupported key `{key}`. Use Enter, Tab, Escape, Backspace, Delete, Space, ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Home, End, PageUp, or PageDown."
        ));
    };
    let mut down = json!({
        "type": "keyDown",
        "key": def.key,
        "code": def.code,
        "windowsVirtualKeyCode": def.virtual_key,
        "nativeVirtualKeyCode": def.virtual_key
    });
    if let Some(text) = def.text {
        down["text"] = json!(text);
    }
    cdp.command("Input.dispatchKeyEvent", down).await?;
    cdp.command(
        "Input.dispatchKeyEvent",
        json!({
            "type": "keyUp",
            "key": def.key,
            "code": def.code,
            "windowsVirtualKeyCode": def.virtual_key,
            "nativeVirtualKeyCode": def.virtual_key
        }),
    )
    .await?;
    Ok(())
}

fn resample_frames(frames: &[ScreencastFrame]) -> Vec<&[u8]> {
    let mut sampled: Vec<&[u8]> = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        let start = frame.at;
        let end = if index + 1 < frames.len() {
            frames[index + 1].at
        } else {
            start + Duration::from_millis(500)
        };
        let seconds = end
            .saturating_duration_since(start)
            .as_secs_f64()
            .clamp(0.0, 8.0);
        let count = ((seconds * VIDEO_FPS as f64).ceil() as usize).clamp(1, VIDEO_FPS as usize * 8);
        for _ in 0..count {
            sampled.push(frame.bytes.as_slice());
            if sampled.len() >= MAX_VIDEO_FRAMES {
                return sampled;
            }
        }
    }
    sampled
}

async fn encode_video(
    ffmpeg: &Path,
    frames: &[ScreencastFrame],
) -> Result<(Vec<u8>, u64, usize), String> {
    let sampled = resample_frames(frames);
    if sampled.is_empty() {
        return Err("No video frames were recorded.".to_owned());
    }
    let output_path = std::env::temp_dir().join(format!("agent-os-video-{}.webm", new_id()));
    let output_arg = output_path.to_string_lossy().to_string();
    let mut command = Command::new(ffmpeg);
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "image2pipe",
            "-c:v",
            "mjpeg",
            "-framerate",
            &VIDEO_FPS.to_string(),
            "-i",
            "pipe:0",
            "-c:v",
            "libvpx-vp9",
            "-b:v",
            "0",
            "-crf",
            "45",
            "-deadline",
            "realtime",
            "-cpu-used",
            "5",
            "-an",
            &output_arg,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not start ffmpeg: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Could not open ffmpeg input.".to_owned())?;
    for frame in &sampled {
        if stdin.write_all(frame).await.is_err() {
            break;
        }
    }
    drop(stdin);
    let output = child
        .wait_with_output()
        .await
        .map_err(|error| format!("Could not wait for ffmpeg: {error}"))?;
    if !output.status.success() {
        let _ = tokio::fs::remove_file(&output_path).await;
        return Err(format!(
            "ffmpeg could not encode the video: {}",
            truncate(&String::from_utf8_lossy(&output.stderr), 400)
        ));
    }
    let bytes = tokio::fs::read(&output_path)
        .await
        .map_err(|error| format!("Could not read the recorded video: {error}"))?;
    let _ = tokio::fs::remove_file(&output_path).await;
    let duration_ms = (sampled.len() as u64 * 1000) / VIDEO_FPS as u64;
    Ok((bytes, duration_ms, sampled.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_lookup_accepts_known_keys_only() {
        assert_eq!(key_definition("Enter").map(|key| key.virtual_key), Some(13));
        assert_eq!(key_definition("Space").map(|key| key.code), Some("Space"));
        assert!(key_definition("F13").is_none());
    }

    #[tokio::test]
    async fn stale_profile_browser_is_stopped_before_launch() {
        let dir = std::env::temp_dir().join(format!("agent-os-stale-profile-{}", new_id()));
        tokio::fs::create_dir_all(&dir).await.expect("profile dir");
        let mut child = Command::new("python3")
            .args(["-c", "import time; time.sleep(30)"])
            .arg(format!("--user-data-dir={}", dir.display()))
            .spawn()
            .expect("start fake browser");
        let pid = child.id().expect("pid");
        tokio::time::sleep(Duration::from_millis(150)).await;
        stop_stale_profile_browsers(&dir).await;
        let status = child.try_wait().expect("try_wait");
        if status.is_none() {
            let _ = child.kill().await;
            panic!("fake browser process {pid} was not stopped");
        }
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[test]
    fn human_mouse_path_is_curved_and_ends_at_target() {
        let mut rng = rand::thread_rng();
        let from = (100.0, 100.0);
        let to = (900.0, 700.0);
        let path = human_path(from, to, &mut rng);
        assert!(path.len() >= 12);
        let last = path.last().expect("path has a last point");
        assert_eq!((last.0, last.1), to);
        let distance = (to.0 - from.0).hypot(to.1 - from.1);
        let off_line = path.iter().take(path.len() - 1).any(|(x, y, _)| {
            let cross = (to.0 - from.0) * (y - from.1) - (to.1 - from.1) * (x - from.0);
            cross.abs() > 10.0 * distance / 100.0
        });
        assert!(off_line, "path should not be a straight line");
    }

    #[test]
    fn proxy_target_parsing_handles_hosts_and_ipv6() {
        assert_eq!(
            parse_host_port("accounts.spotify.com:443"),
            Some(("accounts.spotify.com".to_owned(), 443))
        );
        assert_eq!(
            parse_host_port("[2001:db8::1]:8443"),
            Some(("2001:db8::1".to_owned(), 8443))
        );
        assert_eq!(parse_host_port("missing-port"), None);
    }

    #[tokio::test]
    async fn proxy_blocks_private_ip_literals() {
        assert!(resolve_public_host("127.0.0.1", 80, false).await.is_err());
        assert!(
            resolve_public_host("169.254.169.254", 80, false)
                .await
                .is_err()
        );
        assert!(resolve_public_host("localhost", 80, false).await.is_err());
    }

    #[test]
    fn frame_resampling_keeps_pauses_and_caps_length() {
        let now = Instant::now();
        let frames = vec![
            ScreencastFrame {
                at: now,
                bytes: vec![1, 2, 3],
            },
            ScreencastFrame {
                at: now + Duration::from_secs(1),
                bytes: vec![4, 5, 6],
            },
        ];
        let sampled = resample_frames(&frames);
        assert_eq!(sampled.len(), 15);
        assert_eq!(sampled[0], &[1, 2, 3]);
        assert_eq!(sampled[14], &[4, 5, 6]);
    }

    /// Live check that uBlock Origin Lite loads in an agent profile and that the
    /// profile folder stays on disk after the browser closes. Run with:
    /// `cargo test -p agent-os-server browser::tests::live_ublock_extension_loads_in_agent_profile -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "requires Chromium and network access to download uBlock Origin Lite"]
    async fn live_ublock_extension_loads_in_agent_profile() {
        let Some(chromium) = find_chromium(None) else {
            eprintln!("skipping: no Chromium found");
            return;
        };
        let data = tempfile::tempdir().unwrap();
        let extension = crate::browser_extensions::ensure_ublock_extension(data.path())
            .await
            .expect("extension");
        let profile = data.path().join("browser-profiles").join("agent-test");
        let mut session =
            launch_session(&chromium, "example.com", &profile, Some(&extension), false)
                .await
                .expect("launch");
        let port_text = tokio::fs::read_to_string(profile.join("DevToolsActivePort"))
            .await
            .expect("DevTools port");
        let port: u16 = port_text
            .lines()
            .next()
            .and_then(|line| line.trim().parse().ok())
            .expect("DevTools port number");
        let mut found = false;
        for _ in 0..80 {
            if let Ok(targets) = fetch_targets(port).await
                && targets.iter().any(|target| {
                    target
                        .get("url")
                        .and_then(Value::as_str)
                        .is_some_and(|url| url.starts_with("chrome-extension://"))
                })
            {
                found = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(found, "uBlock Origin Lite extension target was not found");
        session.close().await;
        assert!(
            profile.join("Default").is_dir(),
            "the agent profile must stay on disk"
        );
    }

    /// Live check that a real sign-in page loads its own scripts and styles
    /// through the network-checking proxy. Run with:
    /// `cargo test -p agent-os-server browser::tests::live_external_page_loads -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "requires Chromium and network access"]
    async fn live_external_page_loads() {
        let Some(chromium) = find_chromium(None) else {
            eprintln!("skipping: no Chromium found");
            return;
        };
        let profile =
            std::env::temp_dir().join(format!("agent-os-browser-proxy-test-{}", new_id()));
        let mut session = launch_session(&chromium, "accounts.spotify.com", &profile, None, false)
            .await
            .expect("launch");
        session
            .navigate("https://accounts.spotify.com/")
            .await
            .expect("navigate");
        session.settle().await;
        let info = session.cdp.evaluate(PAGE_INFO_JS).await.expect("info");
        eprintln!("page info: {}", truncate(&info.to_string(), 600));
        let text = info["text"].as_str().unwrap_or("");
        assert!(!text.trim().is_empty(), "page has no visible text");
        let shot = session
            .capture_screenshot(false, "jpeg", Some(70))
            .await
            .expect("screenshot");
        assert!(shot.len() > 3000, "screenshot looks blank");
        session.close().await;
        let _ = std::fs::remove_dir_all(&profile);
    }

    /// Live check that Google's sign-in page accepts the browser. Run with:
    /// `cargo test -p agent-os-server browser::tests::live_google_signin_page_loads -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "requires Google Chrome, Xvfb, and network access"]
    async fn live_google_signin_page_loads() {
        let Some(chromium) = find_chromium(None) else {
            eprintln!("skipping: no Chrome found");
            return;
        };
        let profile = std::env::temp_dir().join(format!("agent-os-google-test-{}", new_id()));
        let mut session = launch_session(&chromium, "accounts.google.com", &profile, None, false)
            .await
            .expect("launch");
        session
            .navigate("https://accounts.google.com/")
            .await
            .expect("navigate");
        session.settle().await;
        let flags = session
            .cdp
            .evaluate("({webdriver: navigator.webdriver, ua: navigator.userAgent})")
            .await
            .unwrap_or(Value::Null);
        let info = session.cdp.evaluate(PAGE_INFO_JS).await.expect("info");
        eprintln!(
            "google page: {} flags: {}",
            truncate(&info.to_string(), 500),
            flags
        );
        let text = info["text"].as_str().unwrap_or("").to_lowercase();
        session.close().await;
        let _ = std::fs::remove_dir_all(&profile);
        assert_eq!(
            flags["webdriver"],
            json!(false),
            "navigator.webdriver must be false for Google sign-in"
        );
        assert!(
            !text.contains("may not be secure"),
            "Google blocked the browser as unsafe"
        );
    }

    /// Live check that the live stream pushes JPEG screencast frames. Run with:
    /// `cargo test -p agent-os-server browser::tests::live_stream_pushes_screencast_frames -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "requires Google Chrome and Xvfb"]
    async fn live_stream_pushes_screencast_frames() {
        let Some(chromium) = find_chromium(None) else {
            eprintln!("skipping: no Chrome found");
            return;
        };
        let profile = std::env::temp_dir().join(format!("agent-os-stream-test-{}", new_id()));
        let mut session = launch_session(&chromium, "example.com", &profile, None, false)
            .await
            .expect("launch");
        let html = "<html><body><h1>Stream test</h1></body></html>";
        let encoded = base64::engine::general_purpose::STANDARD.encode(html);
        session
            .navigate(&format!("data:text/html;base64,{encoded}"))
            .await
            .expect("navigate");
        let mut frames = session.cdp.subscribe_stream().await.expect("subscribe");
        let _ = session
            .cdp
            .evaluate("document.body.style.background = 'rgb(20, 120, 160)'")
            .await;
        let frame = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match frames.recv().await {
                    Ok(bytes) => break bytes,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => panic!("stream closed"),
                }
            }
        })
        .await
        .expect("screencast frame timeout");
        assert!(frame.len() > 1000, "screencast frame looks blank");
        session.cdp.unsubscribe_stream().await;
        session.close().await;
        let _ = std::fs::remove_dir_all(&profile);
    }

    /// Live check for the CDP engine against a local data URL. Run with:
    /// `cargo test -p agent-os-server browser::tests::live_chromium_interaction -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "requires a Chromium binary and ffmpeg"]
    async fn live_chromium_interaction() {
        let Some(chromium) = find_chromium(None) else {
            eprintln!("skipping: no Chromium found");
            return;
        };
        let profile = std::env::temp_dir().join(format!("agent-os-browser-test-{}", new_id()));
        let mut session = launch_session(&chromium, "example.com", &profile, None, false)
            .await
            .expect("launch");
        let html = r#"<html><body><h1 id="title">Hello</h1><input id="name" /><button id="go" onclick="document.getElementById('title').textContent = 'Clicked ' + document.getElementById('name').value">Go</button></body></html>"#;
        let encoded = base64::engine::general_purpose::STANDARD.encode(html);
        let url = format!("data:text/html;base64,{encoded}");
        session.navigate(&url).await.expect("navigate");
        let info = session.cdp.evaluate(PAGE_INFO_JS).await.expect("info");
        assert_eq!(info["title"], json!(""));
        let x = session
            .cdp
            .evaluate(
                "(() => { const r = document.getElementById('name').getBoundingClientRect(); return {x: r.left + r.width/2, y: r.top + r.height/2}; })()",
            )
            .await
            .expect("coords");
        session
            .click_at(x["x"].as_f64().unwrap(), x["y"].as_f64().unwrap())
            .await
            .expect("click input");
        session
            .cdp
            .command("Input.insertText", json!({"text": "Ada"}))
            .await
            .expect("type");
        let button = session
            .cdp
            .evaluate(
                "(() => { const r = document.getElementById('go').getBoundingClientRect(); return {x: r.left + r.width/2, y: r.top + r.height/2}; })()",
            )
            .await
            .expect("button coords");
        session
            .click_at(button["x"].as_f64().unwrap(), button["y"].as_f64().unwrap())
            .await
            .expect("click button");
        session.settle().await;
        let text = session
            .cdp
            .evaluate("document.getElementById('title').textContent")
            .await
            .expect("read title");
        assert_eq!(text, json!("Clicked Ada"));
        let shot = session
            .capture_screenshot(false, "png", None)
            .await
            .expect("screenshot");
        assert!(shot.len() > 100);
        session
            .cdp
            .command(
                "Page.startScreencast",
                json!({"format": "jpeg", "quality": 70}),
            )
            .await
            .expect("start screencast");
        session.cdp.recording.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(600)).await;
        session.cdp.recording.store(false, Ordering::SeqCst);
        let _ = session.cdp.command("Page.stopScreencast", json!({})).await;
        let frames = session.take_frames().await;
        assert!(!frames.is_empty(), "expected screencast frames");
        let ffmpeg = find_ffmpeg().expect("ffmpeg");
        let (video, duration_ms, _) = encode_video(&ffmpeg, &frames).await.expect("encode");
        assert!(video.len() > 100);
        assert!(duration_ms > 0);
        session.close().await;
        let _ = std::fs::remove_dir_all(&profile);
    }
}
