use anyhow::{bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

const CDP_BASE: &str = "http://127.0.0.1:9222";
static CDP_TAB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static CAPTCHA_INTERACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub fn set_captcha_interactive(v: bool) {
    CAPTCHA_INTERACTIVE.store(v, std::sync::atomic::Ordering::SeqCst);
}

pub fn find_chromium_exe() -> Option<PathBuf> {
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe".to_string(),
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe".to_string(),
        format!(r"{local_app}\Google\Chrome\Application\chrome.exe"),
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".to_string(),
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe".to_string(),
        r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe".to_string(),
        format!(r"{local_app}\Yandex\YandexBrowser\Application\browser.exe"),
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    // EdgeCore fallback
    if let Ok(entries) = std::fs::read_dir(r"C:\Program Files (x86)\Microsoft\EdgeCore") {
        for e in entries.flatten() {
            let p = e.path().join("msedge.exe");
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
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
    if is_browser_ready(client).await {
        return Ok("Встроенный движок готов (работает без внешнего браузера).".to_string());
    }

    crate::webview_host::ensure_started();
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if is_browser_ready(client).await {
            return Ok("Встроенный движок запущен (без внешнего браузера).".to_string());
        }
    }

    let exe = find_chromium_exe().context(
        "Встроенный WebView2 не ответил, а Chrome / Edge / Brave не найдены.",
    )?;

    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
    let profile_dir = PathBuf::from(local_app).join("device-price-finder-profile");
    let _ = std::fs::create_dir_all(&profile_dir);

    let mut cmd = Command::new(&exe);
    cmd.arg("--remote-debugging-port=9222")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--remote-allow-origins=*");
    for u in urls {
        cmd.arg(u);
    }
    cmd.spawn().context("Не удалось запустить браузер")?;

    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if is_browser_ready(client).await {
            return Ok(format!(
                "Браузер запущен ({}). Пройдите капчи и возвращайтесь в программу.",
                exe.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
    }

    bail!("Браузер запущен, но порт отладки 9222 не ответил. Закройте все окна этого профиля и попробуйте снова.");
}

async fn find_or_open_tab_ws(
    client: &Client,
    domain_substr: &str,
    fallback_url: &str,
) -> Result<String> {
    let tabs: Vec<Value> = client
        .get(format!("{CDP_BASE}/json/list"))
        .send()
        .await?
        .json()
        .await?;

    for t in &tabs {
        let typ = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let url = t.get("url").and_then(|v| v.as_str()).unwrap_or("");
        if typ == "page" && url.contains(domain_substr) {
            if let Some(ws) = t.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                return Ok(ws.to_string());
            }
        }
    }

    // Встроенный WebView2 работает в одной скрытой вкладке: НЕ вызываем /json/new, чтобы не плодить окна на панели задач!
    if !crate::webview_host::is_running() {
        if let Ok(resp) = client.put(format!("{CDP_BASE}/json/new?{fallback_url}")).send().await {
            if let Ok(created) = resp.json::<Value>().await {
                if let Some(ws) = created.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                    tokio::time::sleep(Duration::from_millis(2200)).await;
                    return Ok(ws.to_string());
                }
            }
        }
    }

    for t in &tabs {
        let typ = t.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if typ == "page" {
            if let Some(ws) = t.get("webSocketDebuggerUrl").and_then(|v| v.as_str()) {
                return Ok(ws.to_string());
            }
        }
    }

    bail!("Не удалось получить WebSocket URL вкладки")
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
        Duration::from_secs(10),
        eval_in_domain_inner(client, domain_substr, fallback_url, js_expr),
    )
    .await
    .context("CDP eval_in_domain timeout (10s)")?
}

async fn eval_in_domain_inner(
    client: &Client,
    domain_substr: &str,
    fallback_url: &str,
    js_expr: &str,
) -> Result<Value> {
    if crate::webview_host::is_running() {
        let tabs: Vec<Value> = client
            .get(format!("{CDP_BASE}/json/list"))
            .send()
            .await?
            .json()
            .await?;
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
    let ws_url = find_or_open_tab_ws(client, domain_substr, fallback_url).await?;
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .context("CDP WebSocket connect error")?;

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

    while let Some(msg) = ws.next().await {
        let msg = msg?;
        if let Message::Text(txt) = msg {
            let val: Value = serde_json::from_str(&txt)?;
            if val.get("id").and_then(|v| v.as_u64()) == Some(1) {
                if let Some(err) = val.pointer("/result/exceptionDetails") {
                    bail!("JS error: {err}");
                }
                return Ok(val
                    .pointer("/result/result/value")
                    .cloned()
                    .unwrap_or(Value::Null));
            }
        }
    }
    bail!("CDP соединение закрылось без ответа")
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
        if msg.contains("10053") || msg.contains("IO error") || msg.contains("WebSocket") || msg.contains("Connection reset") {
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
        && crate::webview_host::is_running()
        && CAPTCHA_INTERACTIVE.load(std::sync::atomic::Ordering::SeqCst)
    {
        if let Ok(solved) =
            wait_for_captcha_solved(client, domain_substr, target_url, js_extract).await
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
    crate::webview_host::show_window();
    let ws_url = find_or_open_tab_ws(client, domain_substr, target_url).await?;
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .context("CDP WebSocket connect error")?;

    let mut non_captcha_empty_ticks = 0u32;
    for step in 0..100u64 {
        tokio::time::sleep(Duration::from_millis(750)).await;
        if !crate::webview_host::is_visible() {
            break;
        }
        let eval = json!({
            "id": 5000 + step,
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
        let mut val_out = Value::Null;
        while let Some(msg) = ws.next().await {
            let Ok(msg) = msg else { break };
            if let Message::Text(txt) = msg {
                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                    if val.get("id").and_then(|v| v.as_u64()) == Some(5000 + step) {
                        val_out = val
                            .pointer("/result/result/value")
                            .cloned()
                            .unwrap_or(Value::Null);
                        break;
                    }
                }
            }
        }
        let is_cap = val_out.get("captcha").and_then(|v| v.as_bool()) == Some(true);
        if is_cap {
            non_captcha_empty_ticks = 0;
            continue;
        }
        let has_items = val_out
            .get("items")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        let no_res = val_out.get("noResults").and_then(|v| v.as_bool()) == Some(true);
        if has_items || no_res {
            crate::webview_host::hide_window();
            let blank = json!({
                "id": 9998,
                "method": "Page.navigate",
                "params": { "url": "about:blank" }
            });
            let _ = ws.send(Message::Text(blank.to_string().into())).await;
            return Ok(val_out);
        }
        non_captcha_empty_ticks += 1;
        if non_captcha_empty_ticks >= 10 {
            crate::webview_host::hide_window();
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
    let ws_url = find_or_open_tab_ws(client, domain_substr, target_url).await?;
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .context("CDP WebSocket connect error")?;

    let nav = json!({
        "id": 1,
        "method": "Page.navigate",
        "params": { "url": target_url }
    });
    ws.send(Message::Text(nav.to_string().into())).await?;

    // Ждём ответа Page.navigate
    while let Some(msg) = ws.next().await {
        let msg = msg?;
        if let Message::Text(txt) = msg {
            let val: Value = serde_json::from_str(&txt)?;
            if val.get("id").and_then(|v| v.as_u64()) == Some(1) {
                break;
            }
        }
    }

    // Опрашиваем страницу до 5.2 сек, пока появятся карточки или капча
    let mut last_val = Value::Null;
    for attempt in 0..13 {
        tokio::time::sleep(Duration::from_millis(if attempt == 0 { 900 } else { 400 })).await;

        let eval = json!({
            "id": 2 + attempt,
            "method": "Runtime.evaluate",
            "params": {
                "expression": js_extract,
                "awaitPromise": true,
                "returnByValue": true
            }
        });
        ws.send(Message::Text(eval.to_string().into())).await?;

        while let Some(msg) = ws.next().await {
            let msg = msg?;
            if let Message::Text(txt) = msg {
                let val: Value = serde_json::from_str(&txt)?;
                if val.get("id").and_then(|v| v.as_u64()) == Some(2 + attempt as u64) {
                    last_val = val
                        .pointer("/result/result/value")
                        .cloned()
                        .unwrap_or(Value::Null);
                    break;
                }
            }
        }

        if last_val.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
            crate::webview_host::show_window();
            return Ok(last_val);
        }
        if last_val.get("noResults").and_then(|v| v.as_bool()) == Some(true) {
            break;
        }
        if last_val
            .get("items")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
        {
            if crate::webview_host::is_running() {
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
    if crate::webview_host::is_running() {
        let blank = json!({
            "id": 999,
            "method": "Page.navigate",
            "params": { "url": "about:blank" }
        });
        let _ = ws.send(Message::Text(blank.to_string().into())).await;
    }

    Ok(last_val)
}
