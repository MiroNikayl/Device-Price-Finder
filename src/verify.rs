use crate::browser;
use crate::filter::{effective_delivery_hours, is_accessory_or_spare};
use crate::models::{
    AvitoCondition, DeliveryCostFilter, ItemCondition, Marketplace, Offer, SearchConfig,
};
use reqwest::Client;

enum VerifyOutcome {
    Valid(Offer),
    Reject,
    Unchecked,
    CaptchaBlocked,
}

pub struct VerifyReport {
    pub offers: Vec<Offer>,
    pub updated_by_url: std::collections::HashMap<String, Offer>,
    pub rejected_urls: std::collections::HashSet<String>,
    pub warnings: Vec<String>,
}

/// Открывает реальные страницы товаров для топ-N самых дешёвых предложений,
/// проверяет актуальную цену, бронь/наличие, характеристики/категорию и рейтинг продавца.
pub async fn verify_top_offers(
    client: &Client,
    device_name: &str,
    category_hint: Option<&str>,
    mut offers: Vec<Offer>,
    cfg: &SearchConfig,
    top_n: usize,
) -> VerifyReport {
    let mut verify_warnings = Vec::new();
    let mut updated_by_url = std::collections::HashMap::new();
    let mut rejected_urls = std::collections::HashSet::new();
    if !browser::is_browser_ready(client).await || offers.is_empty() {
        return VerifyReport {
            offers,
            updated_by_url,
            rejected_urls,
            warnings: verify_warnings,
        };
    }

    let mut verified = Vec::with_capacity(offers.len());
    let mut checked = 0usize;
    let idx = 0usize;
    let mut blocked_markets: Vec<Marketplace> = Vec::new();
    let mut last_mp: Option<Marketplace> = None;

    while idx < offers.len() && checked < top_n {
        let offer = offers.remove(idx);
        if blocked_markets.contains(&offer.marketplace) {
            verified.push(offer);
            continue;
        }
        if last_mp == Some(offer.marketplace) {
            tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        }
        last_mp = Some(offer.marketplace);
        checked += 1;
        match verify_one(client, device_name, category_hint, offer.clone(), cfg.avito_condition).await {
            VerifyOutcome::Valid(updated) => {
                updated_by_url.insert(updated.url.clone(), updated.clone());
                let seller_ok = updated
                    .seller_rating
                    .map(|r| r >= cfg.min_seller_rating)
                    .unwrap_or(true);
                let reviews_ok = updated.marketplace == Marketplace::Avito
                    || cfg.allow_no_reviews
                    || updated.reviews_count > 0;
                let combo_ok = !cfg.hide_ali_combo || !updated.is_ali_combo;
                let deliv_cost_ok = match cfg.delivery_cost_filter {
                    DeliveryCostFilter::Any => true,
                    DeliveryCostFilter::FreeOnly => updated.delivery_cost_rub.unwrap_or(0) == 0,
                    DeliveryCostFilter::MaxRub(max_c) => updated.delivery_cost_rub.unwrap_or(0) <= max_c,
                };
                let avito_deliv_ok = !cfg.avito_delivery_only
                    || updated.marketplace != Marketplace::Avito
                    || updated.has_avito_delivery == Some(true);
                let deliv_speed_ok = match cfg.max_delivery_days {
                    Some(max_days) if updated.marketplace != Marketplace::Avito => {
                        effective_delivery_hours(&updated)
                            .map(|h| h <= max_days.saturating_mul(24))
                            .unwrap_or(false)
                    }
                    _ => true,
                };
                if seller_ok
                    && reviews_ok
                    && combo_ok
                    && deliv_cost_ok
                    && avito_deliv_ok
                    && deliv_speed_ok
                    && updated.price_rub > 0
                {
                    verified.push(updated);
                }
            }
            VerifyOutcome::Reject => {
                // Зарезервирован / нет в наличии / аксессуар / плата — удаляем полностью!
                rejected_urls.insert(offer.url);
            }
            VerifyOutcome::Unchecked => {
                verified.push(offer);
            }
            VerifyOutcome::CaptchaBlocked => {
                if !blocked_markets.contains(&offer.marketplace) {
                    blocked_markets.push(offer.marketplace);
                    verify_warnings.push(format!(
                        "{}: капча при проверке карточки (цены показаны из выдачи)",
                        offer.marketplace
                    ));
                }
                verified.push(offer);
            }
        }
    }

    verified.extend(offers);
    verified.sort_by_key(|o| o.price_rub.saturating_add(o.delivery_cost_rub.unwrap_or(0)));
    VerifyReport {
        offers: verified,
        updated_by_url,
        rejected_urls,
        warnings: verify_warnings,
    }
}

async fn verify_one(
    client: &Client,
    device_name: &str,
    category_hint: Option<&str>,
    mut offer: Offer,
    avito_cond: AvitoCondition,
) -> VerifyOutcome {
    let (domain, js) = match offer.marketplace {
        Marketplace::AliExpress => (
            "aliexpress.ru",
            r#"(() => {
                const body = document.body?.innerText || '';
                const head = document.title + ' ' + body.slice(0, 500);
                if (/captcha|проверка безопасности|security check|are you a robot|вы не робот|подтвердите, что вы не робот|punish|baxia/i.test(head) || location.href.includes('punish')) {
                    return { captcha: true };
                }
                if (/товар закончился|нет в наличии|страница не найдена/i.test(body.slice(0, 2000))) {
                    return { outOfStock: true };
                }
                const isStrike = el => {
                    let cur = el;
                    for (let i = 0; i < 4 && cur; i++) {
                        const tag = cur.tagName;
                        if (tag === 'S' || tag === 'DEL') return true;
                        const st = getComputedStyle(cur);
                        if (st.textDecorationLine && st.textDecorationLine.includes('line-through')) return true;
                        cur = cur.parentElement;
                    }
                    return false;
                };
                const cands = Array.from(document.querySelectorAll('span, div, p, b, strong'))
                    .filter(el => {
                        if (el.children.length > 0 || isStrike(el)) return false;
                        const t = (el.innerText || '').trim();
                        if (!/^\d[\d\s\u00a0]*₽$/.test(t)) return false;
                        const fs = parseFloat(getComputedStyle(el).fontSize) || 0;
                        return fs >= 18;
                    })
                    .map(el => ({
                        n: parseInt(el.innerText.replace(/\D/g, ''), 10),
                        fs: parseFloat(getComputedStyle(el).fontSize) || 0
                    }))
                    .filter(x => x.n > 0)
                    .sort((a, b) => b.fs - a.fs || a.n - b.n);
                const mSeller = body.match(/(\d+(?:[.,]\d+)?)%\s*рейтинг продавца/i);
                const sellerPct = mSeller ? parseFloat(mSeller[1].replace(',', '.')) : null;
                const isCombo = /в\s*комбо-корзину|комбо-корзина|комбо!\s*больше\s*[—-]\s*дешевле/i.test(body.slice(0, 3500));
                const mDeliv = body.match(/(\d+(?:[–-]\d+)?\s*(?:янв|фев|мар|апр|мая|июн|июл|авг|сен|окт|ноя|дек)[а-я]*)\s+(?:в\s+пункт\s+выдачи|почтой|курьером)[^\n\d]*(бесплатно|\d[\d\s\u00a0]*₽)/i);
                const delivDate = mDeliv ? mDeliv[1].replace(/\s+/g, ' ').trim() : '';
                const delivCost = mDeliv
                    ? (/бесплатно/i.test(mDeliv[2]) ? 0 : (() => { const n = parseInt(mDeliv[2].replace(/\D/g, ''), 10); return Number.isNaN(n) ? null : n; })())
                    : null;
                return {
                    items: cands.length ? [{ price: cands[0].n, sellerPct }] : [],
                    price: cands[0]?.n || 0,
                    sellerPct,
                    isCombo,
                    delivDate,
                    delivCost,
                    snippet: body.slice(0, 2500)
                };
            })()"#,
        ),
        Marketplace::Ozon => (
            "ozon.ru",
            r#"(() => {
                const body = document.body?.innerText || '';
                const head = document.title + ' ' + body.slice(0, 500);
                if (/antibot|доступ ограничен|подтвердите, что вы не бот|cloudflare/i.test(head)) {
                    return { captcha: true };
                }
                if (/товар закончился|нет в наличии/i.test(body.slice(0, 2000))) {
                    return { outOfStock: true };
                }
                const w = document.querySelector('[data-widget="webPrice"]');
                const scope = w || document.body;
                const cands = Array.from(scope.querySelectorAll('span'))
                    .filter(el => {
                        if (el.children.length > 0) return false;
                        const st = getComputedStyle(el);
                        if (st.textDecorationLine && st.textDecorationLine.includes('line-through')) return false;
                        return /^\d[\d\s\u00a0]*₽$/.test((el.innerText || '').trim());
                    })
                    .map(el => parseInt(el.innerText.replace(/\D/g, ''), 10))
                    .filter(n => n > 0)
                    .sort((a, b) => a - b);
                const noOrders = /нет заказов/i.test(body.slice(0, 4000));
                const noRevs = /нет отзывов/i.test(body.slice(0, 2500));
                return {
                    items: cands.length ? [{ price: cands[0] }] : [],
                    price: cands[0] || 0,
                    noOrders,
                    noRevs,
                    snippet: body.slice(0, 2500)
                };
            })()"#,
        ),
        Marketplace::Wildberries => (
            "wildberries.ru",
            r#"(() => {
                const body = document.body?.innerText || '';
                const head = document.title + ' ' + body.slice(0, 400);
                if (/captcha|доступ ограничен|подтвердите, что вы не робот/i.test(head)) {
                    return { captcha: true };
                }
                if (/нет в наличии|товар раскуплен/i.test(body.slice(0, 2000))) {
                    return { outOfStock: true };
                }
                const el = document.querySelector('.price-block__final-price, ins.price-block__final-price, [class*="finalPrice"]');
                const t = (el?.innerText || '').trim();
                const price = parseInt(t.replace(/\D/g, ''), 10) || 0;
                return {
                    items: price ? [{ price }] : [],
                    price,
                    snippet: body.slice(0, 2500)
                };
            })()"#,
        ),
        Marketplace::YandexMarket => (
            "market.yandex.ru",
            r#"(() => {
                const body = document.body?.innerText || '';
                const head = document.title + ' ' + body.slice(0, 500);
                if (/smartcaptcha|вы не робот|подтвердите, что запросы/i.test(head) || location.href.includes('showcaptcha')) {
                    return { captcha: true };
                }
                if (/нет в продаже|товар закончился/i.test(body.slice(0, 2000))) {
                    return { outOfStock: true };
                }
                const el = document.querySelector('[data-auto="price-value"], [data-auto="snippet-price-current"]');
                const price = parseInt((el?.innerText || '').replace(/\D/g, ''), 10) || 0;
                return {
                    items: price ? [{ price }] : [],
                    price,
                    snippet: body.slice(0, 2500)
                };
            })()"#,
        ),
        Marketplace::Avito => (
            "avito.ru",
            r#"(() => {
                const body = document.body?.innerText || '';
                const head = (document.title + ' ' + body.slice(0, 700)).toLowerCase();
                if (/доступ ограничен|проблема с ip|проблем с ip|firewall|captcha|я не робот|подтвердите, что вы не робот/i.test(head) || location.href.includes('captcha')) {
                    return { captcha: true };
                }
                if (/товар зарезервирован|зарезервировано|объявление закрыто|снято с публикации|объявление не найдено|только\s+(?:на\s+)?обмен/i.test(body.slice(0, 7000)) || document.querySelector('[data-marker*="reserved"]')) {
                    return { outOfStock: true };
                }
                const metaP = document.querySelector('meta[itemprop="price"]')?.getAttribute('content') || '';
                const elP = document.querySelector('[data-marker="item-view/item-price"], [itemprop="price"]');
                const price = parseInt((metaP || elP?.innerText || '').replace(/\D/g, ''), 10) || 0;
                const scEl = document.querySelector('[data-marker="seller-rating/score"], [data-marker="seller-info/score"]');
                let sc = (scEl?.innerText || '').trim();
                if (!sc) {
                    const m = body.match(/(\d+[.,]\d+)\s*[\r\n\s★*]+\d+\s*отзыв/i);
                    if (m) sc = m[1];
                }
                const sr = parseFloat(sc.replace(',', '.'));
                const crumbs = (document.querySelector('[data-marker="breadcrumbs"]')?.innerText || '').trim();
                return {
                    items: price ? [{ price }] : [],
                    price,
                    sellerScore: !isNaN(sr) && sr > 0 && sr <= 5 ? sr : null,
                    snippet: crumbs + ' ' + body.slice(0, 2500)
                };
            })()"#,
        ),
    };

    let Ok(val) = browser::navigate_and_eval(client, domain, &offer.url, js).await else {
        return VerifyOutcome::Unchecked;
    };

    if val.get("captcha").and_then(|v| v.as_bool()) == Some(true) {
        return VerifyOutcome::CaptchaBlocked;
    }

    if val.get("outOfStock").and_then(|v| v.as_bool()) == Some(true) {
        return VerifyOutcome::Reject;
    }

    // Проверяем хлебные крошки и характеристики на странице товара (чтобы отсеять платы/свитчи/аксессуары)
    let snippet = val.get("snippet").and_then(|v| v.as_str()).unwrap_or("");
    if !snippet.is_empty() && is_accessory_or_spare(device_name, category_hint, &offer.title, snippet) {
        return VerifyOutcome::Reject;
    }
    if category_hint == Some("Клавиатуры") {
        let s_low = snippet.to_lowercase();
        if s_low.contains("кейкапы и свитчи") || s_low.contains("вид комплектующих\nсвитчи") || s_low.contains("вид комплектующих свитчи") {
            return VerifyOutcome::Reject;
        }
    }

    if offer.marketplace == Marketplace::Avito {
        let s_low = snippet
            .replace(['\u{00a0}', '\u{202f}', '\t', '\r', '\n'], " ")
            .to_lowercase();
        let has_cond = |kw: &str| {
            s_low.contains(&format!("состояние: {kw}"))
                || s_low.contains(&format!("состояние {kw}"))
        };
        let detected = if has_cond("требует ремонта")
            || has_cond("требуется ремонт")
            || has_cond("на запчасти")
        {
            Some(AvitoCondition::NeedsRepair)
        } else if has_cond("удовлетворительное") {
            Some(AvitoCondition::Satisfactory)
        } else if has_cond("хорошее") {
            Some(AvitoCondition::Good)
        } else if has_cond("отличное") {
            Some(AvitoCondition::Excellent)
        } else if has_cond("как новое") {
            Some(AvitoCondition::LikeNew)
        } else if has_cond("новое") {
            Some(AvitoCondition::NewOnly)
        } else if has_cond("б/у") {
            Some(AvitoCondition::UsedOnly)
        } else {
            None
        };
        if let Some(real) = detected {
            offer.condition = Some(match real {
                AvitoCondition::NewOnly => ItemCondition::New,
                AvitoCondition::LikeNew => ItemCondition::LikeNew,
                AvitoCondition::NeedsRepair => ItemCondition::NeedsRepair,
                _ => ItemCondition::Used,
            });
            if avito_cond != AvitoCondition::Any {
                let ok = match avito_cond {
                    AvitoCondition::Any => true,
                    AvitoCondition::UsedOnly => {
                        real != AvitoCondition::NewOnly && real != AvitoCondition::NeedsRepair
                    }
                    other => real == other,
                };
                if !ok {
                    return VerifyOutcome::Reject;
                }
            }
        }
    }

    // На Ozon если у продавца "Нет заказов" и "Нет отзывов" — отсеиваем как подозрительный пустой магазин
    if offer.marketplace == Marketplace::Ozon
        && val.get("noOrders").and_then(|v| v.as_bool()) == Some(true)
        && val.get("noRevs").and_then(|v| v.as_bool()) == Some(true)
    {
        return VerifyOutcome::Reject;
    }

    if let Some(real_price) = val.get("price").and_then(|v| v.as_u64()) {
        if real_price > 0 {
            offer.price_rub = real_price;
            if !offer.delivery_text.contains("проверено") {
                if offer.delivery_text.trim().is_empty() {
                    offer.delivery_text = "✔ проверено".to_string();
                } else {
                    offer.delivery_text = format!("{} · ✔ проверено", offer.delivery_text);
                }
            }
        }
    }
    if let Some(pct) = val.get("sellerPct").and_then(|v| v.as_f64()) {
        offer.seller_rating = Some((pct as f32) / 20.0);
    }
    if let Some(sr) = val.get("sellerScore").and_then(|v| v.as_f64()) {
        offer.seller_rating = Some(sr as f32);
    }
    if val.get("isCombo").and_then(|v| v.as_bool()) == Some(true) {
        offer.is_ali_combo = true;
    }
    if let Some(dc) = val.get("delivCost").and_then(|v| v.as_u64()) {
        offer.delivery_cost_rub = Some(dc);
    }
    if let Some(dd) = val.get("delivDate").and_then(|v| v.as_str()) {
        if !dd.is_empty() {
            let new_text = if offer.delivery_text.contains("проверено") {
                format!("{dd} · ✔ проверено")
            } else {
                dd.to_string()
            };
            let prev_hours = offer.delivery_hours;
            offer.delivery_text = new_text;
            offer.delivery_hours = None;
            if effective_delivery_hours(&offer).is_none() {
                offer.delivery_hours = prev_hours;
            }
        }
    }

    VerifyOutcome::Valid(offer)
}
