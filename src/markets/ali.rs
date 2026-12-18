use crate::browser;
use crate::models::{Marketplace, Offer, SearchConfig};
use anyhow::{bail, Context, Result};
use reqwest::Client;
use serde_json::Value;

pub async fn search(client: &Client, query: &str, _cfg: &SearchConfig) -> Result<Vec<Offer>> {
    if browser::is_browser_ready(client).await {
        let search_url_price = format!(
            "https://aliexpress.ru/wholesale?SearchText={}&SortType=price_asc",
            urlencoding::encode(query)
        );
        let search_url_pop = format!(
            "https://aliexpress.ru/wholesale?SearchText={}",
            urlencoding::encode(query)
        );
        let js_dom = r#"(async () => {
            const t = document.title + ' ' + (document.body?.innerText || '').slice(0, 500);
            if (/captcha|проверка безопасности|security check|are you a robot|вы не робот|подтвердите, что вы не робот|punish|baxia/i.test(t) || location.href.includes('punish')) {
                return { captcha: true };
            }
            for (let i = 0; i < 6 && document.querySelectorAll('a[href*="/item/"]').length === 0; i++) {
                await new Promise(r => setTimeout(r, 200));
            }
            for (const y of [0, 800, 1600, 2400]) {
                window.scrollTo(0, y);
                await new Promise(r => setTimeout(r, 150));
            }
            window.scrollTo(0, 0);
            const pickImg = (root) => {
                const imgs = Array.from(root.querySelectorAll('img'));
                let best = '';
                let bestScore = -1;
                for (const i of imgs) {
                    const srcset = i.getAttribute('srcset') || i.getAttribute('data-srcset') || '';
                    const ssUrl = srcset ? srcset.split(',')[0].trim().split(/\s+/)[0] : '';
                    const u = i.currentSrc || i.getAttribute('src') || i.getAttribute('data-src') || i.getAttribute('data-lazy-src') || ssUrl || '';
                    if (!u || u.startsWith('data:') || /\.svg(\?|$)/i.test(u) || /badge|icon|logo|flag|sprite/i.test(u)) continue;
                    const r = i.getBoundingClientRect();
                    const area = (r.width || 0) * (r.height || 0);
                    const score = area > 0 ? area : 100;
                    if (score > bestScore) { bestScore = score; best = u; }
                }
                return best;
            };
            const isStrike = el => {
                let cur = el;
                for (let i = 0; i < 4 && cur; i++) {
                    if (cur.tagName === 'S' || cur.tagName === 'DEL') return true;
                    const st = getComputedStyle(cur);
                    if (st.textDecorationLine && st.textDecorationLine.includes('line-through')) return true;
                    cur = cur.parentElement;
                }
                return false;
            };
            const seen = new Set();
            const items = [];
            const links = Array.from(document.querySelectorAll('a[href*="/item/"]'));
            for (const a of links) {
                const href = (a.getAttribute('href') || '').split('?')[0];
                if (!href || seen.has(href)) continue;
                let card = (/₽/.test(a.innerText || '') && a.querySelectorAll('img').length > 0) ? a : null;
                if (!card) {
                    let cur = a.parentElement;
                    for (let k = 0; k < 7 && cur; k++, cur = cur.parentElement) {
                        const txt = cur.innerText || '';
                        const pLinks = cur.querySelectorAll('a[href*="/item/"]').length;
                        if (/₽/.test(txt) && pLinks <= 8) { card = cur; break; }
                    }
                }
                if (!card) continue;
                const imageUrl = pickImg(card);
                const text = (card.innerText || '').trim();
                const lines = text.split('\n').map(s => s.trim()).filter(Boolean);
                const priceCandidates = Array.from(card.querySelectorAll('span, div, b, strong, ins'))
                    .filter(el => {
                        if (el.children.length > 0) return false;
                        const t = (el.innerText || '').trim();
                        return /^\d[\d\s\u00a0]*(?:[.,]\d{1,2})?\s*₽$/.test(t) && !isStrike(el);
                    })
                    .map(el => {
                        const raw = (el.innerText || '').trim();
                        return {
                            t: raw,
                            n: parseInt(raw.replace(/[.,]\d{1,2}\s*₽?/, '').replace(/\D/g, ''), 10),
                            fs: parseFloat(getComputedStyle(el).fontSize) || 0
                        };
                    })
                    .filter(x => x.n > 0 && x.fs >= 13)
                    .sort((a, b) => b.fs - a.fs || a.n - b.n);
                const priceText = priceCandidates[0]?.t || lines.find(s => /^\d[\d\s\u00a0]*(?:[.,]\d{1,2})?\s*₽/.test(s)) || '';
                const title = lines.find(s => s.length > 8 && !/₽|руб|отзыв|купили|заказ|достав|бесплатн|^-\d+%$/i.test(s)) || '';
                const ratingText = lines.find(s => /^[1-5][.,]\d$/.test(s)) || '';
                const revText = lines.find(s => /отзыв|купили|заказ/i.test(s)) || '';
                const delivText = lines.find(s => /до\s*\d+\s*дн|бесплатно|достав/i.test(s)) || '';
                const html = card.innerHTML || '';
                const isCombo = /(?:^|\s)комбо|комбо-корзин|(?:^|\n)ко!(?:\n|$)/i.test(text)
                    || /one-price|combo|ко!/i.test(html)
                    || href.includes('/one-price');
                if (title && priceText) {
                    seen.add(href);
                    items.push({ href, title, imageUrl, priceText, ratingText, revText, delivText, isCombo });
                }
                if (items.length >= 45) break;
            }
            return { items };
        })()"#;

        let mut merged = Vec::new();
        let mut seen_urls = std::collections::HashSet::new();
        let mut last_err: Option<anyhow::Error> = None;
        for search_url in [search_url_price, search_url_pop] {
            let dom_val = match browser::navigate_and_eval(client, "aliexpress.ru", &search_url, js_dom).await {
                Ok(v) => v,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };
            if dom_val.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
                if merged.is_empty() {
                    bail!("нужно пройти капчу в окне браузера на AliExpress");
                }
                break;
            }
            for o in parse_ali_dom(&dom_val) {
                if seen_urls.insert(o.url.clone()) {
                    merged.push(o);
                }
            }
        }
        if merged.is_empty() {
            if let Some(e) = last_err {
                return Err(e);
            }
        }
        return Ok(merged);
    }

    let url = format!(
        "https://aliexpress.ru/aer-api/v1/search/search?SearchText={}&page=1",
        urlencoding::encode(query)
    );
    let mut req = client
        .get(&url)
        .header("Accept", "application/json")
        .header("Accept-Language", "ru-RU,ru;q=0.9")
        .header("Referer", "https://aliexpress.ru/");

    if let Ok(cookie) = std::env::var("ALI_COOKIE") {
        if !cookie.trim().is_empty() {
            req = req.header("Cookie", cookie);
        }
    }

    let resp = req.send().await.context("AliExpress: сетевая ошибка")?;
    let status = resp.status();
    if status.as_u16() == 403 || status.as_u16() == 429 {
        bail!("антибот ({status}) — проверьте, установлен ли Chromium-браузер, и повторите поиск");
    }
    if !status.is_success() {
        bail!("HTTP {status}");
    }

    let text = resp.text().await.context("AliExpress: ошибка чтения")?;
    if text.trim_start().starts_with('<') {
        bail!("нужна проверка — проверьте, установлен ли Chromium-браузер, и повторите поиск");
    }
    let json: Value = serde_json::from_str(&text).context("AliExpress: неверный JSON")?;
    Ok(parse_ali_json(&json))
}

fn parse_ali_dom(val: &Value) -> Vec<Offer> {
    let mut out = Vec::new();
    let Some(items) = val.get("items").and_then(|v| v.as_array()) else {
        return out;
    };
    for it in items {
        let href = it.get("href").and_then(|v| v.as_str()).unwrap_or("");
        let title = it.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let image_url = it.get("imageUrl").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let price_rub = parse_digits(it.get("priceText").and_then(|v| v.as_str()).unwrap_or(""));
        if href.is_empty() || title.is_empty() || price_rub == 0 {
            continue;
        }
        let url = if href.starts_with("http") {
            href.to_string()
        } else if href.starts_with("//") {
            format!("https:{href}")
        } else {
            format!("https://aliexpress.ru{href}")
        };
        let product_rating = it
            .get("ratingText")
            .and_then(|v| v.as_str())
            .and_then(|s| s.replace(',', ".").parse::<f32>().ok());
        let reviews_count = parse_digits(it.get("revText").and_then(|v| v.as_str()).unwrap_or("")) as u32;
        let deliv_raw = it.get("delivText").and_then(|v| v.as_str()).unwrap_or("").trim();
        let delivery_cost_rub = parse_delivery_cost(deliv_raw);
        let delivery_text = if deliv_raw.is_empty() {
            "доставка AliExpress".to_string()
        } else {
            deliv_raw.to_string()
        };

        let is_ali_combo = it.get("isCombo").and_then(|v| v.as_bool()).unwrap_or(false);

        let condition = crate::filter::detect_marketplace_condition(&title);
        out.push(Offer {
            marketplace: Marketplace::AliExpress,
            title,
            description: String::new(),
            image_url,
            price_rub,
            delivery_hours: parse_delivery_days(deliv_raw),
            delivery_cost_rub,
            delivery_text,
            product_rating,
            reviews_count,
            seller_name: "Магазин AliExpress".to_string(),
            seller_rating: None,
            ref_price_rub: None,
            discount_pct: None,
            is_ali_combo,
            condition,
            has_avito_delivery: None,
            location_text: None,
            url,
        });
    }
    out
}

fn parse_delivery_cost(s: &str) -> Option<u64> {
    let low = s.to_lowercase();
    if low.contains("бесплатн") {
        return Some(0);
    }
    let before_rub = low
        .split('₽')
        .next()
        .filter(|part| part.len() < low.len())
        .or_else(|| low.split("руб").next().filter(|part| part.len() < low.len()))?;
    let mut digits_rev = String::new();
    let mut started = false;
    for ch in before_rub.chars().rev() {
        if ch.is_ascii_digit() {
            started = true;
            digits_rev.push(ch);
        } else if started && (ch == ' ' || ch == '\u{00a0}' || ch == '\u{202f}') {
            continue;
        } else if started {
            break;
        }
    }
    let digits: String = digits_rev.chars().rev().collect();
    let num = digits.parse::<u64>().ok()?;
    if num > 0 { Some(num) } else { None }
}

fn parse_delivery_days(s: &str) -> Option<u32> {
    let low = s.to_lowercase();
    if !low.contains("дн") && !low.contains("ден") && !low.contains("day") {
        return None;
    }
    if let Some((_, rest)) = low.split_once("до ") {
        let d: String = rest
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(days) = d.parse::<u32>() {
            return Some(days.saturating_mul(24));
        }
    }
    None
}

fn parse_ali_json(json: &Value) -> Vec<Offer> {
    let mut out = Vec::new();
    let items = json
        .pointer("/data/products")
        .or_else(|| json.pointer("/products"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    for p in items {
        let title = p
            .get("title")
            .or_else(|| p.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let price_str = p
            .pointer("/price/minPrice")
            .or_else(|| p.pointer("/price/formatted"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let price_rub = parse_digits(price_str);
        if title.is_empty() || price_rub == 0 {
            continue;
        }
        let id = p.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
        let url = p
            .get("url")
            .and_then(|v| v.as_str())
            .map(|u| {
                if u.starts_with("http") {
                    u.to_string()
                } else {
                    format!("https://aliexpress.ru{u}")
                }
            })
            .unwrap_or_else(|| format!("https://aliexpress.ru/item/{id}.html"));

        let product_rating = p
            .get("rating")
            .and_then(|v| v.as_f64())
            .map(|r| r as f32)
            .filter(|&r| r > 0.0);
        let reviews_count = p
            .get("ordersCount")
            .or_else(|| p.get("reviewsCount"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;

        let condition = crate::filter::detect_marketplace_condition(&title);
        out.push(Offer {
            marketplace: Marketplace::AliExpress,
            title,
            description: String::new(),
            image_url: String::new(),
            price_rub,
            delivery_hours: None,
            delivery_cost_rub: None,
            delivery_text: "доставка AliExpress".to_string(),
            product_rating,
            reviews_count,
            seller_name: p
                .pointer("/store/name")
                .and_then(|v| v.as_str())
                .unwrap_or("Магазин AliExpress")
                .to_string(),
            seller_rating: None,
            ref_price_rub: None,
            discount_pct: None,
            is_ali_combo: false,
            condition,
            has_avito_delivery: None,
            location_text: None,
            url,
        });
    }
    out
}

fn parse_digits(s: &str) -> u64 {
    let int_part = s.split(|c| c == ',' || c == '.').next().unwrap_or(s);
    let digits: String = int_part.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}
