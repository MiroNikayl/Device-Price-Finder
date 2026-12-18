use anyhow::{bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

const CDP_BASE: &str = "http://127.0.0.1:9222";
const CDP_HTTP_TIMEOUT: Duration = Duration::from_secs(2);
const CDP_WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

static CDP_TAB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LAUNCH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static CAPTCHA_INTERACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);
static LAUNCHED_BROWSER: std::sync::Mutex<Option<Child>> = std::sync::Mutex::new(None);

pub fn set_captcha_interactive(v: bool) {
    CAPTCHA_INTERACTIVE.store(v, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(all(unix, not(target_os = "macos")))]
fn is_executable_file(p: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

pub fn find_chromium_exe() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let pf = std::env::var("PROGRAMFILES").unwrap_or_else(|_| r"C:\Program Files".to_string());
        let pf86 = std::env::var("PROGRAMFILES(X86)")
            .unwrap_or_else(|_| r"C:\Program Files (x86)".to_string());
        let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let mut candidates = vec![
            format!(r"{pf}\Google\Chrome\Application\chrome.exe"),
            format!(r"{pf86}\Google\Chrome\Application\chrome.exe"),
            format!(r"{pf86}\Microsoft\Edge\Application\msedge.exe"),
            format!(r"{pf}\Microsoft\Edge\Application\msedge.exe"),
            format!(r"{pf}\BraveSoftware\Brave-Browser\Application\brave.exe"),
        ];
        if !local_app.is_empty() {
            candidates.push(format!(r"{local_app}\Google\Chrome\Application\chrome.exe"));
            candidates.push(format!(r"{local_app}\Yandex\YandexBrowser\Application\browser.exe"));
        }
        for c in candidates {
            let p = PathBuf::from(c);
            if p.exists() {
                return Some(p);
            }
        }
        if let Ok(entries) = std::fs::read_dir(format!(r"{pf86}\Microsoft\EdgeCore")) {
            for e in entries.flatten() {
                let p = e.path().join("msedge.exe");
                if p.exists() {
                    return Some(p);
                }
            }
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        let candidates = [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ];
        for c in candidates {
            let p = PathBuf::from(c);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let names = [
            "google-chrome-stable",
            "google-chrome",
            "chromium",
            "chromium-browser",
            "ungoogled-chromium",
            "brave-browser",
            "brave",
            "microsoft-edge-stable",
            "microsoft-edge",
            "vivaldi-stable",
            "vivaldi",
            "yandex-browser-stable",
            "yandex-browser",
        ];
        let path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|v| std::env::split_paths(&v).collect())
            .unwrap_or_default();

        for name in names {
            for dir in &path_dirs {
                let p = dir.join(name);
                if is_executable_file(&p) {
                    return Some(p);
                }
            }
            for dir in ["/usr/bin", "/usr/local/bin", "/snap/bin"] {
                let p = PathBuf::from(dir).join(name);
                if is_executable_file(&p) {
                    return Some(p);
                }
            }
        }
        None
    }
}

fn browser_profile_dir(exe: &std::path::Path) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = exe;
        let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(base).join("device-price-finder-profile")
    }
    #[cfg(not(windows))]
    {
        if exe.starts_with("/snap/") {
            if let (Ok(home), Some(pkg)) = (std::env::var("HOME"), exe.file_name().and_then(|n| n.to_str())) {
                if !home.trim().is_empty() {
                    return PathBuf::from(home)
                        .join("snap")
                        .join(pkg)
                        .join("common")
                        .join("device-price-finder-profile");
                }
            }
        }
        if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("device-price-finder-profile");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home)
                    .join(".cache")
                    .join("device-price-finder-profile");
            }
        }
        PathBuf::from(".").join("device-price-finder-profile")
    }
}

fn is_blank_tab_url(url: &str) -> bool {
    url == "about:blank"
        || url.starts_with("chrome://newtab")
        || url.starts_with("edge://newtab")
        || url.starts_with("brave://newtab")
        || url.starts_with("vivaldi://newtab")
}

fn reap_or_kill_stale_child(kill_if_alive: bool) {
    let mut guard = LAUNCHED_BROWSER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut child) = guard.take() {
        match child.try_wait() {
            Ok(Some(_)) => {}
            _ if kill_if_alive => {
                let _ = child.kill();
                let _ = child.wait();
            }
            _ => {
                *guard = Some(child);
            }
        }
    }
}

fn has_live_launched_child() -> bool {
    let mut guard = LAUNCHED_BROWSER.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_mut() {
        Some(child) => match child.try_wait() {
            Ok(Some(_)) => {
                *guard = None;
                false
            }
            Ok(None) => true,
            Err(_) => {
                *guard = None;
                false
            }
        },
        None => false,
    }
}

pub async fn is_browser_ready(client: &Client) -> bool {
    client
        .get(format!("{CDP_BASE}/json/version"))
        .timeout(Duration::from_millis(800))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

pub async fn launch_verification_browser(client: &Client, urls: &[&str]) -> Result<String> {
    let _launch_guard = LAUNCH_LOCK.lock().await;

    if is_browser_ready(client).await {
        return Ok("Браузерный движок готов (CDP 127.0.0.1:9222).".to_string());
    }

    #[cfg(windows)]
    {
        crate::webview_host::ensure_started();
        for _ in 0..25 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if is_browser_ready(client).await {
                return Ok("Встроенный движок запущен (без внешнего браузера).".to_string());
            }
        }
    }

    let exe = find_chromium_exe().context(
        "Не найден Chrome / Chromium / Edge / Brave для запуска через CDP.",
    )?;

    reap_or_kill_stale_child(true);

    let profile_dir = browser_profile_dir(&exe);
    let _ = std::fs::create_dir_all(&profile_dir);

    let mut cmd = Command::new(&exe);
    cmd.arg("--remote-debugging-port=9222")
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-session-crashed-bubble")
        .arg("--hide-crash-restore-bubble")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if urls.is_empty() {
        cmd.arg("--start-minimized");
    }
    for u in urls {
        cmd.arg(u);
    }
    let child = cmd.spawn().context("Не удалось запустить браузер")?;
    {
        let mut guard = LAUNCHED_BROWSER.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(child);
    }

    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if is_browser_ready(client).await {
            if urls.is_empty() {
                minimize_browser(client).await;
            }
            return Ok(format!(
                "Браузер запущен ({}).",
                exe.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }

    reap_or_kill_stale_child(true);
    bail!("Браузер запущен, но порт отладки 9222 не ответил. Закройте окна этого профиля и попробуйте снова.");
}

async fn connect_cdp_ws(
    ws_url: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
> {
    let (ws, _) = tokio::time::timeout(
        CDP_WS_CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async(ws_url),
    )
    .await
    .context("CDP WebSocket connect timeout")?
    .context("CDP WebSocket connect error")?;
    Ok(ws)
}

async fn list_cdp_tabs(client: &Client) -> Result<Vec<Value>> {
    let tabs: Vec<Value> = client
        .get(format!("{CDP_BASE}/json/list"))
        .timeout(CDP_HTTP_TIMEOUT)
        .send()
        .await?
        .json()
        .await?;
    Ok(tabs)
}

async fn find_or_open_tab_ws(
    client: &Client,
    domain_substr: &str,
    fallback_url: &str,
    for_eval_in_domain: bool,
) -> Result<(String, bool)> {
    let tabs = list_cdp_tabs(client).await?;

    for t in &tabs {
        let typ = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let url = t.get("url").and_then(|v| v.as_str()).unwrap_or("");
        if typ == "page" && url.contains(domain_substr) {
            if let Some(ws) = t.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                return Ok((ws.to_string(), false));
            }
        }
    }

    // Встроенный WebView2 работает в одной скрытой вкладке: НЕ вызываем /json/new, чтобы не плодить окна!
    if !crate::webview_host::is_running() {
        for t in &tabs {
            let typ = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let url = t.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if typ == "page" && is_blank_tab_url(url) {
                if let Some(ws) = t.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                    return Ok((ws.to_string(), for_eval_in_domain));
                }
            }
        }

        let open_url = if for_eval_in_domain {
            urlencoding::encode(fallback_url).into_owned()
        } else {
            "about%3Ablank".to_string()
        };
        if let Ok(resp) = client
            .put(format!("{CDP_BASE}/json/new?{open_url}"))
            .timeout(CDP_HTTP_TIMEOUT)
            .send()
            .await
        {
            if let Ok(created) = resp.json::<Value>().await {
                if let Some(ws) = created.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                    if for_eval_in_domain {
                        tokio::time::sleep(Duration::from_millis(1600)).await;
                    }
                    return Ok((ws.to_string(), false));
                }
            }
        }
    }

    for t in &tabs {
        let typ = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if typ == "page" {
            if let Some(ws) = t.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                return Ok((ws.to_string(), for_eval_in_domain));
            }
        }
    }

    bail!("Не удалось получить WebSocket URL вкладки")
}

async fn read_cdp_response<S>(ws: &mut S, expected_id: u64, timeout: Duration) -> Result<Value>
where
    S: StreamExt<
            Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        > + Unpin,
{
    tokio::time::timeout(timeout, async {
        while let Some(msg) = ws.next().await {
            let msg = msg?;
            if let Message::Text(txt) = msg {
                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                    if val.get("id").and_then(|v| v.as_u64()) == Some(expected_id) {
                        if let Some(err) = val.get("error") {
                            bail!("CDP error: {err}");
                        }
                        if let Some(exc) = val.pointer("/result/exceptionDetails") {
                            bail!("JS exception: {exc}");
                        }
                        return Ok(val);
                    }
                }
            }
        }
        bail!("CDP соединение закрылось без ответа")
    })
    .await
    .context("CDP response timeout")?
}

/// Выполняет async JS внутри уже открытой вкладки домена (для fetch в контексте origin).
pub async fn eval_in_domain(
    client: &Client,
    domain_substr: &str,
    fallback_url: &str,
    js_expr: &str,
) -> Result<Value> {
    let _guard = CDP_TAB_LOCK.lock().await;
    tokio::time::timeout(
        Duration::from_secs(12),
        eval_in_domain_inner(client, domain_substr, fallback_url, js_expr),
    )
    .await
    .context("CDP eval_in_domain timeout (12s)")?
}

async fn eval_in_domain_inner(
    client: &Client,
    domain_substr: &str,
    fallback_url: &str,
    js_expr: &str,
) -> Result<Value> {
    if crate::webview_host::is_running() {
        let tabs = list_cdp_tabs(client).await?;
        let on_domain = tabs.iter().any(|t| {
            t.get("type").and_then(|v| v.as_str()) == Some("page")
                && t.get("url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .contains(domain_substr)
        });
        if !on_domain {
            return Ok(Value::Null);
        }
    }

    let (ws_url, needs_nav) = find_or_open_tab_ws(client, domain_substr, fallback_url, true).await?;
    let mut ws = connect_cdp_ws(&ws_url).await?;

    if needs_nav {
        let nav = json!({
            "id": 900,
            "method": "Page.navigate",
            "params": { "url": fallback_url }
        });
        ws.send(Message::Text(nav.to_string().into())).await?;
        let _ = read_cdp_response(&mut ws, 900, Duration::from_secs(4)).await;
        tokio::time::sleep(Duration::from_millis(1400)).await;
    }

    let req = json!({
        "id": 1,
        "method": "Runtime.evaluate",
        "params": {
            "expression": js_expr,
            "awaitPromise": true,
            "returnByValue": true
        }
    });
    ws.send(Message::Text(req.to_string().into())).await?;

    let val = read_cdp_response(&mut ws, 1, Duration::from_secs(9)).await?;
    Ok(val
        .pointer("/result/result/value")
        .cloned()
        .unwrap_or(Value::Null))
}

async fn set_window_state_on_ws<S>(ws: &mut S, state: &str, bring_to_front: bool)
where
    S: SinkExt<Message>
        + StreamExt<
            Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>,
        > + Unpin,
{
    let get_win = json!({
        "id": 8001,
        "method": "Browser.getWindowForTarget",
        "params": {}
    });
    if ws.send(Message::Text(get_win.to_string().into())).await.is_err() {
        return;
    }

    let window_id = read_cdp_response(ws, 8001, Duration::from_millis(800))
        .await
        .ok()
        .and_then(|v| v.pointer("/result/windowId").and_then(|x| x.as_i64()));

    if let Some(wid) = window_id {
        let set_bounds = json!({
            "id": 8002,
            "method": "Browser.setWindowBounds",
            "params": {
                "windowId": wid,
                "bounds": { "windowState": state }
            }
        });
        if ws.send(Message::Text(set_bounds.to_string().into())).await.is_ok() {
            let _ = read_cdp_response(ws, 8002, Duration::from_millis(600)).await;
        }
    }

    if bring_to_front {
        let front = json!({
            "id": 8003,
            "method": "Page.bringToFront",
            "params": {}
        });
        if ws.send(Message::Text(front.to_string().into())).await.is_ok() {
            let _ = read_cdp_response(ws, 8003, Duration::from_millis(500)).await;
        }
    }
}

async fn set_browser_window_state(
    client: &Client,
    state: &str,
    bring_to_front: bool,
    prefer_domain: Option<&str>,
) {
    if crate::webview_host::is_running() {
        return;
    }
    let Ok(tabs) = list_cdp_tabs(client).await else {
        return;
    };
    let ws_url = prefer_domain
        .and_then(|dom| {
            tabs.iter().find_map(|t| {
                if t.get("type").and_then(|v| v.as_str()) == Some("page")
                    && t.get("url")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .contains(dom)
                {
                    t.get("webSocketDebuggerUrl").and_then(|v| v.as_str())
                } else {
                    None
                }
            })
        })
        .or_else(|| {
            tabs.iter().find_map(|t| {
                if t.get("type").and_then(|v| v.as_str()) == Some("page") {
                    t.get("webSocketDebuggerUrl").and_then(|v| v.as_str())
                } else {
                    None
                }
            })
        });
    let Some(ws_url) = ws_url else {
        return;
    };
    if let Ok(mut ws) = connect_cdp_ws(ws_url).await {
        set_window_state_on_ws(&mut ws, state, bring_to_front).await;
    }
}

#[allow(dead_code)]
pub async fn minimize_browser(client: &Client) {
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(160)).await;
        }
        set_browser_window_state(client, "minimized", false, None).await;
    }
}

#[allow(dead_code)]
pub async fn restore_browser(client: &Client) {
    set_browser_window_state(client, "normal", true, None).await;
}

#[allow(dead_code)]
pub async fn close_browser_if_launched(client: &Client) {
    let _launch_guard = LAUNCH_LOCK.lock().await;
    if !has_live_launched_child() {
        return;
    }

    if let Ok(resp) = client
        .get(format!("{CDP_BASE}/json/version"))
        .timeout(Duration::from_millis(800))
        .send()
        .await
    {
        if let Ok(val) = resp.json::<Value>().await {
            if let Some(ws_url) = val.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                if let Ok(mut ws) = connect_cdp_ws(ws_url).await {
                    let close_cmd = json!({
                        "id": 9999,
                        "method": "Browser.close",
                        "params": {}
                    });
                    let _ = ws.send(Message::Text(close_cmd.to_string().into())).await;
                }
            }
        }
    }

    for _ in 0..15 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if !has_live_launched_child() {
            return;
        }
    }

    reap_or_kill_stale_child(true);
}

#[allow(dead_code)]
pub fn close_browser_sync() {
    let mut g = LAUNCHED_BROWSER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut ch) = g.take() {
        if let Ok(Some(_)) = ch.try_wait() {
            return;
        }
        #[cfg(unix)]
        {
            let pid = ch.id().to_string();
            let sent = Command::new("kill")
                .args(["-TERM", &pid])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if sent {
                for _ in 0..8 {
                    std::thread::sleep(Duration::from_millis(80));
                    if let Ok(Some(_)) = ch.try_wait() {
                        return;
                    }
                }
            }
        }
        let _ = ch.kill();
        let _ = ch.wait();
    }
}

fn eval_result_has_ready_payload(val: &Value) -> bool {
    let has_items = val
        .get("items")
        .and_then(|v| v.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let has_api_jsons = val
        .get("apiJsons")
        .and_then(|v| v.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let no_res = val.get("noResults").and_then(|v| v.as_bool()) == Some(true);
    let out_of_stock = val.get("outOfStock").and_then(|v| v.as_bool()) == Some(true);
    has_items || has_api_jsons || no_res || out_of_stock
}

/// Переходит на URL поиска в браузере, ждёт рендера DOM и выполняет JS-парсер карточек.
pub async fn navigate_and_eval(
    client: &Client,
    domain_substr: &str,
    target_url: &str,
    js_extract: &str,
) -> Result<Value> {
    let _guard = CDP_TAB_LOCK.lock().await;
    let mut res = tokio::time::timeout(
        Duration::from_secs(25),
        navigate_and_eval_inner(client, domain_substr, target_url, js_extract),
    )
    .await
    .context("CDP navigate_and_eval timeout (25s)")?;
    if let Err(ref e) = res {
        let msg = format!("{e:#}");
        if msg.contains("10053")
            || msg.contains("IO error")
            || msg.contains("WebSocket")
            || msg.contains("Connection reset")
        {
            tokio::time::sleep(Duration::from_millis(350)).await;
            res = tokio::time::timeout(
                Duration::from_secs(25),
                navigate_and_eval_inner(client, domain_substr, target_url, js_extract),
            )
            .await
            .context("CDP navigate_and_eval timeout (25s)")?;
        }
    }
    let first = res?;

    if first.get("captcha").and_then(|v| v.as_bool()) == Some(true)
        && CAPTCHA_INTERACTIVE.load(std::sync::atomic::Ordering::SeqCst)
    {
        if let Ok(Ok(solved)) = tokio::time::timeout(
            Duration::from_secs(85),
            wait_for_captcha_solved(client, domain_substr, target_url, js_extract),
        )
        .await
        {
            return Ok(solved);
        }
    }

    Ok(first)
}

async fn wait_for_captcha_solved(
    client: &Client,
    domain_substr: &str,
    target_url: &str,
    js_extract: &str,
) -> Result<Value> {
    let using_wv2 = crate::webview_host::is_running();
    if using_wv2 {
        crate::webview_host::show_window();
    }
    let (ws_url, _) = find_or_open_tab_ws(client, domain_substr, target_url, false).await?;
    let mut ws = connect_cdp_ws(&ws_url).await?;
    if !using_wv2 {
        set_window_state_on_ws(&mut ws, "normal", true).await;
    }

    let mut non_captcha_empty_ticks = 0u32;
    for step in 0..100u64 {
        tokio::time::sleep(Duration::from_millis(750)).await;
        if using_wv2 && !crate::webview_host::is_visible() {
            break;
        }
        let req_id = 5000 + step;
        let eval = json!({
            "id": req_id,
            "method": "Runtime.evaluate",
            "params": {
                "expression": js_extract,
                "awaitPromise": true,
                "returnByValue": true
            }
        });
        if ws.send(Message::Text(eval.to_string().into())).await.is_err() {
            break;
        }
        let val_out = match read_cdp_response(&mut ws, req_id, Duration::from_secs(4)).await {
            Ok(v) => v
                .pointer("/result/result/value")
                .cloned()
                .unwrap_or(Value::Null),
            Err(_) => continue,
        };

        if val_out.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
            non_captcha_empty_ticks = 0;
            continue;
        }

        if eval_result_has_ready_payload(&val_out) {
            if using_wv2 {
                crate::webview_host::hide_window();
                let blank = json!({
                    "id": 9998,
                    "method": "Page.navigate",
                    "params": { "url": "about:blank" }
                });
                let _ = ws.send(Message::Text(blank.to_string().into())).await;
            } else {
                set_window_state_on_ws(&mut ws, "minimized", false).await;
            }
            return Ok(val_out);
        }

        non_captcha_empty_ticks += 1;
        if non_captcha_empty_ticks >= 10 {
            if using_wv2 {
                crate::webview_host::hide_window();
                let blank = json!({
                    "id": 9998,
                    "method": "Page.navigate",
                    "params": { "url": "about:blank" }
                });
                let _ = ws.send(Message::Text(blank.to_string().into())).await;
            } else {
                set_window_state_on_ws(&mut ws, "minimized", false).await;
            }
            return Ok(val_out);
        }
    }

    Ok(json!({ "captcha": true }))
}

async fn navigate_and_eval_inner(
    client: &Client,
    domain_substr: &str,
    target_url: &str,
    js_extract: &str,
) -> Result<Value> {
    let using_wv2 = crate::webview_host::is_running();
    let (ws_url, _) = find_or_open_tab_ws(client, domain_substr, target_url, false).await?;
    let mut ws = connect_cdp_ws(&ws_url).await?;

    let nav = json!({
        "id": 1,
        "method": "Page.navigate",
        "params": { "url": target_url }
    });
    ws.send(Message::Text(nav.to_string().into())).await?;
    let _ = read_cdp_response(&mut ws, 1, Duration::from_secs(6)).await?;

    let mut last_val = Value::Null;
    for attempt in 0..13u64 {
        tokio::time::sleep(Duration::from_millis(if attempt == 0 { 900 } else { 400 })).await;

        let req_id = 2 + attempt;
        let eval = json!({
            "id": req_id,
            "method": "Runtime.evaluate",
            "params": {
                "expression": js_extract,
                "awaitPromise": true,
                "returnByValue": true
            }
        });
        ws.send(Message::Text(eval.to_string().into())).await?;

        match read_cdp_response(&mut ws, req_id, Duration::from_secs(8)).await {
            Ok(v) => {
                last_val = v
                    .pointer("/result/result/value")
                    .cloned()
                    .unwrap_or(Value::Null);
            }
            Err(_) => continue,
        }

        if last_val.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
            if using_wv2 {
                crate::webview_host::show_window();
            }
            return Ok(last_val);
        }

        if eval_result_has_ready_payload(&last_val) {
            if using_wv2 {
                let blank = json!({
                    "id": 999,
                    "method": "Page.navigate",
                    "params": { "url": "about:blank" }
                });
                let _ = ws.send(Message::Text(blank.to_string().into())).await;
            }
            return Ok(last_val);
        }
    }

    if using_wv2 {
        let blank = json!({
            "id": 999,
            "method": "Page.navigate",
            "params": { "url": "about:blank" }
        });
        let _ = ws.send(Message::Text(blank.to_string().into())).await;
    }

    Ok(last_val)
}
