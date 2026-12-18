use crate::browser;
use crate::models::{AvitoCondition, AvitoScope, Marketplace, Offer, SearchConfig};
use anyhow::{bail, Result};
use reqwest::Client;
use serde_json::Value;

pub async fn search(client: &Client, query: &str, cfg: &SearchConfig) -> Result<Vec<Offer>> {
    if !browser::is_browser_ready(client).await {
        bail!("нужен браузер — проверьте, установлен ли Chromium-браузер, и повторите поиск");
    }

    let region_slug = match cfg.avito_scope {
        AvitoScope::MyCity => cfg.location.avito_slug.as_str(),
        AvitoScope::AllRussia => "rossiya",
    };

    // s=1 — сортировка по цене (дешевле), с опциональной категорией и фильтром состояния
    let cat_slug = cfg.avito_category.slug();
    let url = if cat_slug.is_empty() {
        format!("https://www.avito.ru/{region_slug}?q={}&s=1", urlencoding::encode(query))
    } else {
        format!(
            "https://www.avito.ru/{region_slug}/{cat_slug}?q={}&s=1",
            urlencoding::encode(query)
        )
    };

    let want_labels: &[&str] = match cfg.avito_condition {
        AvitoCondition::Any => &[],
        AvitoCondition::NewOnly => &["Новое", "Новые"],
        AvitoCondition::LikeNew => &["Как новое"],
        AvitoCondition::Excellent => &["Отличное"],
        AvitoCondition::Good => &["Хорошее"],
        AvitoCondition::Satisfactory => &["Удовлетворительное"],
        AvitoCondition::UsedOnly => &["Б/у", "С пробегом"],
        AvitoCondition::NeedsRepair => &["Требует ремонта", "На запчасти"],
    };

    let js_dom = format!(
        r#"(async () => {{
        for (let i = 0; i < 10 && !document.title && document.querySelectorAll('[data-marker="item"]').length === 0; i++) {{
            await new Promise(r => setTimeout(r, 250));
        }}
        const t = document.title + ' ' + (document.body?.innerText || '').slice(0, 600);
        if (/доступ ограничен|проблем[аы]?\s+с\s+ip|firewall|captcha|я не робот|подтвердите, что вы не робот/i.test(t) || location.href.includes('captcha')) {{
            return {{ captcha: true }};
        }}
        const wants = {wants_json};
        let filterApplied = false;
        if (wants.length > 0 && window.__avitoCondApplied !== wants[0]) {{
            const findCondBtn = () => Array.from(document.querySelectorAll('button, a, label, span[role="button"]'))
                .find(el => wants.some(w => (el.innerText || '').trim() === w));
            let hit = findCondBtn();
            if (!hit) {{
                const condToggle = Array.from(document.querySelectorAll('button, [role="button"], span'))
                    .find(el => /^Состояние$/i.test((el.innerText || '').trim()));
                if (condToggle) {{
                    condToggle.click();
                    await new Promise(r => setTimeout(r, 350));
                    hit = findCondBtn();
                }}
            }}
            if (hit) {{
                window.__avitoCondApplied = wants[0];
                hit.click();
                await new Promise(r => setTimeout(r, 350));
                const sub = document.querySelector('[data-marker="search-filters/submit-button"], button[data-marker*="submit"]');
                if (sub) sub.click();
                await new Promise(r => setTimeout(r, 1300));
                filterApplied = true;
            }}
        }} else if (wants.length > 0 && window.__avitoCondApplied === wants[0]) {{
            filterApplied = true;
        }}
        const cards = Array.from(document.querySelectorAll('[data-marker="item"]'));
        if (cards.length === 0) {{
            const bodyTxt = document.body?.innerText || '';
            const noRes = /ничего не найдено|по вашему запросу ничего/i.test(bodyTxt);
            return {{ items: [], noResults: noRes, debugTitle: document.title, debugCards: 0 }};
        }}
        for (const frac of [0.25, 0.5, 0.75, 1.0]) {{
            window.scrollTo(0, document.body.scrollHeight * frac);
            await new Promise(r => setTimeout(r, 60));
        }}
        window.scrollTo(0, 0);
        const pickImg = (root) => {{
            const imgs = Array.from(root.querySelectorAll('img'));
            let best = '';
            let bestScore = -1;
            for (const i of imgs) {{
                const srcset = i.getAttribute('srcset') || i.getAttribute('data-srcset') || '';
                const ssUrl = srcset ? srcset.split(',')[0].trim().split(/\s+/)[0] : '';
                const u = i.currentSrc || i.getAttribute('src') || i.getAttribute('data-src') || i.getAttribute('data-lazy-src') || ssUrl || '';
                if (!u || u.startsWith('data:') || /\.svg(\?|$)/i.test(u) || /badge|icon|logo|flag|sprite/i.test(u)) continue;
                const r = i.getBoundingClientRect();
                const area = (r.width || 0) * (r.height || 0);
                const score = area > 0 ? area : 100;
                if (score > bestScore) {{ bestScore = score; best = u; }}
            }}
            if (!best) {{
                const srcEl = root.querySelector('picture source[srcset], [data-marker^="slider-image/image-"]');
                if (srcEl) {{
                    const dm = srcEl.getAttribute('data-marker') || '';
                    if (dm.startsWith('slider-image/image-https')) {{
                        best = dm.slice('slider-image/image-'.length);
                    }} else {{
                        const ss = srcEl.getAttribute('srcset') || '';
                        best = ss ? ss.split(',')[0].trim().split(/\s+/)[0] : '';
                    }}
                }}
            }}
            return best;
        }};
        const items = [];
        for (const c of cards.slice(0, 40)) {{
            const cText = (c.innerText || '').replace(/\s+/g, ' ');
            if (/зарезервирован|бронь|только\s+(?:на\s+)?обмен/i.test(cText) || c.querySelector('[data-marker*="reserved"]')) {{
                continue;
            }}
            const titleEl = c.querySelector('[data-marker="item-title"], [itemprop="name"], h3');
            const a = c.querySelector('a[data-marker="item-title"], h3 a, a[itemprop="url"][title], a[itemprop="url"]');
            if (!a) continue;
            const href = (a.getAttribute('href') || '').split('?')[0];
            const rawTitle = (titleEl?.getAttribute('title') || titleEl?.innerText || a.getAttribute('title') || '').trim();
            const title = /^ещ[её]\s*\d+\s*фото/i.test(rawTitle) ? '' : rawTitle;
            const priceMeta = c.querySelector('meta[itemprop="price"]')?.getAttribute('content') || '';
            const priceText = priceMeta || (c.querySelector('[data-marker="item-price"]')?.innerText || '').trim();
            const imageUrl = pickImg(c);
            const desc = (c.querySelector('[data-marker="item-specific-params"], [class*="item-description"]')?.innerText || '').replace(/\n+/g, ' · ').trim();
            const loc = (c.querySelector('[data-marker="item-location"], [data-marker="item-address"]')?.innerText || '').replace(/\n+/g, ' ').trim();
            const hasDelivery = !!c.querySelector('[data-marker*="delivery"], [class*="delivery"]') || /авито доставка/i.test(c.innerText || '');
            const sellerScore = (c.querySelector('[data-marker="seller-rating/score"]')?.innerText || '').trim();
            const sellerRevs = (c.querySelector('[data-marker="seller-rating/summary"]')?.innerText || '').trim();
            const sellerName = (c.querySelector('[data-marker="seller-link/link"]')?.innerText || '').trim();
            if (title && priceText) {{
                items.push({{ href, title, desc, imageUrl, priceText, loc, hasDelivery, sellerScore, sellerRevs, sellerName }});
            }}
        }}
        return {{ items, filterApplied, debugTitle: document.title, debugCards: cards.length, debugLinks: document.querySelectorAll('a[href*="_"]').length }};
    }})()"#,
        wants_json = serde_json::to_string(want_labels)?
    );

    let dom_val = browser::navigate_and_eval(client, "avito.ru", &url, &js_dom).await?;
    if dom_val.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
        bail!("нужно пройти проверку в окне браузера на Avito");
    }

    let filter_applied = dom_val
        .get("filterApplied")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut parsed = parse_avito_dom(&dom_val);
    if cfg.avito_condition != AvitoCondition::Any {
        parsed.retain(|o| card_matches_condition(o, cfg.avito_condition, filter_applied));
    }
    if parsed.is_empty() {
        let dt = dom_val.get("debugTitle").and_then(|v| v.as_str()).unwrap_or("");
        let dc = dom_val.get("debugCards").and_then(|v| v.as_u64()).unwrap_or(0);
        let dl = dom_val.get("debugLinks").and_then(|v| v.as_u64()).unwrap_or(0);
        bail!("Avito 0 карточек (title='{dt}', cards={dc}, links={dl})");
    }
    Ok(parsed)
}

fn parse_avito_dom(val: &Value) -> Vec<Offer> {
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
            format!("https://www.avito.ru{href}")
        };

        let loc = it.get("loc").and_then(|v| v.as_str()).unwrap_or("").trim();
        let has_delivery = it.get("hasDelivery").and_then(|v| v.as_bool()).unwrap_or(false);
        let delivery_text = match (loc.is_empty(), has_delivery) {
            (false, true) => format!("{loc} · Авито Доставка"),
            (false, false) => loc.to_string(),
            (true, true) => "Авито Доставка".to_string(),
            (true, false) => "см. на Avito".to_string(),
        };

        let seller_rating = it
            .get("sellerScore")
            .and_then(|v| v.as_str())
            .and_then(|s| s.replace(',', ".").parse::<f32>().ok())
            .filter(|&r| r > 0.0 && r <= 5.0);
        let reviews_count = parse_digits(it.get("sellerRevs").and_then(|v| v.as_str()).unwrap_or(""));
        let seller_name = it
            .get("sellerName")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Продавец Avito")
            .to_string();

        out.push(Offer {
            marketplace: Marketplace::Avito,
            title,
            description,
            image_url,
            price_rub,
            delivery_hours: None,
            delivery_cost_rub: None,
            delivery_text,
            product_rating: None,
            reviews_count: reviews_count.min(u32::MAX as u64) as u32,
            seller_name,
            seller_rating,
            ref_price_rub: None,
            discount_pct: None,
            is_ali_combo: false,
            url,
        });
    }

    out
}

fn detect_explicit_condition(txt: &str) -> Option<AvitoCondition> {
    let has_broken = (txt.contains("разбит") && !txt.contains("не разбит"))
        || txt.contains("битый")
        || txt.contains("требует ремонта")
        || txt.contains("на запчасти")
        || txt.contains("под восстановление")
        || txt.contains("не работает")
        || txt.contains("не включается")
        || txt.contains("донор")
        || txt.contains("заблокирован")
        || txt.contains("icloud");
    if has_broken {
        Some(AvitoCondition::NeedsRepair)
    } else if txt.contains("состояние: удовлетворительное") || txt.contains("удовлетворительное состояние") {
        Some(AvitoCondition::Satisfactory)
    } else if txt.contains("состояние: хорошее") || txt.contains("хорошее состояние") {
        Some(AvitoCondition::Good)
    } else if txt.contains("состояние: отличное") || txt.contains("отличное состояние") {
        Some(AvitoCondition::Excellent)
    } else if txt.contains("как новое") {
        Some(AvitoCondition::LikeNew)
    } else if txt.contains("состояние: новое") || txt.contains("запечатан") || txt.contains("абсолютно нов") {
        Some(AvitoCondition::NewOnly)
    } else if txt.contains("б/у")
        || txt.contains(" бу ")
        || txt.contains("(бу)")
        || txt.contains("бу,")
        || txt.contains("с пробегом")
    {
        Some(AvitoCondition::UsedOnly)
    } else {
        None
    }
}

fn card_matches_condition(o: &Offer, cond: AvitoCondition, filter_applied: bool) -> bool {
    if cond == AvitoCondition::Any {
        return true;
    }
    let txt = format!("{} {}", o.title, o.description)
        .replace(['\u{00a0}', '\u{202f}', '\t', '\r', '\n'], " ")
        .to_lowercase();
    if let Some(detected) = detect_explicit_condition(&txt) {
        return match cond {
            AvitoCondition::Any => true,
            AvitoCondition::UsedOnly => {
                detected != AvitoCondition::NewOnly && detected != AvitoCondition::NeedsRepair
            }
            other => detected == other,
        };
    }
    filter_applied
}

fn parse_digits(s: &str) -> u64 {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}
