use crate::browser;
use crate::models::{Marketplace, Offer, SearchConfig};
use anyhow::{bail, Context, Result};
use reqwest::Client;
use serde_json::Value;

pub async fn search(client: &Client, query: &str, cfg: &SearchConfig) -> Result<Vec<Offer>> {
    // Сортировка по возрастанию цены (how=aprice) + прокрутка для полной загрузки всех карточек
    let url = format!(
        "https://market.yandex.ru/search?text={}&lr={}&how=aprice",
        urlencoding::encode(query),
        cfg.location.ym_region_id
    );

    if browser::is_browser_ready(client).await {
        let js_dom = r#"(async () => {
            const t = document.title + ' ' + (document.body?.innerText || '').slice(0, 500);
            if (/smartcaptcha|вы не робот|подтвердите, что запросы/i.test(t) || location.href.includes('showcaptcha')) {
                return { captcha: true };
            }
            for (const frac of [0.5, 0.92]) {
                window.scrollTo(0, document.body.scrollHeight * frac);
                await new Promise(r => setTimeout(r, 450));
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
            const seenHref = new Set();
            const items = [];
            const collectDoc = (doc) => {
                const cards = Array.from(doc.querySelectorAll('[data-auto="searchOrganic"], article[data-autotest-id="product-snippet"], [data-zone-name="snippet-card"]'));
                for (const c of cards.slice(0, 80)) {
                    const a = c.querySelector('a[href*="/product--"], a[href*="/card/"]');
                    if (!a) continue;
                    const href = (a.getAttribute('href') || '').split('?')[0];
                    if (!href || seenHref.has(href)) continue;
                    const imageUrl = pickImg(c);
                    const txt = (el) => (el ? (el.innerText || el.textContent || '') : '');
                    const title = txt(c.querySelector('[data-auto="snippet-title"], h3') || a).trim();
                    const desc = txt(c.querySelector('[data-auto="snippet-specs"], ul')).replace(/\n+/g, ' · ').trim();
                    const priceText = txt(c.querySelector('[data-auto="snippet-price-current"], [data-auto="price-value"]')).trim();
                    const ratingText = txt(c.querySelector('[data-auto="rating-badge"], [aria-label*="Рейтинг"]')).trim();
                    const revText = txt(c.querySelector('[data-auto="reviews-count"]')).trim();
                    const delivText = txt(c.querySelector('[data-auto="delivery-wrapper"]')).trim();
                    if (title && priceText) {
                        seenHref.add(href);
                        items.push({ href, title, desc, imageUrl, priceText, ratingText, revText, delivText });
                    }
                }
            };
            collectDoc(document);
            try {
                const u2 = new URL(location.href);
                u2.searchParams.set('how', 'aprice');
                u2.searchParams.set('page', '2');
                const uRel = new URL(location.href);
                uRel.searchParams.delete('how');
                uRel.searchParams.delete('page');
                const parser = new DOMParser();
                const htmls = await Promise.all([u2.toString(), uRel.toString()].map(async u => {
                    try {
                        const r = await fetch(u, { credentials: 'include' });
                        return r.ok ? await r.text() : '';
                    } catch (_) { return ''; }
                }));
                for (const h of htmls) {
                    if (!h || /smartcaptcha|showcaptcha/i.test(h.slice(0, 2000))) continue;
                    collectDoc(parser.parseFromString(h, 'text/html'));
                }
            } catch (_) {}
            return { items };
        })()"#;

        let dom_val = browser::navigate_and_eval(client, "market.yandex.ru", &url, js_dom).await?;
        if dom_val.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
            bail!("нужно пройти SmartCaptcha в окне браузера на Яндекс Маркете");
        }
        return Ok(parse_ym_dom(&dom_val));
    }

    let mut req = client
        .get(&url)
        .header("Accept", "text/html,application/xhtml+xml")
        .header("Accept-Language", "ru-RU,ru;q=0.9");

    if let Ok(cookie) = std::env::var("YMARKET_COOKIE") {
        if !cookie.trim().is_empty() {
            req = req.header("Cookie", cookie);
        }
    }

    let resp = req.send().await.context("Yandex Market: сетевая ошибка")?;
    let status = resp.status();
    if status.as_u16() == 403 || status.as_u16() == 429 {
        bail!("SmartCaptcha ({status}) — требуется проверка в браузере");
    }
    if !status.is_success() {
        bail!("HTTP {status}");
    }

    let html = resp.text().await.context("Yandex Market: ошибка чтения")?;
    if html.contains("SmartCaptcha") || html.contains("showcaptcha") {
        bail!("требуется пройти SmartCaptcha в браузере");
    }

    bail!("Яндекс Маркет требует активный браузер (CDP) для рендера карточек")
}

fn parse_ym_dom(val: &Value) -> Vec<Offer> {
    let mut out = Vec::new();
    let Some(items) = val.get("items").and_then(|v| v.as_array()) else {
        return out;
    };
    for it in items {
        let href = it.get("href").and_then(|v| v.as_str()).unwrap_or("");
        let title = it.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let description = it.get("desc").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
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
            format!("https://market.yandex.ru{href}")
        };
        let product_rating = it
            .get("ratingText")
            .and_then(|v| v.as_str())
            .and_then(|s| s.replace(',', ".").parse::<f32>().ok())
            .filter(|&r| r > 0.0 && r <= 5.0);
        let reviews_count = parse_digits(it.get("revText").and_then(|v| v.as_str()).unwrap_or("")) as u32;
        let deliv = it.get("delivText").and_then(|v| v.as_str()).unwrap_or("").replace('\n', " ").trim().to_string();
        let delivery_cost_rub = if deliv.to_lowercase().contains("бесплатн") {
            Some(0)
        } else {
            None
        };
        let deliv_low = deliv.to_lowercase();
        let delivery_hours = if deliv_low.contains("сегодня") {
            Some(12)
        } else if deliv_low.contains("послезавтра") {
            Some(48)
        } else if deliv_low.contains("завтра") {
            Some(24)
        } else {
            None
        };
        let condition = crate::filter::detect_marketplace_condition(&title);
        out.push(Offer {
            marketplace: Marketplace::YandexMarket,
            title,
            description,
            image_url,
            price_rub,
            delivery_hours,
            delivery_cost_rub,
            delivery_text: if deliv.is_empty() { "см. на Маркете".to_string() } else { deliv },
            product_rating,
            reviews_count,
            seller_name: "Продавец Яндекс Маркет".to_string(),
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
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}
