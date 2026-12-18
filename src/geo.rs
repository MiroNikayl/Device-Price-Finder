use crate::models::GeoLocation;
use anyhow::Result;
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct NominatimPlace {
    display_name: String,
    lat: String,
    lon: String,
    #[serde(default)]
    importance: f64,
}

#[derive(Debug, Clone)]
pub struct PvzOption {
    pub address: String,
    pub wb_dest: i64,
}

/// Геокодирует город или адрес через Nominatim + Photon и строго проверяет совпадение города.
pub async fn resolve_location(client: &Client, query: &str) -> Result<(GeoLocation, Vec<PvzOption>)> {
    let trimmed = query.trim();
    let city_hint = extract_city_hint(trimmed);
    let words: Vec<&str> = trimmed
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| w.chars().count() >= 2)
        .collect();

    let (display_name, lat, lon) = resolve_coords(client, trimmed, &city_hint, &words)
        .await
        .unwrap_or_else(|| ("Москва (по умолчанию)".to_string(), 55.7558, 37.6173));

    let ym_region_id = guess_yandex_region(&display_name, trimmed);
    let avito_slug = guess_avito_slug(&display_name, trimmed);
    let mut wb_dest = guess_wb_dest(&display_name, trimmed);
    let is_default_moscow_dest = wb_dest == -1257786 && !display_name.to_lowercase().contains("москва");
    let pvz_list = if has_street_details(trimmed) || is_default_moscow_dest {
        fetch_nearby_wb_pvz(client, lat, lon, wb_dest).await
    } else {
        Vec::new()
    };
    if let Some(first_pvz) = pvz_list.first() {
        wb_dest = first_pvz.wb_dest;
    }

    let loc = GeoLocation {
        query: trimmed.to_string(),
        display_name,
        lat,
        lon,
        wb_dest,
        nearest_pvz: pvz_list.first().map(|p| p.address.clone()),
        ym_region_id,
        avito_slug,
    };

    Ok((loc, pvz_list))
}

fn has_street_details(q: &str) -> bool {
    let low = q.to_lowercase();
    q.contains(',')
        || q.chars().any(|c| c.is_ascii_digit())
        || ["ул.", "ул ", "улица", "пр.", "пр-т", "проспект", "д.", "дом ", "пер.", "шоссе", "бульвар", "наб.", "пл."]
            .iter()
            .any(|k| low.contains(k))
}

fn extract_city_hint(trimmed: &str) -> String {
    if let Some((first_part, _)) = trimmed.split_once(',') {
        let f = first_part.trim();
        if !f.is_empty() {
            return f.to_string();
        }
    }
    trimmed
        .split_whitespace()
        .find(|w| {
            let low = w.to_lowercase();
            w.chars().count() >= 3
                && !w.chars().all(|c| c.is_ascii_digit())
                && !matches!(low.as_str(), "ул." | "улица" | "пр." | "пр-т" | "проспект" | "дом" | "пер.")
        })
        .unwrap_or(trimmed)
        .to_string()
}

async fn resolve_coords(
    client: &Client,
    trimmed: &str,
    city_hint: &str,
    words: &[&str],
) -> Option<(String, f64, f64)> {
    // 1. Точный запрос в Nominatim с проверкой, что найденный результат относится к city_hint
    if let Some(hit) = geocode_nominatim(client, trimmed, city_hint, words).await {
        return Some(hit);
    }

    // 2. Photon с обязательной проверкой city_hint (чтобы "Видное, Солнечный..." не превратилось в Красноярск)
    if let Some(hit) = geocode_photon(client, trimmed, city_hint, words).await {
        return Some(hit);
    }

    // 3. Поиск просто по городу (city_hint), если улица не найдена в OSM
    if !city_hint.is_empty() && city_hint.to_lowercase() != trimmed.to_lowercase() {
        if let Some(hit) = geocode_nominatim(client, city_hint, city_hint, &[city_hint]).await {
            return Some(hit);
        }
    }

    // 4. Последнее нечисловое слово (если пользователь написал "Солнечный Бульвар 4 Видное")
    if let Some(last_word) = words.iter().rev().find(|w| w.len() >= 3 && !w.chars().all(|c| c.is_ascii_digit())) {
        if let Some(hit) = geocode_nominatim(client, last_word, last_word, &[last_word]).await {
            return Some(hit);
        }
    }

    None
}

async fn geocode_nominatim(
    client: &Client,
    q: &str,
    city_hint: &str,
    query_words: &[&str],
) -> Option<(String, f64, f64)> {
    let url = format!(
        "https://nominatim.openstreetmap.org/search?format=json&limit=5&accept-language=ru&countrycodes=ru,by,kz&q={}",
        urlencoding::encode(q)
    );
    let resp = client
        .get(&url)
        .header("User-Agent", "device-price-finder/0.3 (contact: local-gui)")
        .send()
        .await
        .ok()?;
    let places: Vec<NominatimPlace> = resp.json().await.ok()?;
    if places.is_empty() {
        return None;
    }

    let hint_low = city_hint.to_lowercase();
    let best = places
        .into_iter()
        .filter(|p| {
            let low = p.display_name.to_lowercase();
            hint_low.len() < 3 || low.contains(&hint_low)
        })
        .max_by_key(|p| {
            let low = p.display_name.to_lowercase();
            let word_hits = query_words
                .iter()
                .filter(|w| w.len() >= 3 && low.contains(&w.to_lowercase()))
                .count();
            let imp_score = (p.importance * 50.0) as usize;
            let city_bonus = if low.contains("московская область") || low.contains("городской округ") {
                20
            } else {
                0
            };
            word_hits * 100 + imp_score + city_bonus
        })?;

    let lat = best.lat.parse().ok()?;
    let lon = best.lon.parse().ok()?;
    Some((best.display_name, lat, lon))
}

async fn geocode_photon(
    client: &Client,
    q: &str,
    city_hint: &str,
    query_words: &[&str],
) -> Option<(String, f64, f64)> {
    let url = format!(
        "https://photon.komoot.io/api/?q={}&limit=5",
        urlencoding::encode(q)
    );
    let val: Value = client.get(&url).send().await.ok()?.json().await.ok()?;
    let features = val.get("features")?.as_array()?;

    let hint_low = city_hint.to_lowercase();
    let mut best_score = 0usize;
    let mut best: Option<(String, f64, f64)> = None;

    for feat in features {
        let Some(coords) = feat.pointer("/geometry/coordinates").and_then(|v| v.as_array()) else {
            continue;
        };
        let (Some(lon), Some(lat)) = (
            coords.first().and_then(|v| v.as_f64()),
            coords.get(1).and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        let Some(props) = feat.get("properties") else {
            continue;
        };
        let mut parts = Vec::new();
        for k in ["city", "town", "village", "district", "street", "housenumber", "state"] {
            if let Some(s) = props.get(k).and_then(|v| v.as_str()) {
                if !s.is_empty() {
                    parts.push(s.to_string());
                }
            }
        }
        if parts.is_empty() {
            continue;
        }
        let name = parts.join(", ");
        let low = name.to_lowercase();

        // Обязательно проверяем совпадение города, если он указан
        if hint_low.chars().count() >= 3 && !low.contains(&hint_low) {
            continue;
        }

        let score = query_words
            .iter()
            .filter(|w| w.chars().count() >= 3 && low.contains(&w.to_lowercase()))
            .count();

        if best.is_none() || score > best_score {
            best_score = score;
            best = Some((name, lat, lon));
        }
    }

    best
}

async fn fetch_nearby_wb_pvz(client: &Client, lat: f64, lon: f64, fallback_dest: i64) -> Vec<PvzOption> {
    let xinfo_url = format!(
        "https://user-geo-data.wildberries.ru/get-geo-info?latitude={:.5}&longitude={:.5}",
        lat, lon
    );
    if let Ok(resp) = client.get(&xinfo_url).send().await {
        if let Ok(val) = resp.json::<Value>().await {
            if let Some(dest) = val
                .get("destinations")
                .and_then(|d| d.as_array())
                .and_then(|arr| arr.last())
                .and_then(|v| v.as_i64())
                .or_else(|| val.get("xinfo").and_then(|x| x.as_str()).and_then(parse_dest_from_xinfo))
            {
                let addr = val
                    .get("address")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Ближайший ПВЗ по координатам")
                    .to_string();
                return vec![PvzOption {
                    address: addr,
                    wb_dest: dest,
                }];
            }
        }
    }

    vec![PvzOption {
        address: "Автоопределение по городу".to_string(),
        wb_dest: fallback_dest,
    }]
}

fn parse_dest_from_xinfo(xinfo: &str) -> Option<i64> {
    for part in xinfo.split('&') {
        if let Some(v) = part.strip_prefix("dest=") {
            if let Ok(n) = v.split(',').last()?.parse::<i64>() {
                return Some(n);
            }
        }
    }
    None
}

fn guess_wb_dest(display: &str, raw: &str) -> i64 {
    let s = format!("{} {}", display, raw).to_lowercase();
    if s.contains("санкт-петербург") || s.contains("петербург") || s.contains("спб") {
        -1185367
    } else if s.contains("новосибирск") {
        -364741
    } else if s.contains("екатеринбург") {
        -1113276
    } else if s.contains("казань") {
        -2133464
    } else if s.contains("краснодар") {
        123585595
    } else if s.contains("нижний новгород") {
        -1142068
    } else if s.contains("владивосток") {
        -5818883
    } else {
        -1257786 // Москва и МО
    }
}

fn guess_yandex_region(display: &str, raw: &str) -> i64 {
    let s = format!("{} {}", display, raw).to_lowercase();
    if s.contains("санкт-петербург") || s.contains("петербург") || s.contains("спб") {
        2
    } else if s.contains("новосибирск") {
        65
    } else if s.contains("екатеринбург") {
        54
    } else if s.contains("казань") {
        43
    } else if s.contains("краснодар") {
        35
    } else if s.contains("нижний новгород") {
        47
    } else if s.contains("владивосток") {
        75
    } else if s.contains("воронеж") {
        193
    } else if s.contains("самара") {
        51
    } else if s.contains("ростов") {
        39
    } else if s.contains("уфа") {
        172
    } else if s.contains("челябинск") {
        56
    } else if s.contains("красноярск") {
        62
    } else {
        213 // Москва и МО
    }
}

fn guess_avito_slug(display: &str, raw: &str) -> String {
    let s = format!("{} {}", display, raw).to_lowercase();
    let slug = if s.contains("санкт-петербург") || s.contains("петербург") || s.contains("спб") {
        "sankt-peterburg"
    } else if s.contains("видное") {
        "vidnoe"
    } else if s.contains("сочи") {
        "sochi"
    } else if s.contains("новосибирск") {
        "novosibirsk"
    } else if s.contains("екатеринбург") {
        "ekaterinburg"
    } else if s.contains("казань") {
        "kazan"
    } else if s.contains("краснодар") {
        "krasnodar"
    } else if s.contains("нижний новгород") {
        "nizhniy_novgorod"
    } else if s.contains("владивосток") {
        "vladivostok"
    } else if s.contains("воронеж") {
        "voronezh"
    } else if s.contains("самара") {
        "samara"
    } else if s.contains("ростов-на-дону") || s.contains("ростовская") {
        "rostov-na-donu"
    } else if s.contains("уфа") {
        "ufa"
    } else if s.contains("челябинск") {
        "chelyabinsk"
    } else if s.contains("красноярск") {
        "krasnoyarsk"
    } else if s.contains("пермь") {
        "perm"
    } else if s.contains("волгоград") {
        "volgograd"
    } else if s.contains("омск") {
        "omsk"
    } else if s.contains("тюмень") {
        "tyumen"
    } else if s.contains("саратов") {
        "saratov"
    } else if s.contains("калининград") {
        "kaliningrad"
    } else if s.contains("тула") {
        "tula"
    } else if s.contains("рязань") {
        "ryazan"
    } else if s.contains("ярославль") {
        "yaroslavl"
    } else if s.contains("тверь") {
        "tver"
    } else if s.contains("балашиха") {
        "balashikha"
    } else if s.contains("подольск") {
        "podolsk"
    } else if s.contains("химки") {
        "khimki"
    } else if s.contains("мытищи") {
        "mytischi"
    } else if s.contains("королёв") || s.contains("королев") {
        "korolev"
    } else if s.contains("люберцы") {
        "lyubertsy"
    } else if s.contains("одинцово") {
        "odintsovo"
    } else if s.contains("красногорск") {
        "krasnogorsk"
    } else {
        return translit_avito_city(&extract_city_hint(raw));
    };
    slug.to_string()
}

fn translit_avito_city(city: &str) -> String {
    let mut out = String::new();
    for ch in city.trim().to_lowercase().chars() {
        let mapped = match ch {
            'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d",
            'е' | 'ё' => "e", 'ж' => "zh", 'з' => "z", 'и' => "i", 'й' => "y",
            'к' => "k", 'л' => "l", 'м' => "m", 'н' => "n", 'о' => "o",
            'п' => "p", 'р' => "r", 'с' => "s", 'т' => "t", 'у' => "u",
            'ф' => "f", 'х' => "kh", 'ц' => "ts", 'ч' => "ch", 'ш' => "sh",
            'щ' => "sch", 'ы' => "y", 'э' => "e", 'ю' => "yu", 'я' => "ya",
            'ъ' | 'ь' => "",
            ' ' | '-' => "_",
            c if c.is_ascii_alphanumeric() => {
                out.push(c);
                continue;
            }
            _ => continue,
        };
        out.push_str(mapped);
    }
    let clean = out.trim_matches('_').to_string();
    if clean.is_empty() { "moskva".to_string() } else { clean }
}
