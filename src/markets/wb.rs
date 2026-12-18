use crate::browser;
use crate::models::{Marketplace, Offer, SearchConfig};
use anyhow::{bail, Result};
use reqwest::Client;
use serde_json::Value;

pub async fn search(client: &Client, query: &str, cfg: &SearchConfig) -> Result<Vec<Offer>> {
    // Забираем и sort=priceup (самые дешёвые), и sort=popular (релевантные)
    let api_price_url = format!(
        "https://search.wb.ru/exactmatch/ru/common/v7/search?ab_testing=false&appType=1&curr=rub&dest={}&query={}&resultset=catalog&sort=priceup&spp=30",
        cfg.location.wb_dest,
        urlencoding::encode(query)
    );
    let api_url = format!(
        "https://search.wb.ru/exactmatch/ru/common/v7/search?ab_testing=false&appType=1&curr=rub&dest={}&query={}&resultset=catalog&sort=popular&spp=30",
        cfg.location.wb_dest,
        urlencoding::encode(query)
    );

    if browser::is_browser_ready(client).await {
        let js_fetch = format!(
            r#"(async () => {{
                const fetchOne = async (u) => {{
                    try {{
                        const r = await fetch(u, {{ credentials: 'include' }});
                        if (!r.ok) return null;
                        return await r.json();
                    }} catch (_) {{ return null; }}
                }};
                const [priceJson, popJson] = await Promise.all([fetchOne({price_url}), fetchOne({pop_url})]);
                return {{ priceJson, popJson }};
            }})()"#,
            price_url = serde_json::to_string(&api_price_url)?,
            pop_url = serde_json::to_string(&api_url)?
        );
        if let Ok(val) = browser::eval_in_domain(client, "wildberries.ru", "https://www.wildberries.ru/", &js_fetch).await {
            let mut merged = Vec::new();
            let mut seen_urls = std::collections::HashSet::new();
            for key in ["priceJson", "popJson"] {
                if let Some(j) = val.get(key).filter(|v| !v.is_null()) {
                    for o in parse_wb_json(j) {
                        if seen_urls.insert(o.url.clone()) {
                            merged.push(o);
                        }
                    }
                }
            }
            if !merged.is_empty() {
                return Ok(merged);
            }
        }

        let js_dom_body = r#"(async () => {
            const txt = document.body ? document.body.innerText : '';
            if (/почти готово|captcha|доступ ограничен/i.test(document.title + ' ' + txt.slice(0, 400))) {
                return { captcha: true };
            }
            window.scrollTo(0, 1200);
            await new Promise(r => setTimeout(r, 120));
            window.scrollTo(0, 0);
            const pickImg = (root) => {
                const imgs = Array.from(root.querySelectorAll('img'));
                let best = '';
                let bestScore = -1;
                for (const i of imgs) {
                    const srcset = i.getAttribute('srcset') || i.getAttribute('data-srcset') || '';
                    const ssUrl = srcset ? srcset.split(',')[0].trim().split(/\s+/)[0] : '';
                    const u = i.currentSrc || i.getAttribute('src') || i.getAttribute('data-src') || i.getAttribute('data-lazy-src') || ssUrl || '';
                    if (!u || u.startsWith('data:') || /\.svg(\?|$)/i.test(u) || /serviceBadge|badge|icon|logo|flag|sprite/i.test(u)) continue;
                    const r = i.getBoundingClientRect();
                    const area = (r.width || 0) * (r.height || 0);
                    const score = area > 0 ? area : 100;
                    if (score > bestScore) { bestScore = score; best = u; }
                }
                return best;
            };
            const cards = Array.from(document.querySelectorAll('article[data-nm-id], .product-card[data-nm-id], article.product-card'));
            if (cards.length > 0) {
                const items = cards.slice(0, 40).map(c => {
                        const a = c.querySelector('a.product-card__link, a[href*="/catalog/"]');
                        const href = a ? (a.getAttribute('href') || '') : '';
                        const idMatch = href.match(/\/catalog\/(\d+)\//);
                        const id = c.getAttribute('data-nm-id') || (idMatch ? idMatch[1] : '');
                        const imageUrl = pickImg(c);
                        const brand = (c.querySelector('.product-card__brand')?.innerText || '').trim();
                        const name = (c.querySelector('.product-card__name')?.innerText || a?.getAttribute('aria-label') || '').replace(/^\s*\/\s*/, '').trim();
                        const lines = (c.innerText || '').split('\n').map(s => s.trim()).filter(Boolean);
                        const fallbackTitle = lines.find(s => s.length > 8 && !/₽|отзыв|завтра|послезавтра|сегодня|-\d+%/i.test(s)) || '';
                        const title = ((brand + ' ' + name).trim() || fallbackTitle).trim();
                        const priceEl = c.querySelector('.price__lower-price, ins.price__lower-price, ins, .price__wrap');
                        const priceText = (priceEl?.innerText || lines.find(s => /\d[\d\s\u00a0]*₽/.test(s)) || '').trim();
                        const ratingText = (c.querySelector('.address-rate-mini')?.innerText || lines.find(s => /^[1-5][.,]\d$/.test(s)) || '').trim();
                        const revText = (c.querySelector('.product-card__count')?.innerText || lines.find(s => /оцен|отзыв/i.test(s)) || '').trim();
                        const delivText = (
                            lines.find(s => /(?:завтра|послезавтра|сегодня|\d+\s*(?:янв|фев|мар|апр|мая|июн|июл|авг|сен|окт|ноя|дек))/i.test(s))
                            || c.querySelector('.product-card__delivery')?.innerText
                            || ''
                        ).replace(/\s+/g, ' ').trim();
                        return { id, title, description: name || fallbackTitle, imageUrl, priceText, ratingText, revText, delivText, deliveryHours: 0 };
                    });
                try {
                    const ids = items.map(x => x.id).filter(Boolean).join(';');
                    if (ids) {
                        const r = await fetch('https://card.wb.ru/cards/v2/detail?appType=1&curr=rub&dest=' + wbDest + '&nm=' + ids, { credentials: 'include' });
                        if (r.ok) {
                            const j = await r.json();
                            const byId = new Map((j?.data?.products || []).map(p => [String(p.id), p]));
                            for (const it of items) {
                                const p = byId.get(String(it.id));
                                if (p && (p.time1 || p.time2)) {
                                    it.deliveryHours = (p.time1 || 0) + (p.time2 || 0);
                                }
                            }
                        }
                    }
                } catch (_) {}
                return { cardsCount: cards.length, items };
            }
            const links = Array.from(document.querySelectorAll('a[href*="/detail.aspx"]'));
            const seen = new Set();
            const items = [];
            for (const a of links) {
                const href = a.getAttribute('href') || '';
                const m = href.match(/\/catalog\/(\d+)\//);
                if (!m || seen.has(m[1])) continue;
                const card = a.closest('article, div[class*="card"]') || a.parentElement;
                if (!card) continue;
                const lines = (card.innerText || '').split('\n').map(s => s.trim()).filter(Boolean);
                const priceText = lines.find(s => /₽/.test(s)) || '';
                const title = (a.getAttribute('aria-label') || lines.find(s => s.length > 8 && !/₽|отзыв|достав/i.test(s)) || '').trim();
                const imageUrl = pickImg(card);
                const delivText = lines.find(s => /^(?:завтра|послезавтра|сегодня|\d+\s*(?:янв|фев|мар|апр|мая|июн|июл|авг|сен|окт|ноя|дек))/i.test(s)) || '';
                if (title && priceText) {
                    seen.add(m[1]);
                    items.push({ id: m[1], title, description: '', imageUrl, priceText, ratingText: '', revText: '', delivText });
                }
                if (items.length >= 40) break;
            }
            return { items, debugTitle: document.title, debugLen: (document.body?.innerText || '').length, debugLinks: links.length };
        })()"#;

        let js_dom = format!("(() => {{ const wbDest = {}; return {}; }})()", cfg.location.wb_dest, js_dom_body);
        let search_url_price = format!(
            "https://www.wildberries.ru/catalog/0/search.aspx?search={}&sort=priceup",
            urlencoding::encode(query)
        );
        let search_url_pop = format!(
            "https://www.wildberries.ru/catalog/0/search.aspx?search={}&sort=popular",
            urlencoding::encode(query)
        );

        let mut merged = Vec::new();
        let mut seen_urls = std::collections::HashSet::new();
        let mut last_err: Option<anyhow::Error> = None;

        for search_url in [search_url_price, search_url_pop] {
            let dom_val = match browser::navigate_and_eval(client, "wildberries.ru", &search_url, &js_dom).await {
                Ok(v) => v,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };
            if dom_val.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
                if merged.is_empty() {
                    bail!("нужно пройти проверку в окне браузера на Wildberries");
                }
                break;
            }
            for o in parse_wb_dom(&dom_val) {
                if seen_urls.insert(o.url.clone()) {
                    merged.push(o);
                }
            }
        }

        if merged.is_empty() {
            if let Some(e) = last_err {
                return Err(e);
            }
            bail!("товары не найдены");
        }
        return Ok(merged);
    }

    let (r_price, r_pop) = tokio::join!(
        client
            .get(&api_price_url)
            .header("Accept", "application/json")
            .header("Origin", "https://www.wildberries.ru")
            .header("Referer", "https://www.wildberries.ru/")
            .send(),
        client
            .get(&api_url)
            .header("Accept", "application/json")
            .header("Origin", "https://www.wildberries.ru")
            .header("Referer", "https://www.wildberries.ru/")
            .send()
    );

    let mut merged = Vec::new();
    let mut seen_urls = std::collections::HashSet::new();
    for res in [r_price, r_pop] {
        if let Ok(resp) = res {
            if resp.status().is_success() {
                if let Ok(json) = resp.json::<Value>().await {
                    for o in parse_wb_json(&json) {
                        if seen_urls.insert(o.url.clone()) {
                            merged.push(o);
                        }
                    }
                }
            }
        }
    }
    if !merged.is_empty() {
        return Ok(merged);
    }
    bail!("не удалось получить выдачу — проверьте, установлен ли Chromium-браузер, и повторите поиск")
}

fn parse_wb_json(json: &Value) -> Vec<Offer> {
    let products = json
        .pointer("/data/products")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for p in products {
        let id = p.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
        if id == 0 {
            continue;
        }
        let brand = p.get("brand").and_then(|v| v.as_str()).unwrap_or("");
        let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let title = if brand.is_empty() {
            name.to_string()
        } else {
            format!("{brand} {name}")
        };
        let entity = p.get("entity").and_then(|v| v.as_str()).unwrap_or("");

        let price_kopecks = p
            .pointer("/sizes/0/price/product")
            .and_then(|v| v.as_u64())
            .or_else(|| p.get("salePriceU").and_then(|v| v.as_u64()))
            .or_else(|| p.get("priceU").and_then(|v| v.as_u64()))
            .unwrap_or(0);
        let price_rub = price_kopecks / 100;
        if price_rub == 0 {
            continue;
        }

        let t1 = p.get("time1").and_then(|v| v.as_u64()).unwrap_or(0);
        let t2 = p.get("time2").and_then(|v| v.as_u64()).unwrap_or(0);
        let hours = if t1 + t2 > 0 { Some((t1 + t2) as u32) } else { None };
        let delivery_text = match hours {
            Some(h) if h < 24 => format!("~{h} ч"),
            Some(h) => format!("~{} дн.", (h + 23) / 24),
            None => "см. на WB".to_string(),
        };

        let product_rating = p
            .get("reviewRating")
            .and_then(|v| v.as_f64())
            .map(|r| r as f32)
            .filter(|&r| r > 0.0);
        let reviews_count = p.get("feedbacks").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let seller_name = p
            .get("supplier")
            .and_then(|v| v.as_str())
            .unwrap_or("Продавец WB")
            .to_string();
        let seller_rating = p
            .get("supplierRating")
            .and_then(|v| v.as_f64())
            .map(|r| r as f32)
            .filter(|&r| r > 0.0);

        let condition = crate::filter::detect_marketplace_condition(&title);
        out.push(Offer {
            marketplace: Marketplace::Wildberries,
            title,
            description: entity.to_string(),
            image_url: String::new(),
            price_rub,
            delivery_hours: hours,
            delivery_cost_rub: Some(0),
            delivery_text,
            product_rating,
            reviews_count,
            seller_name,
            seller_rating,
            ref_price_rub: None,
            discount_pct: None,
            is_ali_combo: false,
            condition,
            has_avito_delivery: None,
            location_text: None,
            url: format!("https://www.wildberries.ru/catalog/{id}/detail.aspx"),
        });
    }
    out
}

fn parse_wb_dom(val: &Value) -> Vec<Offer> {
    let mut out = Vec::new();
    let Some(items) = val.get("items").and_then(|v| v.as_array()) else {
        return out;
    };
    for it in items {
        let id = it.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let title = it.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let description = it.get("description").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let image_url = it.get("imageUrl").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let price_rub = parse_digits(it.get("priceText").and_then(|v| v.as_str()).unwrap_or(""));
        if id.is_empty() || title.is_empty() || price_rub == 0 {
            continue;
        }
        let product_rating = it
            .get("ratingText")
            .and_then(|v| v.as_str())
            .and_then(|s| s.replace(',', ".").parse::<f32>().ok())
            .filter(|&r| r > 0.0 && r <= 5.0);
        let reviews_count = parse_digits(it.get("revText").and_then(|v| v.as_str()).unwrap_or("")) as u32;
        let deliv = it.get("delivText").and_then(|v| v.as_str()).unwrap_or("").trim();
        let delivery_hours = it
            .get("deliveryHours")
            .and_then(|v| v.as_u64())
            .filter(|&h| h > 0)
            .map(|h| h as u32)
            .or_else(|| estimate_delivery_hours(deliv));
        let condition = crate::filter::detect_marketplace_condition(&title);
        out.push(Offer {
            marketplace: Marketplace::Wildberries,
            title,
            description,
            image_url,
            price_rub,
            delivery_hours,
            delivery_cost_rub: Some(0),
            delivery_text: if deliv.is_empty() { "бесплатно (WB)".to_string() } else { deliv.to_string() },
            product_rating,
            reviews_count,
            seller_name: "Продавец WB".to_string(),
            seller_rating: None,
            ref_price_rub: None,
            discount_pct: None,
            is_ali_combo: false,
            condition,
            has_avito_delivery: None,
            location_text: None,
            url: format!("https://www.wildberries.ru/catalog/{id}/detail.aspx"),
        });
    }
    out
}

fn parse_digits(s: &str) -> u64 {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

fn estimate_delivery_hours(s: &str) -> Option<u32> {
    let low = s.to_lowercase();
    if low.contains("сегодня") {
        Some(12)
    } else if low.contains("послезавтра") {
        Some(48)
    } else if low.contains("завтра") {
        Some(24)
    } else {
        None
    }
}
