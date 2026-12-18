use crate::models::{
    DeliveryCostFilter, DeliveryPreference, ItemCondition, Marketplace, Offer, SearchConfig,
};
use std::collections::HashSet;

// Слова-маркеры аксессуаров/запчастей, которые проверяются только по ЗАГОЛОВКУ
// (в описании настоящих наушников/клавиатур часто пишут «в комплекте кабель, амбушюры, кейс»).
const TITLE_ACCESSORY_KEYWORDS: &[&str] = &[
    "шумопогл",
    "шумоизоляц",
    "шумка",
    "пенок",
    "поролон",
    "poron",
    "foam",
    "кабель",
    "кабели",
    "провод ",
    "провода",
    "шнур",
    "кабель-переходник",
    "переходник",
    "адаптер",
    "разветвитель",
    "удлинитель",
    "кейкап",
    "keycap",
    "чехол",
    "чехлы",
    "сумка для",
    "кейс для",
    "подставка для",
    "держатель для",
    "кронштейн",
    "наклейк",
    "глайды",
    "грипсы",
    "ножки для",
    "амбушюр",
    "насадк",
    "пенки",
    "пуллер",
    "смазка",
    "стабилизатор",
    "пружин",
    "защитное стекло",
    "защитная пленка",
    "защитная плёнка",
    "пленка для",
    "плёнка для",
    "для wooting",
    "для клавиатур",
    "для мыши",
    "для наушников",
    "для монитора",
    "совместим с",
    "набор винтов",
    "коробка от",
    "коробка для",
    "пустая коробка",
    "муляж",
    "макет",
    "дисплей для",
    "экран для",
    "тачскрин",
    "шлейф",
    "задняя крышка",
    "крышка для",
    "акб для",
    "аккумулятор для",
    "батарея для",
    "плата от",
    "плата для",
    "модуль для",
    "для iphone",
    "для айфон",
    "гидрогелев",
    "чехол на",
    "чехол-",
    "ремкомплект",
    "запчаст",
    "воронка",
    "сменные",
    "сменная",
    "губки",
    "ресивер",
    "донгл",
    "зарядное для",
    "док-станция",
    "earpad",
    "eartip",
    "upgrade cable",
    "replacement cable",
    "печатная плата",
    "клавиатурная плата",
    "звуковая плата",
    "sound pack",
    "sound package",
    "positioning board",
    "пластина",
    "для gh60",
];

// Строгие фразы, которые однозначно означают неполный комплект/аксессуар даже в описании.
const STRICT_DESC_KEYWORDS: &[&str] = &[
    "пустая коробка",
    "коробка от ",
    "без наушников",
    "без клавиатуры",
    "без мыши",
    "без монитора",
    "один наушник",
    "левый наушник",
    "правый наушник",
    "только кабель",
    "только плата",
    "только корпус",
    "без свитчей",
    "без кейкапов",
    "kit only",
    "car kit",
    "barebone",
    "pcb only",
    "pcb set",
    "fr4 pcb",
    "aluminum pcb",
    "case only",
    "на запчасти",
    "только обмен",
    "только на обмен",
    "продажи нет",
];

/// Отсекает аксессуары, кабели, шумки, кейкапы и чехлы по названию и описанию.
pub fn is_accessory_or_spare(
    device_name: &str,
    category_hint: Option<&str>,
    offer_title: &str,
    offer_desc: &str,
) -> bool {
    let q_low = device_name
        .replace(['\u{00a0}', '\u{202f}', '\t', '\r', '\n'], " ")
        .to_lowercase();
    let combined = format!("{} {}", offer_title, offer_desc)
        .replace(['\u{00a0}', '\u{202f}', '\t', '\r', '\n'], " ")
        .to_lowercase();
    let title_low = offer_title
        .trim()
        .replace(['\u{00a0}', '\u{202f}', '\t', '\r', '\n'], " ")
        .to_lowercase();

    if title_low.starts_with("для ") && !q_low.starts_with("для ") {
        return true;
    }

    // Если в заголовке есть «... для <Модель>» (например «Кабель ... для Moondrop Variations»),
    // а до «для» нет ни одного токена искомого девайса — это аксессуар для него.
    if !q_low.contains(" для ") && !q_low.contains(" for ") {
        for sep in [" для ", " for "] {
            if let Some((before, after)) = title_low.split_once(sep) {
                let q_tokens: Vec<&str> = q_low
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|t| t.chars().count() >= 3)
                    .collect();
                if !q_tokens.is_empty()
                    && q_tokens.iter().any(|t| after.contains(t))
                    && !q_tokens.iter().any(|t| before.contains(t))
                {
                    return true;
                }
            }
        }
    }

    for kw in TITLE_ACCESSORY_KEYWORDS {
        if title_low.contains(kw) && !q_low.contains(kw) {
            return true;
        }
    }

    for kw in STRICT_DESC_KEYWORDS {
        if combined.contains(kw) && !q_low.contains(kw) {
            return true;
        }
    }

    if let Some(cat) = category_hint {
        match cat {
            "Клавиатуры" => {
                if !q_low.contains("свитч")
                    && !q_low.contains("switch")
                    && (combined.contains("свитчи")
                        || combined.contains("свитч")
                        || combined.contains("свичи")
                        || combined.contains("переключател")
                        || combined.contains("switches")
                        || combined.contains("90 шт")
                        || combined.contains("70 шт")
                        || combined.contains("100 шт")
                        || combined.contains("45 шт")
                        || combined.contains("30 шт")
                        || combined.contains("10 шт"))
                {
                    return true;
                }
            }
            "Мыши" => {
                if combined.contains("коврик")
                    || combined.contains("mousepad")
                    || combined.contains("ресивер для")
                {
                    return true;
                }
            }
            "Мониторы" => {
                if combined.contains("блок питания для") || combined.contains("пульт для") {
                    return true;
                }
            }
            _ => {}
        }
    }

    false
}

/// Проверяет совпадение модели в названии или описании карточки.
pub fn title_matches_device(device_name: &str, offer_title: &str, offer_desc: &str) -> bool {
    let combined = format!("{} {}", offer_title, offer_desc).to_lowercase();
    let compact: String = combined.chars().filter(|c| c.is_alphanumeric()).collect();

    let tokens: Vec<String> = device_name
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.chars().count() >= 2 || (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit())))
        .map(str::to_string)
        .collect();

    if tokens.is_empty() {
        return true;
    }

    let title_words: Vec<&str> = combined
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();

    let token_matches = |idx_t: usize, t: &str| -> bool {
        // Если соседние токены запроса склеены в одно слово (например `KZ EDCPRO` вместо `KZ EDC PRO`),
        // проверяем склейку `tokens[i-1]+t` или `t+tokens[i+1]` на границах слова.
        let adj_pair_match = (idx_t > 0 && {
            let pair = format!("{}{}", tokens[idx_t - 1], t);
            title_words.iter().any(|w| w == &pair) || combined.contains(&pair)
        }) || (idx_t + 1 < tokens.len() && {
            let pair = format!("{}{}", t, tokens[idx_t + 1]);
            title_words.iter().any(|w| w == &pair) || combined.contains(&pair)
        });
        if adj_pair_match {
            return true;
        }
        // Одиночные цифры-версии модели (`2`, `3`, `4`...): проверяются ниже в `digit_tokens_ok`
        // (с учётом римских цифр `ii`/`iii`/`iv` и склейки вроде `zero2`).
        if t.len() == 1 && t.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
        // Короткие буквенные токены (tx, he, se, pro и т.п.) не должны матчиться
        // внутри чужих слов (например `tx` внутри `atx`, `he` внутри `the`).
        if t.chars().count() <= 3 && !t.chars().any(|c| c.is_ascii_digit()) {
            return combined.match_indices(t).any(|(idx, _)| {
                let prev_ok = idx == 0
                    || !combined[..idx]
                        .chars()
                        .next_back()
                        .map(|c| c.is_alphabetic())
                        .unwrap_or(false);
                let after = &combined[idx + t.len()..];
                let next_ok = after
                    .chars()
                    .next()
                    .map(|c| !c.is_alphabetic())
                    .unwrap_or(true);
                prev_ok && next_ok
            });
        }
        if combined.contains(t) || compact.contains(t) {
            return true;
        }
        // Для длинных буквенных слов (>= 5 символов без цифр, например `phillips` -> `philips`)
        // допускаем 1 опечатку (расстояние Левенштейна <= 1)
        if t.chars().count() >= 5 && !t.chars().any(|c| c.is_ascii_digit()) {
            return title_words.iter().any(|w| {
                !w.chars().any(|c| c.is_ascii_digit()) && edit_distance_le_1(t, w)
            });
        }
        false
    };

    let matched = tokens
        .iter()
        .enumerate()
        .filter(|(i, t)| token_matches(*i, t.as_str()))
        .count();

    // Короткие модельные токены с цифрами (60v2, su66, rs6, shp9500, 1000 и т.п.):
    // не склеиваются спереди, а смешанные буквенно-цифровые коды (shp9500, ace68 и т.п.)
    // не склеиваются ещё и сзади (чтобы `shp9500` не матчил `shp9500cy`, `ace68` — `ace68gt`).
    let digit_tokens_ok = tokens
        .iter()
        .filter(|t| t.chars().any(|c| c.is_ascii_digit()))
        .all(|t| {
            let has_alpha = t.chars().any(|c| c.is_alphabetic());
            if has_alpha {
                combined.match_indices(t.as_str()).any(|(idx, _)| {
                    let prev_ok = idx == 0
                        || !combined[..idx]
                            .chars()
                            .next_back()
                            .map(|c| c.is_alphanumeric())
                            .unwrap_or(false);
                    let after = &combined[idx + t.len()..];
                    let next_ok = after
                        .chars()
                        .next()
                        .map(|c| !c.is_alphanumeric())
                        .unwrap_or(true);
                    prev_ok && next_ok
                })
            } else if t.len() == 1 {
                let roman = match t.as_str() {
                    "2" => Some("ii"),
                    "3" => Some("iii"),
                    "4" => Some("iv"),
                    _ => None,
                };
                let word_hit = title_words.iter().any(|w| w == &t.as_str() || roman == Some(*w));
                let pair_hit = tokens
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| *x == t)
                    .any(|(pos, _)| {
                        let prev_pair = (pos > 0).then(|| format!("{}{}", tokens[pos - 1], t));
                        let next_pair =
                            (pos + 1 < tokens.len()).then(|| format!("{}{}", t, tokens[pos + 1]));
                        prev_pair
                            .as_deref()
                            .map(|p| title_words.iter().any(|w| *w == p))
                            .unwrap_or(false)
                            || next_pair
                                .as_deref()
                                .map(|p| title_words.iter().any(|w| *w == p))
                                .unwrap_or(false)
                    });
                // Исключаем десятичные дроби вроде `2.4 ГГц` или `1.2`
                let standalone_non_decimal = combined.match_indices(t.as_str()).any(|(idx, _)| {
                    let prev_ch = combined[..idx].chars().next_back();
                    let next_ch = combined[idx + t.len()..].chars().next();
                    let prev_ok = prev_ch.map(|c| !c.is_alphanumeric() && c != '.' && c != ',').unwrap_or(true);
                    let next_ok = next_ch.map(|c| !c.is_alphanumeric() && c != '.' && c != ',').unwrap_or(true);
                    prev_ok && next_ok
                });
                (word_hit && standalone_non_decimal) || roman.map(|r| title_words.iter().any(|w| *w == r)).unwrap_or(false) || pair_hit
            } else {
                combined.match_indices(t.as_str()).any(|(idx, _)| {
                    idx == 0
                        || !combined[..idx]
                            .chars()
                            .next_back()
                            .map(|c| c.is_alphanumeric())
                            .unwrap_or(false)
                })
            }
        });

    // Жёсткое совпадение: должны присутствовать ВСЕ токены искомого названия (бренд + модель + индекс).
    digit_tokens_ok && matched == tokens.len()
}

fn edit_distance_le_1(a: &str, b: &str) -> bool {
    let la = a.chars().count();
    let lb = b.chars().count();
    if la.abs_diff(lb) > 1 {
        return false;
    }
    if la == lb {
        return a.chars().zip(b.chars()).filter(|(x, y)| x != y).count() <= 1;
    }
    let (short_s, long_s) = if la < lb { (a, b) } else { (b, a) };
    let mut si = short_s.chars();
    let mut li = long_s.chars();
    let mut sc = si.next();
    let mut lc = li.next();
    let mut diffs = 0usize;
    while let (Some(a_ch), Some(b_ch)) = (sc, lc) {
        if a_ch == b_ch {
            sc = si.next();
            lc = li.next();
        } else {
            diffs += 1;
            if diffs > 1 {
                return false;
            }
            lc = li.next();
        }
    }
    true
}

pub fn parse_sheet_price_rub(sheet_price: Option<&str>) -> Option<u64> {
    let sp = sheet_price?;
    let mut digits = String::new();
    let mut started = false;
    for ch in sp.chars() {
        if ch.is_ascii_digit() {
            started = true;
            digits.push(ch);
        } else if started && (ch == ' ' || ch == '\u{00a0}' || ch == '\u{202f}') {
            continue;
        } else if started {
            break;
        }
    }
    let n = digits.parse::<u64>().ok()?;
    if n > 0 { Some(n) } else { None }
}

fn min_reasonable_price(category_hint: Option<&str>, sheet_price: Option<&str>) -> u64 {
    let mut floor = match category_hint {
        Some("Клавиатуры") => 1800,
        Some("Мониторы") => 5000,
        Some("Мыши") => 800,
        _ => 0,
    };

    if let Some(n) = parse_sheet_price_rub(sheet_price) {
        if n >= 1000 {
            floor = floor.max(n / 4); // не ниже 25% от табличной цены
        }
    }

    floor
}

/// Фильтрует предложения по названию, описанию, фото, цене, продавцу, отзывам и доставке.
pub fn filter_and_sort(
    device_name: &str,
    category_hint: Option<&str>,
    sheet_price: Option<&str>,
    offers: Vec<Offer>,
    cfg: &SearchConfig,
) -> Vec<Offer> {
    let min_price = min_reasonable_price(category_hint, sheet_price);
    let mut seen = HashSet::new();

    let mut filtered: Vec<Offer> = offers
        .into_iter()
        .filter(|o| o.price_rub > 0 && o.price_rub >= min_price)
        .filter(|o| title_matches_device(device_name, &o.title, &o.description))
        .filter(|o| !is_accessory_or_spare(device_name, category_hint, &o.title, &o.description))
        .filter(|o| match o.seller_rating {
            Some(r) => r >= cfg.min_seller_rating,
            None => true,
        })
        .filter(|o| {
            if o.marketplace != crate::models::Marketplace::Avito
                && !cfg.allow_no_reviews
                && o.reviews_count == 0
            {
                return false;
            }
            if o.reviews_count > 0 {
                if let Some(r) = o.product_rating {
                    if r < cfg.min_product_rating {
                        return false;
                    }
                }
            }
            true
        })
        .filter(|o| !cfg.hide_ali_combo || !o.is_ali_combo)
        .filter(|o| {
            if cfg.avito_delivery_only && o.marketplace == Marketplace::Avito {
                o.has_avito_delivery == Some(true)
            } else {
                true
            }
        })
        .filter(|o| match cfg.max_delivery_days {
            Some(max_days) if o.marketplace != Marketplace::Avito => {
                effective_delivery_hours(o)
                    .map(|h| h <= max_days.saturating_mul(24))
                    .unwrap_or(false)
            }
            _ => true,
        })
        .filter(|o| match cfg.delivery_cost_filter {
            DeliveryCostFilter::Any => true,
            DeliveryCostFilter::FreeOnly => o.delivery_cost_rub.map(|c| c == 0).unwrap_or(true),
            DeliveryCostFilter::MaxRub(max_c) => o.delivery_cost_rub.map(|c| c <= max_c).unwrap_or(true),
        })
        .filter(|o| {
            let key = format!(
                "{}|{}|{}",
                o.marketplace.label(),
                o.price_rub,
                o.title.to_lowercase()
            );
            seen.insert(key)
        })
        .collect();

    // Отсекаем аномально дешёвые лоты (< 20% от медианы при медиане >= 3000 ₽),
    // если в них всё же просочился аксессуар или запчасть без ключевого слова
    if filtered.len() >= 3 {
        let mut p_sorted: Vec<u64> = filtered.iter().map(|o| o.price_rub).collect();
        p_sorted.sort_unstable();
        let med = p_sorted[p_sorted.len() / 2];
        if med >= 3000 {
            let floor = med / 5;
            filtered.retain(|o| o.price_rub >= floor);
        }
    }

    match cfg.delivery_pref {
        DeliveryPreference::DoesNotMatter => {
            filtered.sort_by_key(|o| {
                (
                    o.price_rub.saturating_add(o.delivery_cost_rub.unwrap_or(0)),
                    effective_delivery_hours(o).unwrap_or(u32::MAX),
                )
            });
        }
        DeliveryPreference::Faster => {
            filtered.sort_by_key(|o| {
                let day_bucket = effective_delivery_hours(o).map(|h| h.div_ceil(24)).unwrap_or(999);
                (
                    day_bucket,
                    o.price_rub.saturating_add(o.delivery_cost_rub.unwrap_or(0)),
                )
            });
        }
    }

    filtered
}

/// Вычисляет рыночный ориентир (цена таблицы или медиана выдачи) и применяет фильтр выгодных предложений.
pub fn annotate_and_filter_deals(
    mut offers: Vec<Offer>,
    sheet_price: Option<&str>,
    cfg: &SearchConfig,
) -> Vec<Offer> {
    if offers.is_empty() {
        return offers;
    }

    // Пересортировка с учётом уточнённой при проверке стоимости доставки
    match cfg.delivery_pref {
        DeliveryPreference::DoesNotMatter => {
            offers.sort_by_key(|o| {
                (
                    o.price_rub.saturating_add(o.delivery_cost_rub.unwrap_or(0)),
                    effective_delivery_hours(o).unwrap_or(u32::MAX),
                )
            });
        }
        DeliveryPreference::Faster => {
            offers.sort_by_key(|o| {
                let day_bucket = effective_delivery_hours(o).map(|h| h.div_ceil(24)).unwrap_or(999);
                (
                    day_bucket,
                    o.price_rub.saturating_add(o.delivery_cost_rub.unwrap_or(0)),
                )
            });
        }
    }

    let mut prices: Vec<u64> = offers
        .iter()
        .map(|o| o.price_rub.saturating_add(o.delivery_cost_rub.unwrap_or(0)))
        .collect();
    prices.sort_unstable();
    // Берём 35-й перцентиль (нижнюю треть выдачи), чтобы дорогие перекупы с быстрой доставкой
    // не завышали искусственно «рыночную цену»
    let market_anchor = prices[prices.len() / 3];

    let ref_price = match parse_sheet_price_rub(sheet_price) {
        Some(sp) if prices.len() >= 3 => Some((sp.saturating_add(market_anchor)) / 2),
        Some(sp) => Some(sp),
        None if prices.len() >= 3 => Some(market_anchor),
        None => None,
    };

    for o in &mut offers {
        let total = o.price_rub.saturating_add(o.delivery_cost_rub.unwrap_or(0));
        o.ref_price_rub = ref_price;
        o.discount_pct = ref_price.and_then(|rp| {
            if rp > 0 {
                let diff = (rp as i128).saturating_sub(total as i128);
                Some(((diff.saturating_mul(100)) / (rp as i128)).clamp(i32::MIN as i128, i32::MAX as i128) as i32)
            } else {
                None
            }
        });
    }

    if cfg.only_great_deals {
        let min_pct = cfg.min_deal_discount_pct as i32;
        offers.retain(|o| o.discount_pct.map(|p| p >= min_pct).unwrap_or(false));
        offers.sort_by(|a, b| {
            b.discount_pct
                .unwrap_or(i32::MIN)
                .cmp(&a.discount_pct.unwrap_or(i32::MIN))
                .then_with(|| a.price_rub.cmp(&b.price_rub))
        });
    }

    offers
}

fn civil_from_days_f(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y as i32, m as u32, d as u32)
}

fn days_from_civil_f(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

pub fn detect_marketplace_condition(title: &str) -> Option<ItemCondition> {
    let low = title
        .replace(['\u{00a0}', '\u{202f}', '\t', '\r', '\n'], " ")
        .to_lowercase();
    if low.contains("уценка")
        || low.contains("уценён")
        || low.contains("уценен")
        || low.contains("витринный образец")
        || low.contains("б/у")
        || low.contains(" бу ")
        || low.contains("(бу)")
    {
        Some(ItemCondition::Used)
    } else {
        None
    }
}

fn find_ru_month_in_token(tok: &str) -> Option<u32> {
    let clean = tok.trim_matches(|c: char| !c.is_alphabetic());
    if clean.is_empty() {
        return None;
    }
    if matches!(clean, "май" | "мая" | "мае" | "маю" | "маем") {
        return Some(5);
    }
    for (prefix, m) in [
        ("янв", 1),
        ("фев", 2),
        ("мар", 3),
        ("апр", 4),
        ("июн", 6),
        ("июл", 7),
        ("авг", 8),
        ("сен", 9),
        ("окт", 10),
        ("ноя", 11),
        ("дек", 12),
    ] {
        if clean.starts_with(prefix) && !clean.starts_with("маркет") {
            return Some(m);
        }
    }
    None
}

fn resolve_year_for_date(cur_y: i32, now_days: i64, m: u32, d: u32) -> i32 {
    if days_from_civil_f(cur_y, m, d) < now_days - 7 {
        cur_y + 1
    } else {
        cur_y
    }
}

fn parse_do_n_days(low: &str) -> Option<u32> {
    let tokens: Vec<&str> = low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    for i in 0..tokens.len() {
        if tokens[i] == "до" {
            if let (Some(num_s), Some(unit)) = (tokens.get(i + 1), tokens.get(i + 2)) {
                if unit.starts_with("дн") || unit.starts_with("ден") || unit.starts_with("day") {
                    if let Ok(days) = num_s.parse::<u32>() {
                        if days > 0 {
                            return Some(days);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Парсит дату или диапазон дат из строки доставки.
/// Для диапазона (например, «с 23 по 28 декабря» или «23–28 дек») возвращает середину с округлением вверх.
fn parse_calendar_delivery_hours(low: &str, now_days: i64) -> Option<u32> {
    let (cur_y, _, _) = civil_from_days_f(now_days);
    let spaced = low
        .replace('–', " - ")
        .replace('—', " - ")
        .replace('-', " - ")
        .replace([',', '(', ')', '·'], " ");
    let tokens: Vec<&str> = spaced.split_whitespace().collect();

    let is_day = |s: &str| -> Option<u32> {
        let trimmed = s.trim_end_matches('.');
        if !trimmed.chars().all(|c| c.is_ascii_digit()) || trimmed.is_empty() {
            return None;
        }
        trimmed.parse::<u32>().ok().filter(|&d| (1..=31).contains(&d))
    };

    for i in 0..tokens.len() {
        if let Some(d1) = is_day(tokens[i]) {
            let m1_opt = tokens.get(i + 1).and_then(|t| find_ru_month_in_token(t));
            let sep_idx = if m1_opt.is_some() { i + 2 } else { i + 1 };
            let is_sep = tokens
                .get(sep_idx)
                .map(|&t| t == "-" || t == "по")
                .unwrap_or(false);
            if is_sep {
                if let Some(d2) = tokens.get(sep_idx + 1).and_then(|t| is_day(t)) {
                    let m2_opt = tokens.get(sep_idx + 2).and_then(|t| find_ru_month_in_token(t));
                    if m1_opt.is_some() || m2_opt.is_some() {
                        let (m1, m2) = match (m1_opt, m2_opt) {
                            (Some(a), Some(b)) => (a, b),
                            (Some(a), None) => (a, a),
                            (None, Some(b)) => {
                                if d1 > d2 {
                                    let prev_m = if b == 1 { 12 } else { b - 1 };
                                    (prev_m, b)
                                } else {
                                    (b, b)
                                }
                            }
                            (None, None) => unreachable!(),
                        };
                        let y1 = resolve_year_for_date(cur_y, now_days, m1, d1);
                        let y2 = if m2 < m1 { y1 + 1 } else { y1 };
                        let z1 = days_from_civil_f(y1, m1, d1);
                        let z2 = days_from_civil_f(y2, m2, d2);
                        let (lo, hi) = if z1 <= z2 { (z1, z2) } else { (z2, z1) };
                        let mid = (lo + hi + 1) / 2;
                        let diff = (mid - now_days).max(1) as u32;
                        return Some(diff.saturating_mul(24));
                    }
                }
            }
        }
    }

    for i in 0..tokens.len() {
        if let Some(d1) = is_day(tokens[i]) {
            if let Some(m1) = tokens.get(i + 1).and_then(|t| find_ru_month_in_token(t)) {
                let y1 = resolve_year_for_date(cur_y, now_days, m1, d1);
                let z1 = days_from_civil_f(y1, m1, d1);
                let diff = (z1 - now_days).max(1) as u32;
                return Some(diff.saturating_mul(24));
            }
        }
    }

    None
}

fn effective_delivery_hours_at(delivery_text: &str, delivery_hours: Option<u32>, now_days: i64) -> Option<u32> {
    let low = delivery_text.to_lowercase();
    if let Some(h) = parse_calendar_delivery_hours(&low, now_days) {
        return Some(h);
    }
    if low.contains("сегодня") {
        return Some(12);
    }
    if low.contains("послезавтра") {
        return Some(48);
    }
    if low.contains("завтра") {
        return Some(24);
    }
    if let Some(days) = parse_do_n_days(&low) {
        let start_off = (days / 2).max(2).min(days);
        let mid_days = (start_off + days + 1) / 2;
        return Some(mid_days.saturating_mul(24));
    }
    delivery_hours
}

pub fn effective_delivery_hours(o: &Offer) -> Option<u32> {
    let now_days = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64
        + 3 * 3600)
        / 86400;
    effective_delivery_hours_at(&o.delivery_text, o.delivery_hours, now_days)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midpoint_date_range_rounds_up() {
        let now_days = days_from_civil_f(2026, 12, 18);
        assert_eq!(
            effective_delivery_hours_at("с 23 по 28 декабря", None, now_days),
            Some(8 * 24)
        );
        assert_eq!(
            effective_delivery_hours_at("23–28 декабря", None, now_days),
            Some(8 * 24)
        );
        assert_eq!(
            effective_delivery_hours_at("с 23 по 27 декабря", None, now_days),
            Some(7 * 24)
        );
        assert_eq!(
            effective_delivery_hours_at("с 29 декабря по 3 января", None, now_days),
            Some(14 * 24)
        );
        assert_eq!(
            effective_delivery_hours_at("29–3 января", None, now_days),
            Some(14 * 24)
        );
        assert_eq!(
            effective_delivery_hours_at("до 10 дней", Some(240), now_days),
            Some(8 * 24)
        );
        assert_eq!(
            effective_delivery_hours_at("доставка за 15 ₽, 20 декабря", None, now_days),
            Some(2 * 24)
        );
        assert_eq!(
            effective_delivery_hours_at("см. на Маркете", None, now_days),
            None
        );
        let oct_days = days_from_civil_f(2026, 10, 15);
        assert_eq!(
            effective_delivery_hours_at("10 января", None, oct_days),
            Some(87 * 24)
        );
        assert_eq!(
            effective_delivery_hours_at("до ПВЗ", Some(72), now_days),
            Some(72)
        );
    }
}
