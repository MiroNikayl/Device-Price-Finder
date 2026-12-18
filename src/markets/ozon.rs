use crate::browser;
use crate::models::{Marketplace, Offer, SearchConfig};
use anyhow::{bail, Context, Result};
use reqwest::Client;
use serde_json::Value;

pub async fn search(client: &Client, query: &str, _cfg: &SearchConfig) -> Result<Vec<Offer>> {
    // Релевантная выдача на Ozon, чтобы на 1-й странице были сами девайсы, а не чехлы/наклейки
    let inner_url = format!("/search/?text={}&from_global=true", urlencoding::encode(query));
    let api_url = format!(
        "https://www.ozon.ru/api/entrypoint-api.bx/page/json/v2?url={}",
        urlencoding::encode(&inner_url)
    );

    if browser::is_browser_ready(client).await {
        let js_fetch = format!(
            r#"(async () => {{
                try {{
                    const r = await fetch({url}, {{ credentials: 'include' }});
                    if (!r.ok) return {{ err: 'HTTP ' + r.status }};
                    return await r.json();
                }} catch (e) {{
                    return {{ err: String(e) }};
                }}
            }})()"#,
            url = serde_json::to_string(&api_url)?
        );
        if let Ok(val) = browser::eval_in_domain(client, "ozon.ru", "https://www.ozon.ru/", &js_fetch).await {
            let parsed = parse_ozon_json(&val);
            if !parsed.is_empty() {
                return Ok(parsed);
            }
        }

        let search_url = format!(
            "https://www.ozon.ru/search/?text={}&sorting=price",
            urlencoding::encode(query)
        );
        let api_price_path = format!(
            "/search/?text={}&sorting=price",
            urlencoding::encode(query)
        );
        let api_price_p2_path = format!(
            "/search/?text={}&sorting=price&page=2",
            urlencoding::encode(query)
        );
        let api_score_path = format!(
            "/search/?text={}&from_global=true&deny_category_prediction=true",
            urlencoding::encode(query)
        );
        let js_dom = format!(
            r#"(async () => {{
            const t = document.title + ' ' + (document.body?.innerText || '').slice(0, 500);
            if (/antibot|доступ ограничен|подтвердите, что вы не бот|cloudflare/i.test(t)) {{
                return {{ captcha: true }};
            }}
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
                return best;
            }};
            const isStrike = el => {{
                let cur = el;
                for (let k = 0; k < 4 && cur; k++) {{
                    if (cur.tagName === 'S' || cur.tagName === 'DEL') return true;
                    const st = getComputedStyle(cur);
                    if (st.textDecorationLine && st.textDecorationLine.includes('line-through')) return true;
                    cur = cur.parentElement;
                }}
                return false;
            }};
            const seen = new Set();
            const items = [];
            const collectVisible = () => {{
                const links = Array.from(document.querySelectorAll('a[href*="/product/"]'));
                for (const a of links) {{
                    const href = (a.getAttribute('href') || '').split('?')[0];
                    if (!href || seen.has(href)) continue;
                    let c = a.closest('[data-index], .tile-root');
                    if (!c || c.querySelectorAll('a[href*="/product/"]').length > 6) {{
                        c = null;
                        let cur = a.parentElement;
                        for (let k = 0; k < 6 && cur; k++, cur = cur.parentElement) {{
                            const txt = cur.innerText || '';
                            const pLinks = cur.querySelectorAll('a[href*="/product/"]').length;
                            if (/₽/.test(txt) && pLinks <= 6) {{ c = cur; break; }}
                        }}
                    }}
                    if (!c) continue;
                    const imageUrl = pickImg(c);
                    const spans = Array.from(c.querySelectorAll('span')).map(s => ({{ el: s, t: (s.innerText || '').trim() }})).filter(x => x.t);
                    const prices = spans
                        .filter(x => /^\d[\d\s\u00a0]*₽$/.test(x.t) && !isStrike(x.el))
                        .map(x => ({{ t: x.t, n: parseInt(x.t.replace(/\D/g, ''), 10) }}))
                        .filter(x => x.n > 0)
                        .sort((x, y) => x.n - y.n);
                    const priceText = prices[0]?.t || (spans.find(x => /₽/.test(x.t) && !isStrike(x.el))?.t) || '';
                    const linkTitles = Array.from(c.querySelectorAll('a[href*="/product/"]'))
                        .map(x => (x.innerText || '').trim())
                        .filter(t => t.length >= 6 && !/₽|отзыв|баллов/i.test(t));
                    const badTitle = /^(стало дешевле|бренд проверен|оригинал|распродажа|цена ниже|скидка|\d+\s*ед\s*осталось|осталось|быстрая доставка|выгодно|новинка|хит)/i;
                    const spanTitles = spans
                        .map(x => x.t)
                        .filter(s =>
                            s.length >= 6 &&
                            !badTitle.test(s) &&
                            !/₽|отзыв|баллов|завтра|послезавтра|сегодня|^\d+[.,]\d$/i.test(s)
                        );
                    const allTitles = [...linkTitles, ...spanTitles].sort((x, y) => y.length - x.length);
                    const title = allTitles[0] || '';
                    const desc = allTitles.filter(t => t !== title).slice(0, 2).join(' · ');
                    const delivText = Array.from(c.querySelectorAll('button, span'))
                        .map(x => (x.innerText || '').replace(/\s+/g, ' ').trim())
                        .find(s => s.length >= 3 && s.length <= 36 && /(?:завтра|послезавтра|сегодня|достав|\d+\s*(?:янв|фев|мар|апр|мая|июн|июл|авг|сен|окт|ноя|дек))/i.test(s)) || '';
                    const revText = spans.map(x => x.t).find(s => /отзыв/i.test(s)) || '';
                    const ratingText = spans.map(x => x.t).find(s => /^[1-5][.,]\d$/.test(s)) || '';
                    if (title && priceText) {{
                        seen.add(href);
                        items.push({{ href, title, desc, imageUrl, priceText, delivText, revText, ratingText }});
                    }}
                    if (items.length >= 40) break;
                }}
            }};
            for (const y of [0, 650, 1300, 1950, 2600, 3250]) {{
                window.scrollTo(0, y);
                await new Promise(r => setTimeout(r, 200));
                collectVisible();
                if (items.length >= 40) break;
            }}
            window.scrollTo(0, 0);
            let apiJsons = [];
            for (const p of [{api_price_json}, {api_price_p2_json}, {api_score_json}]) {{
                try {{
                    const r = await fetch('https://www.ozon.ru/api/entrypoint-api.bx/page/json/v2?url=' + encodeURIComponent(p), {{ credentials: 'include' }});
                    if (r.ok) apiJsons.push(await r.json());
                }} catch (_) {{}}
            }}
            // Обогащаем названия/характеристики для топ-48 кандидатов (сначала sorting=price!)
            const candIds = [];
            const seenId = new Set();
            const addId = id => {{
                if (id && !seenId.has(id) && candIds.length < 48) {{
                    seenId.add(id);
                    candIds.push(id);
                }}
            }};
            for (const it of items) {{
                const m = (it.href || '').match(/(\d+)\/?$/);
                if (m) addId(m[1]);
            }}
            for (const aj of apiJsons) {{
                const ws = aj?.widgetStates || {{}};
                for (const [k, v] of Object.entries(ws)) {{
                    if (!(k.includes('tileGrid') || k.includes('searchResults'))) continue;
                    try {{
                        const p = JSON.parse(v);
                        for (const it of (p.items || [])) {{
                            if (it.id) addId(String(it.id));
                        }}
                    }} catch (_) {{}}
                }}
            }}
            const extractText = (obj, out) => {{
                if (!obj || out.length >= 16) return;
                if (typeof obj === 'string') {{
                    const t = obj.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();
                    if (t && t.length >= 2 && t.length <= 60 && !/^(О товаре|Перейти к описанию|http|ic_|ts[A-Z]|PADDING|SIZE_|NEUTRAL|BEHAVIOR|\d{{6,}})/.test(t) && !out.includes(t)) {{
                        out.push(t);
                    }}
                    return;
                }}
                if (Array.isArray(obj)) {{ for (const x of obj) extractText(x, out); return; }}
                if (typeof obj === 'object') {{
                    for (const [k, v] of Object.entries(obj)) {{
                        if (/^(text|content|title|name|value|characteristics|shortCharacteristics|values|items)$/i.test(k)) {{
                            extractText(v, out);
                        }}
                    }}
                }}
            }};
            const detailMap = {{}};
            const hasAny = items.length > 0 || apiJsons.length > 0;
            if (!hasAny) {{
                const bodyTxt = document.body?.innerText || '';
                const noResults = /простите, по вашему запросу товаров сейчас нет|ничего не нашлось/i.test(bodyTxt);
                return {{ items, apiJsons, detailMap, noResults }};
            }}
            const limitedIds = candIds.slice(0, 12);
            for (let i = 0; i < limitedIds.length; i += 6) {{
                await Promise.all(limitedIds.slice(i, i + 6).map(async id => {{
                    try {{
                        const r = await fetch('https://www.ozon.ru/api/entrypoint-api.bx/page/json/v2?url=' + encodeURIComponent('/product/' + id + '/'), {{ credentials: 'include' }});
                        if (!r.ok) return;
                        const j = await r.json();
                        let seoTitle = (j?.seo?.title || '').replace(/\s*купить с доставкой на OZON.*$/i, '').replace(/\s*\(\d{{5,}}\)\s*$/g, '').trim();
                        const ws = j?.widgetStates || {{}};
                        let heading = '';
                        let deliv = '';
                        const specs = [];
                        const dateRangeRe = /(?:с\s*\d+\s*по\s*\d+|\d+\s*[–-]\s*\d+)\s*(?:янв|фев|мар|апр|мая|июн|июл|авг|сен|окт|ноя|дек)[а-я]*/i;
                        for (const [k, v] of Object.entries(ws)) {{
                            if (k.includes('webProductHeading')) {{
                                try {{ heading = JSON.parse(v)?.title || ''; }} catch (_) {{}}
                            }} else if (k.includes('webCharacteristics') || k.includes('webShortCharacteristics')) {{
                                try {{ extractText(JSON.parse(v), specs); }} catch (_) {{}}
                            }} else if (/delivery|addtocart/i.test(k) && !deliv) {{
                                const m = String(v).match(dateRangeRe);
                                if (m) deliv = m[0].trim();
                            }}
                        }}
                        const title = (heading || seoTitle || '').replace(/\s+/g, ' ').trim();
                        const descParts = [];
                        if (seoTitle && !title.toLowerCase().includes(seoTitle.toLowerCase())) {{
                            descParts.push(seoTitle);
                        }}
                        for (const s of specs) {{
                            if (!title.includes(s) && !descParts.some(p => p.includes(s))) descParts.push(s);
                            if (descParts.length >= 8) break;
                        }}
                        const desc = descParts.join(' · ');
                        if (title || desc || deliv) detailMap[id] = {{ title, desc, deliv }};
                    }} catch (_) {{}}
                }}));
            }}
            return {{ items, apiJsons, detailMap }};
        }})()"#,
            api_price_json = serde_json::to_string(&api_price_path)?,
            api_price_p2_json = serde_json::to_string(&api_price_p2_path)?,
            api_score_json = serde_json::to_string(&api_score_path)?
        );

        let dom_val = browser::navigate_and_eval(client, "ozon.ru", &search_url, &js_dom).await?;
        if dom_val.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
            bail!("нужно пройти проверку в окне браузера на Ozon");
        }
        let mut combined = parse_ozon_dom(&dom_val);
        if let Some(arr) = dom_val.get("apiJsons").and_then(|v| v.as_array()) {
            for api_j in arr {
                combined.extend(parse_ozon_json(api_j));
            }
        }
        if let Some(dmap) = dom_val.get("detailMap").and_then(|v| v.as_object()) {
            for o in &mut combined {
                let id_part = o
                    .url
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or("");
                let num_id: String = id_part.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<String>().chars().rev().collect();
                if let Some(info) = dmap.get(&num_id).and_then(|v| v.as_object()) {
                    if let Some(clean_head) = info.get("title").and_then(|v| v.as_str()) {
                        if !clean_head.is_empty() {
                            o.title = clean_head.to_string();
                        }
                    }
                    if let Some(clean_desc) = info.get("desc").and_then(|v| v.as_str()) {
                        if !clean_desc.is_empty() {
                            o.description = clean_desc.to_string();
                        }
                    }
                    if let Some(clean_deliv) = info.get("deliv").and_then(|v| v.as_str()) {
                        if !clean_deliv.is_empty() {
                            o.delivery_text = clean_deliv.to_string();
                        }
                    }
                }
            }
        }
        return Ok(combined);
    }

    let mut req = client
        .get(&api_url)
        .header("Accept", "application/json")
        .header("Accept-Language", "ru-RU,ru;q=0.9")
        .header("Referer", "https://www.ozon.ru/");

    if let Ok(cookie) = std::env::var("OZON_COOKIE") {
        if !cookie.trim().is_empty() {
            req = req.header("Cookie", cookie);
        }
    }

    let resp = req.send().await.context("Ozon: сетевая ошибка")?;
    let status = resp.status();
    if status.as_u16() == 403 || status.as_u16() == 429 {
        bail!("антибот ({status}) — проверьте, установлен ли Chromium-браузер, и повторите поиск");
    }
    if !status.is_success() {
        bail!("HTTP {status}");
    }

    let json: Value = resp.json().await.context("Ozon: неверный JSON")?;
    Ok(parse_ozon_json(&json))
}

fn parse_ozon_json(json: &Value) -> Vec<Offer> {
    let mut out = Vec::new();
    let Some(states) = json.get("widgetStates").and_then(|v| v.as_object()) else {
        return out;
    };
    for (k, val) in states {
        if !(k.contains("searchResults") || k.contains("tileGrid")) {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(val.as_str().unwrap_or("{}")) else {
            continue;
        };
        let Some(items) = parsed.get("items").and_then(|v| v.as_array()) else {
            continue;
        };
        for item in items {
            let link_owned;
            let link = if let Some(l) = item.pointer("/action/link").and_then(|v| v.as_str()) {
                l
            } else if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                link_owned = format!("/product/{id}/");
                link_owned.as_str()
            } else {
                continue;
            };
            if link.is_empty() {
                continue;
            }
            let mut title = String::new();
            let mut price_rub = 0u64;
            let mut product_rating = None;
            let mut reviews_count = 0u32;
            let image_url = item
                .pointer("/tileImage/items/0/image/link")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            if let Some(states_arr) = item.get("mainState").and_then(|v| v.as_array()) {
                for st in states_arr {
                    match st.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                        "textAtom" => {
                            if title.is_empty() {
                                title = st
                                    .pointer("/textAtom/text")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                            }
                        }
                        "textDS" => {
                            let is_name = st.get("id").and_then(|v| v.as_str()) == Some("name")
                                || st.pointer("/textDS/testInfo/automatizationId")
                                    .and_then(|v| v.as_str())
                                    == Some("tile-name");
                            if is_name || title.is_empty() {
                                let t = st
                                    .pointer("/textDS/text")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if !t.is_empty() && (is_name || !t.contains("осталось")) {
                                    title = t.to_string();
                                }
                            }
                        }
                        "priceV2" => {
                            if let Some(p_str) = st.pointer("/priceV2/price/0/text").and_then(|v| v.as_str()) {
                                price_rub = parse_digits(p_str);
                            }
                        }
                        "labelList" => {
                            if let Some(items_l) = st.pointer("/labelList/items").and_then(|v| v.as_array()) {
                                for l in items_l {
                                    let txt = l.get("title").and_then(|v| v.as_str()).unwrap_or("");
                                    if let Ok(r) = txt.trim().replace(',', ".").parse::<f32>() {
                                        if r <= 5.0 {
                                            product_rating = Some(r);
                                        }
                                    }
                                    if txt.contains("отзыв") {
                                        reviews_count = parse_digits(txt) as u32;
                                    }
                                }
                            }
                        }
                        "labelListV2" => {
                            if let Some(items_l) = st.pointer("/labelListV2/items").and_then(|v| v.as_array()) {
                                for l in items_l {
                                    let txt = l.pointer("/text/text").and_then(|v| v.as_str()).unwrap_or("");
                                    if let Ok(r) = txt.trim().replace(',', ".").parse::<f32>() {
                                        if r > 0.0 && r <= 5.0 {
                                            product_rating = Some(r);
                                        }
                                    }
                                    if txt.contains("отзыв") {
                                        reviews_count = parse_digits(txt) as u32;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            if title.is_empty() || price_rub == 0 {
                continue;
            }
            let mut delivery_text = "см. на Ozon".to_string();
            if let Some(mb) = item.get("multiButton") {
                let mb_low = mb.to_string().to_lowercase();
                for m_word in ["послезавтра", "завтра", "сегодня", "январ", "феврал", "март", "апрел", "мая", "июн", "июл", "август", "сентябр", "октябр", "ноябр", "декабр"] {
                    if let Some(pos) = mb_low.find(m_word) {
                        let start = mb_low[..pos].rfind('"').map(|p| p + 1).unwrap_or(0);
                        let end = mb_low[pos..].find('"').map(|p| pos + p).unwrap_or(mb_low.len());
                        let cand = mb_low[start..end].trim();
                        if !cand.is_empty() && cand.chars().count() <= 36 {
                            delivery_text = cand.to_string();
                            break;
                        }
                    }
                }
            }
            let clean_link = link.split('?').next().unwrap_or(link);
            let full_url = if clean_link.starts_with("http") {
                clean_link.to_string()
            } else if clean_link.starts_with("//") {
                format!("https:{clean_link}")
            } else {
                format!("https://www.ozon.ru{clean_link}")
            };
            out.push(Offer {
                marketplace: Marketplace::Ozon,
                title,
                description: String::new(),
                image_url,
                price_rub,
                delivery_hours: None,
                delivery_cost_rub: Some(0),
                delivery_text,
                product_rating,
                reviews_count,
                seller_name: "Продавец Ozon".to_string(),
                seller_rating: None,
                ref_price_rub: None,
                discount_pct: None,
                is_ali_combo: false,
                url: full_url,
            });
        }
    }
    out
}

fn parse_ozon_dom(val: &Value) -> Vec<Offer> {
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
        let product_rating = it
            .get("ratingText")
            .and_then(|v| v.as_str())
            .and_then(|s| s.replace(',', ".").parse::<f32>().ok());
        let reviews_count = parse_digits(it.get("revText").and_then(|v| v.as_str()).unwrap_or("")) as u32;
        let deliv = it.get("delivText").and_then(|v| v.as_str()).unwrap_or("").trim();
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
        let clean_href = href.split('?').next().unwrap_or(href);
        let full_url = if clean_href.starts_with("http") {
            clean_href.to_string()
        } else if clean_href.starts_with("//") {
            format!("https:{clean_href}")
        } else {
            format!("https://www.ozon.ru{clean_href}")
        };
        out.push(Offer {
            marketplace: Marketplace::Ozon,
            title,
            description,
            image_url,
            price_rub,
            delivery_hours,
            delivery_cost_rub: Some(0),
            delivery_text: if deliv.is_empty() { "см. на Ozon".to_string() } else { deliv.to_string() },
            product_rating,
            reviews_count,
            seller_name: "Продавец Ozon".to_string(),
            seller_rating: None,
            ref_price_rub: None,
            discount_pct: None,
            is_ali_combo: false,
            url: full_url,
        });
    }
    out
}

fn parse_digits(s: &str) -> u64 {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}
