#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod browser;
mod filter;
mod geo;
mod history;
mod markets;
mod models;
mod settings;
mod verify;
mod webview_host;

use eframe::egui;
use history::SearchHistory;
use models::{
    AvitoCategory, AvitoCondition, AvitoScope, DeliveryCostFilter, DeliveryPreference,
    GeoLocation, ItemCondition, Marketplace, Offer, SearchConfig, ViewMode,
};
use reqwest::Client;
use settings::PersistedSettings;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

enum WorkerMsg {
    LocationResolved(GeoLocation),
    GeoError(String),
    Progress(u64, f32, String),
    SingleDeviceDone(u64, String, String, Vec<Offer>, Vec<String>),
    ScanAborted(u64),
}

struct DisplayOffer {
    offer: Offer,
    total_price_rub: u64,
    location_display: String,
    delivery_display: String,
    rating_display: String,
    seller_display: String,
}

fn mp_index(mp: Marketplace) -> usize {
    match mp {
        Marketplace::Wildberries => 0,
        Marketplace::Ozon => 1,
        Marketplace::AliExpress => 2,
        Marketplace::YandexMarket => 3,
        Marketplace::Avito => 4,
    }
}

fn build_display_offers(offers: Vec<Offer>) -> (Vec<DisplayOffer>, [usize; 5]) {
    let mut counts = [0usize; 5];
    let mut out = Vec::with_capacity(offers.len());
    for o in offers {
        counts[mp_index(o.marketplace)] += 1;
        let total_price_rub = o.price_rub.saturating_add(o.delivery_cost_rub.unwrap_or(0));
        let d_cost = match o.delivery_cost_rub {
            Some(0) | None => String::new(),
            Some(c) => format!(" · доставка ~{c} ₽"),
        };
        let location_display = o
            .location_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("📍 {s}"))
            .unwrap_or_default();
        let d_disp = format_delivery_with_dates(&o);
        let is_placeholder_deliv = matches!(
            d_disp.trim(),
            "см. на Avito" | "см. на WB" | "см. на Ozon" | "доставка AliExpress" | ""
        ) && d_cost.is_empty();
        let delivery_display = if !is_placeholder_deliv && !d_disp.trim().is_empty() {
            if d_disp.trim() == "✔ проверено" {
                "✔ проверено".to_string()
            } else {
                format!("🚚 {d_disp}{d_cost}")
            }
        } else {
            String::new()
        };
        let rating_display = match o.product_rating {
            Some(r) => format!("★ {r:.1} ({} отз.)", o.reviews_count),
            None => format!("Без рейтинга ({} отз.)", o.reviews_count),
        };
        let seller_display = match o.seller_rating {
            Some(r) => format!("{} ({r:.1})", o.seller_name),
            None => o.seller_name.clone(),
        };
        out.push(DisplayOffer {
            offer: o,
            total_price_rub,
            location_display,
            delivery_display,
            rating_display,
            seller_display,
        });
    }
    (out, counts)
}

fn referer_for_image_url(url: &str) -> Option<&'static str> {
    if url.contains("wb.ru") || url.contains("wbbasket.ru") || url.contains("wildberries.ru") {
        Some("https://www.wildberries.ru/")
    } else if url.contains("ozone.ru") || url.contains("ozon.ru") {
        Some("https://www.ozon.ru/")
    } else if url.contains("alicdn.com") || url.contains("aliexpress.") {
        Some("https://aliexpress.ru/")
    } else if url.contains("avito.st") || url.contains("avito.ru") {
        Some("https://www.avito.ru/")
    } else if url.contains("yandex.net") || url.contains("yandex.ru") {
        Some("https://market.yandex.ru/")
    } else {
        None
    }
}

fn is_safe_http_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

struct ScanDropGuard {
    search_id: u64,
    completed: bool,
    inbox: Arc<Mutex<Vec<WorkerMsg>>>,
    ctx: egui::Context,
}

impl Drop for ScanDropGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.inbox
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(WorkerMsg::ScanAborted(self.search_id));
            self.ctx.request_repaint();
        }
    }
}

type ImgCache = Arc<Mutex<HashMap<String, Option<egui::TextureHandle>>>>;
type ImgLoading = Arc<Mutex<HashSet<String>>>;

struct AppState {
    rt: tokio::runtime::Runtime,
    client: Client,

    // Маркетплейсы
    use_wb: bool,
    use_ozon: bool,
    use_ali: bool,
    use_ym: bool,
    use_avito: bool,
    avito_scope: AvitoScope,
    avito_condition: AvitoCondition,
    avito_category: AvitoCategory,
    avito_delivery_only: bool,

    // Гео
    address_input: String,
    location: GeoLocation,
    geo_busy: bool,

    // Сортировки и фильтры
    delivery_pref: DeliveryPreference,
    max_delivery_days_enabled: bool,
    max_delivery_days_input: String,
    delivery_cost_mode: u8,
    delivery_cost_max_input: String,
    min_deal_discount_pct: u32,
    hide_ali_combo: bool,
    allow_no_reviews: bool,
    min_seller_rating: f32,
    view_mode: ViewMode,

    // Пассивное сохранение настроек и история
    last_saved_settings: PersistedSettings,
    settings_dirty_since: Option<Instant>,
    history: SearchHistory,
    viewing_cache_ts: Option<u64>,

    // Поиск девайса
    device_query: String,
    last_query: String,
    is_scanning: bool,
    search_id: u64,
    search_abort: Option<tokio::task::AbortHandle>,
    scan_progress: f32,
    status_line: String,

    // Результаты
    raw_verified_offers: Vec<Offer>,
    display_offers: Vec<DisplayOffer>,
    mp_counts: [usize; 5],
    warnings: Vec<String>,
    result_filter_mps: HashSet<Marketplace>,

    // Кеш загруженных фото карточек
    img_cache: ImgCache,
    img_loading: ImgLoading,
    img_sem: Arc<tokio::sync::Semaphore>,
    mp_icons: HashMap<Marketplace, egui::TextureHandle>,

    inbox: Arc<Mutex<Vec<WorkerMsg>>>,
}

fn load_embedded_icon(ctx: &egui::Context, name: &str, bytes: &[u8]) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture(name.to_owned(), color_img, egui::TextureOptions::LINEAR))
}

fn load_marketplace_icons(ctx: &egui::Context) -> HashMap<Marketplace, egui::TextureHandle> {
    let mut map = HashMap::new();
    let pairs: [(Marketplace, &str, &[u8]); 5] = [
        (Marketplace::Wildberries, "mp_icon_wb", include_bytes!("../assets/icons/wb.png")),
        (Marketplace::Ozon, "mp_icon_ozon", include_bytes!("../assets/icons/ozon.png")),
        (Marketplace::AliExpress, "mp_icon_ali", include_bytes!("../assets/icons/ali.png")),
        (Marketplace::YandexMarket, "mp_icon_ym", include_bytes!("../assets/icons/ym.png")),
        (Marketplace::Avito, "mp_icon_avito", include_bytes!("../assets/icons/avito.png")),
    ];
    for (mp, name, bytes) in pairs {
        if let Some(tex) = load_embedded_icon(ctx, name, bytes) {
            map.insert(mp, tex);
        }
    }
    map
}

impl AppState {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_style(&cc.egui_ctx);
        let mp_icons = load_marketplace_icons(&cc.egui_ctx);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");

        let client = Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .timeout(Duration::from_secs(20))
            .build()
            .expect("reqwest client");

        let inbox = Arc::new(Mutex::new(Vec::new()));
        let saved = settings::load();
        let history = history::load();

        Self {
            rt,
            client,
            use_wb: saved.use_wb,
            use_ozon: saved.use_ozon,
            use_ali: saved.use_ali,
            use_ym: saved.use_ym,
            use_avito: saved.use_avito,
            avito_scope: saved.avito_scope,
            avito_condition: saved.avito_condition,
            avito_category: saved.avito_category,
            avito_delivery_only: saved.avito_delivery_only,
            address_input: saved.address_input.clone(),
            location: saved.location.clone(),
            geo_busy: false,
            delivery_pref: saved.delivery_pref,
            max_delivery_days_enabled: saved.max_delivery_days_enabled,
            max_delivery_days_input: saved.max_delivery_days_input.clone(),
            delivery_cost_mode: saved.delivery_cost_mode,
            delivery_cost_max_input: saved.delivery_cost_max_input.clone(),
            min_deal_discount_pct: 30,
            hide_ali_combo: saved.hide_ali_combo,
            allow_no_reviews: saved.allow_no_reviews,
            min_seller_rating: saved.min_seller_rating,
            view_mode: saved.view_mode,
            last_saved_settings: saved,
            settings_dirty_since: None,
            history,
            viewing_cache_ts: None,
            device_query: String::new(),
            last_query: String::new(),
            is_scanning: false,
            search_id: 0,
            search_abort: None,
            scan_progress: 0.0,
            status_line: "Выберите маркетплейсы и введите название товара.".to_string(),
            raw_verified_offers: Vec::new(),
            display_offers: Vec::new(),
            mp_counts: [0; 5],
            warnings: Vec::new(),
            result_filter_mps: HashSet::new(),
            img_cache: Arc::new(Mutex::new(HashMap::new())),
            img_loading: Arc::new(Mutex::new(HashSet::new())),
            img_sem: Arc::new(tokio::sync::Semaphore::new(8)),
            mp_icons,
            inbox,
        }
    }

    fn selected_marketplaces(&self) -> Vec<Marketplace> {
        let mut out = Vec::new();
        if self.use_wb {
            out.push(Marketplace::Wildberries);
        }
        if self.use_ozon {
            out.push(Marketplace::Ozon);
        }
        if self.use_ali {
            out.push(Marketplace::AliExpress);
        }
        if self.use_ym {
            out.push(Marketplace::YandexMarket);
        }
        if self.use_avito {
            out.push(Marketplace::Avito);
        }
        out
    }

    fn snapshot_settings(&self) -> PersistedSettings {
        PersistedSettings {
            use_wb: self.use_wb,
            use_ozon: self.use_ozon,
            use_ali: self.use_ali,
            use_ym: self.use_ym,
            use_avito: self.use_avito,
            avito_scope: self.avito_scope,
            avito_condition: self.avito_condition,
            avito_category: self.avito_category,
            avito_delivery_only: self.avito_delivery_only,
            address_input: self.address_input.clone(),
            location: self.location.clone(),
            delivery_pref: self.delivery_pref,
            max_delivery_days_enabled: self.max_delivery_days_enabled,
            max_delivery_days_input: self.max_delivery_days_input.clone(),
            delivery_cost_mode: self.delivery_cost_mode,
            delivery_cost_max_input: self.delivery_cost_max_input.clone(),
            hide_ali_combo: self.hide_ali_combo,
            allow_no_reviews: self.allow_no_reviews,
            min_seller_rating: self.min_seller_rating,
            view_mode: self.view_mode,
        }
    }

    fn maybe_persist_settings(&mut self, ctx: Option<&egui::Context>, force: bool) {
        let current = self.snapshot_settings();
        if current != self.last_saved_settings {
            if force {
                if settings::save(&current) {
                    self.last_saved_settings = current;
                }
                self.settings_dirty_since = None;
            } else {
                let since = self.settings_dirty_since.get_or_insert_with(Instant::now);
                let debounce = Duration::from_millis(500);
                let elapsed = since.elapsed();
                if elapsed >= debounce {
                    if settings::save(&current) {
                        self.last_saved_settings = current;
                    }
                    self.settings_dirty_since = None;
                } else if let Some(c) = ctx {
                    c.request_repaint_after(debounce.saturating_sub(elapsed));
                }
            }
        } else {
            self.settings_dirty_since = None;
        }
    }

    fn build_config(&self) -> SearchConfig {
        let delivery_cost_filter = match self.delivery_cost_mode {
            1 => DeliveryCostFilter::FreeOnly,
            2 => DeliveryCostFilter::MaxRub(
                self.delivery_cost_max_input.trim().parse::<u64>().unwrap_or(200),
            ),
            _ => DeliveryCostFilter::Any,
        };
        let max_delivery_days = if self.max_delivery_days_enabled {
            self.max_delivery_days_input
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|&d| d > 0)
        } else {
            None
        };
        SearchConfig {
            marketplaces: self.selected_marketplaces(),
            location: self.location.clone(),
            delivery_pref: self.delivery_pref,
            max_delivery_days,
            delivery_cost_filter,
            avito_scope: self.avito_scope,
            avito_condition: self.avito_condition,
            avito_category: self.avito_category,
            avito_delivery_only: self.avito_delivery_only,
            only_great_deals: false,
            min_deal_discount_pct: self.min_deal_discount_pct,
            hide_ali_combo: self.hide_ali_combo,
            min_seller_rating: self.min_seller_rating,
            allow_no_reviews: self.allow_no_reviews,
            min_product_rating: 4.0,
        }
    }

    fn resolve_geo(&mut self, ctx: egui::Context) {
        if self.geo_busy || self.address_input.trim().is_empty() {
            return;
        }
        self.geo_busy = true;
        self.status_line = "Определяю координаты и ближайший пункт доставки...".to_string();
        let client = self.client.clone();
        let query = self.address_input.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            match geo::resolve_location(&client, &query).await {
                Ok((loc, _)) => {
                    inbox
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(WorkerMsg::LocationResolved(loc));
                }
                Err(e) => {
                    inbox
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(WorkerMsg::GeoError(format!("Ошибка гео: {e}")));
                }
            }
            ctx.request_repaint();
        });
    }

    fn cancel_search(&mut self) {
        if let Some(handle) = self.search_abort.take() {
            handle.abort();
        }
        self.search_id = self.search_id.wrapping_add(1);
        self.is_scanning = false;
        self.scan_progress = 0.0;
        self.status_line = "Поиск отменён.".to_string();
        let client = self.client.clone();
        self.rt.spawn(async move {
            webview_host::hide_window();
            webview_host::shutdown_if_hidden();
            browser::close_browser_if_launched(&client).await;
        });
    }

    fn reapply_local_filters(&mut self) {
        if self.raw_verified_offers.is_empty() || self.last_query.is_empty() {
            return;
        }
        let cfg = self.build_config();
        let filtered =
            filter::filter_and_sort(&self.last_query, None, None, self.raw_verified_offers.clone(), &cfg);
        let annotated = filter::annotate_and_filter_deals(filtered, None, &cfg);
        let (disp, counts) = build_display_offers(annotated);
        self.display_offers = disp;
        self.mp_counts = counts;
    }

    fn open_cached_search(&mut self, idx: usize) {
        let Some(entry) = self.history.cached_searches.get(idx).cloned() else {
            return;
        };
        self.device_query = entry.query.clone();
        self.last_query = entry.query.clone();
        self.raw_verified_offers = entry.raw_offers;
        self.warnings.clear();
        self.result_filter_mps.clear();
        self.viewing_cache_ts = Some(entry.timestamp_unix);
        self.reapply_local_filters();
        let count = self.display_offers.len();
        self.status_line = format!(
            "Открыт кэш «{}» ({}): предложений — {count}",
            entry.query,
            history::format_relative_time(entry.timestamp_unix)
        );
    }

    fn close_results_to_history(&mut self) {
        self.raw_verified_offers.clear();
        self.display_offers.clear();
        self.mp_counts = [0; 5];
        self.warnings.clear();
        self.result_filter_mps.clear();
        self.viewing_cache_ts = None;
        self.status_line = "Выберите маркетплейсы и введите название товара.".to_string();
    }

    fn search_device(&mut self, ctx: egui::Context) {
        let query = self.device_query.trim().to_string();
        if query.is_empty() || self.is_scanning {
            return;
        }
        let cfg = self.build_config();
        if cfg.marketplaces.is_empty() {
            self.status_line = "Выберите хотя бы один маркетплейс!".to_string();
            return;
        }

        {
            let mut cache = self.img_cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() > 250 {
                cache.clear();
            }
        }

        self.search_id = self.search_id.wrapping_add(1);
        let my_search_id = self.search_id;
        self.last_query = query.clone();
        self.viewing_cache_ts = None;
        self.history.record_query(&query);
        history::save(&self.history);
        self.is_scanning = true;
        self.scan_progress = 0.05;
        self.raw_verified_offers.clear();
        self.display_offers.clear();
        self.mp_counts = [0; 5];
        self.warnings.clear();
        self.result_filter_mps.clear();
        self.status_line = format!("Запуск фонового движка для «{query}»...");

        let client = self.client.clone();
        let inbox = self.inbox.clone();
        let join = self.rt.spawn(async move {
            let mut guard = ScanDropGuard {
                search_id: my_search_id,
                completed: false,
                inbox: inbox.clone(),
                ctx: ctx.clone(),
            };
            let mut launch_warnings = Vec::new();
            webview_host::hide_window();
            let push_prog = |p: f32, msg: String| {
                inbox
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(WorkerMsg::Progress(my_search_id, p, msg));
                ctx.request_repaint();
            };
            if !browser::is_browser_ready(&client).await {
                #[cfg(windows)]
                push_prog(0.08, "Запуск встроенного движка / браузера...".to_string());
                #[cfg(not(windows))]
                push_prog(0.08, "Запуск браузера (CDP 127.0.0.1:9222)...".to_string());
                if let Err(e) = browser::launch_verification_browser(&client, &[]).await {
                    launch_warnings.push(format!("Браузер: {e}"));
                }
            } else if !webview_host::is_running() {
                browser::minimize_browser(&client).await;
            }
            let (raw_offers, mut warnings) =
                markets::search_all_with_progress(&client, &query, &cfg, |idx, total, mp| {
                    let p = 0.15 + 0.55 * (idx as f32 - 0.5) / (total as f32);
                    push_prog(p, format!("Поиск на {mp} ({idx}/{total})..."));
                })
                .await;
            warnings.extend(launch_warnings);
            push_prog(0.75, "Фильтрация и сортировка предложений...".to_string());
            let filtered = filter::filter_and_sort(&query, None, None, raw_offers.clone(), &cfg);
            push_prog(0.84, "Проверка цен и наличия топ-карточек...".to_string());
            let report = verify::verify_top_offers(&client, &query, None, filtered, &cfg, 3).await;
            warnings.extend(report.warnings);
            let merged_raw: Vec<Offer> = raw_offers
                .into_iter()
                .filter(|o| !report.rejected_urls.contains(&o.url))
                .map(|o| report.updated_by_url.get(&o.url).cloned().unwrap_or(o))
                .collect();
            push_prog(0.95, "Завершение и выгрузка фонового движка...".to_string());
            let has_captcha = warnings.iter().any(|w| {
                let lw = w.to_lowercase();
                lw.contains("капч") || lw.contains("проверку") || lw.contains("captcha")
            });
            if has_captcha {
                if webview_host::is_running() {
                    webview_host::show_window();
                } else {
                    browser::restore_browser(&client).await;
                }
            } else if webview_host::is_running() {
                webview_host::hide_window();
                webview_host::shutdown_if_hidden();
            } else {
                browser::close_browser_if_launched(&client).await;
            }
            guard.completed = true;
            let search_city = cfg.location.display_name.clone();
            inbox
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(WorkerMsg::SingleDeviceDone(
                    my_search_id,
                    query,
                    search_city,
                    merged_raw,
                    warnings,
                ));
            ctx.request_repaint();
        });
        self.search_abort = Some(join.abort_handle());
    }

    fn ensure_image(&self, ctx: &egui::Context, raw_url: &str) -> Option<egui::TextureHandle> {
        if raw_url.is_empty() {
            return None;
        }
        let url: std::borrow::Cow<'_, str> = if raw_url.starts_with("//") {
            std::borrow::Cow::Owned(format!("https:{raw_url}"))
        } else {
            std::borrow::Cow::Borrowed(raw_url)
        };

        if let Some(entry) = self
            .img_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(url.as_ref())
        {
            return entry.clone();
        }

        let url_owned = url.into_owned();
        {
            let mut loading = self.img_loading.lock().unwrap_or_else(|e| e.into_inner());
            if loading.contains(&url_owned) {
                return None;
            }
            loading.insert(url_owned.clone());
        }

        let client = self.client.clone();
        let cache = self.img_cache.clone();
        let loading = self.img_loading.clone();
        let sem = self.img_sem.clone();
        let ctx_c = ctx.clone();

        self.rt.spawn(async move {
            let _permit = sem.acquire_owned().await;
            let mut loaded: Option<egui::TextureHandle> = None;

            for attempt in 0..2 {
                if attempt > 0 {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                }
                let mut req = client
                    .get(&url_owned)
                    .header("Accept", "image/webp,image/png,image/jpeg,*/*;q=0.8")
                    .header("Accept-Language", "ru-RU,ru;q=0.9,en;q=0.8")
                    .timeout(Duration::from_secs(10));
                if let Some(ref_url) = referer_for_image_url(&url_owned) {
                    req = req.header("Referer", ref_url);
                }
                let resp = match req.send().await {
                    Ok(r) => r,
                    Err(_) => continue,
                };
                if resp.status().as_u16() == 404 || resp.status().as_u16() == 410 {
                    break;
                }
                if !resp.status().is_success() {
                    continue;
                }
                if resp.content_length().map(|n| n > 5 * 1024 * 1024).unwrap_or(false) {
                    break;
                }
                if let Ok(bytes) = resp.bytes().await {
                    if bytes.len() > 5 * 1024 * 1024 {
                        break;
                    }
                    let decoded = tokio::task::spawn_blocking(move || {
                        let dyn_img = image::load_from_memory(&bytes).ok()?;
                        let resized = dyn_img
                            .resize(144, 144, image::imageops::FilterType::Triangle)
                            .to_rgba8();
                        let mut canvas = image::RgbaImage::from_pixel(
                            144,
                            144,
                            image::Rgba([20, 20, 32, 255]),
                        );
                        let x_off = ((144 - resized.width()) / 2) as i64;
                        let y_off = ((144 - resized.height()) / 2) as i64;
                        image::imageops::overlay(&mut canvas, &resized, x_off, y_off);
                        Some(egui::ColorImage::from_rgba_unmultiplied(
                            [144, 144],
                            canvas.as_raw(),
                        ))
                    })
                    .await
                    .ok()
                    .flatten();

                    if let Some(color_img) = decoded {
                        loaded = Some(ctx_c.load_texture(
                            url_owned.clone(),
                            color_img,
                            egui::TextureOptions::LINEAR,
                        ));
                        break;
                    } else {
                        break;
                    }
                }
            }

            cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(url_owned.clone(), loaded);
            loading
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&url_owned);
            ctx_c.request_repaint();
        });

        None
    }

    fn drain_inbox(&mut self) {
        let msgs: Vec<WorkerMsg> = self
            .inbox
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        for msg in msgs {
            match msg {
                WorkerMsg::LocationResolved(loc) => {
                    self.geo_busy = false;
                    self.status_line = format!("Локация: {}", loc.display_name);
                    self.location = loc;
                }
                WorkerMsg::GeoError(text) => {
                    self.geo_busy = false;
                    self.status_line = text;
                }
                WorkerMsg::Progress(sid, p, msg) => {
                    if sid == self.search_id {
                        self.scan_progress = p.clamp(0.0, 1.0);
                        self.status_line = msg;
                    }
                }
                WorkerMsg::SingleDeviceDone(sid, query, search_city, merged_raw, warnings) => {
                    if sid != self.search_id {
                        continue;
                    }
                    self.is_scanning = false;
                    self.search_abort = None;
                    self.scan_progress = 1.0;
                    self.raw_verified_offers = merged_raw;
                    self.viewing_cache_ts = None;
                    self.reapply_local_filters();
                    let count = self.display_offers.len();
                    let min_price_rub = self
                        .display_offers
                        .iter()
                        .map(|d| d.total_price_rub)
                        .min();
                    let mut mps = Vec::new();
                    for mp in [
                        Marketplace::Wildberries,
                        Marketplace::Ozon,
                        Marketplace::AliExpress,
                        Marketplace::YandexMarket,
                        Marketplace::Avito,
                    ] {
                        if self.mp_counts[mp_index(mp)] > 0 {
                            mps.push(mp);
                        }
                    }
                    self.history.record_results(
                        &query,
                        &search_city,
                        self.raw_verified_offers.clone(),
                        min_price_rub,
                        count,
                        mps,
                    );
                    history::save(&self.history);
                    self.warnings = warnings;
                    self.status_line =
                        format!("Поиск «{query}» завершён: найдено предложений — {count}");
                }
                WorkerMsg::ScanAborted(sid) => {
                    if sid == self.search_id && self.is_scanning {
                        self.is_scanning = false;
                        self.search_abort = None;
                        self.scan_progress = 0.0;
                        self.status_line = "Поиск прерван.".to_string();
                    }
                }
            }
        }
    }
}

impl eframe::App for AppState {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.maybe_persist_settings(None, true);
        if let Some(handle) = self.search_abort.take() {
            handle.abort();
        }
        webview_host::hide_window();
        webview_host::shutdown_if_hidden();
        browser::close_browser_sync();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_inbox();

        egui::SidePanel::left("controls")
            .resizable(false)
            .exact_width(332.0)
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .fill(egui::Color32::from_rgb(13, 16, 25))
                    .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(30, 36, 54)))
                    .inner_margin(egui::Margin {
                        left: 14.0,
                        right: 6.0,
                        top: 14.0,
                        bottom: 14.0,
                    }),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .show(ui, |ui| {
                        let card_w = (ui.available_width() - 10.0).max(260.0);
                        let mut filter_changed = false;

                        ui.allocate_ui_with_layout(
                            egui::vec2(card_w, 38.0),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let (badge_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(34.0, 34.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    badge_rect,
                                    10.0,
                                    egui::Color32::from_rgb(99, 102, 241),
                                );
                                ui.painter().rect_stroke(
                                    badge_rect,
                                    10.0,
                                    egui::Stroke::new(
                                        1.0_f32,
                                        egui::Color32::from_rgb(165, 180, 252),
                                    ),
                                );
                                ui.painter().text(
                                    badge_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "₽",
                                    egui::FontId::proportional(19.0),
                                    egui::Color32::WHITE,
                                );
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(
                                        egui::RichText::new("Device Price Finder")
                                            .strong()
                                            .size(16.0)
                                            .color(egui::Color32::from_rgb(248, 250, 252)),
                                    );
                                    ui.label(
                                        egui::RichText::new("Умный поиск выгодных цен")
                                            .size(11.5)
                                            .color(egui::Color32::from_rgb(148, 163, 184)),
                                    );
                                });
                            },
                        );

                        panel_card(ui, card_w, |ui, inner_w| {
                            ui.horizontal(|ui| {
                                ui.set_width(inner_w);
                                ui.label(
                                    egui::RichText::new("Площадки")
                                        .strong()
                                        .size(13.5)
                                        .color(egui::Color32::from_rgb(241, 245, 249)),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Снять")
                                                    .size(11.0)
                                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                                            )
                                            .fill(egui::Color32::from_rgb(17, 21, 33))
                                            .stroke(egui::Stroke::new(
                                                1.0_f32,
                                                egui::Color32::from_rgb(40, 48, 70),
                                            ))
                                            .rounding(6.0)
                                            .min_size(egui::vec2(50.0, 22.0)),
                                        )
                                        .clicked()
                                    {
                                        self.use_wb = false;
                                        self.use_ozon = false;
                                        self.use_ali = false;
                                        self.use_ym = false;
                                        self.use_avito = false;
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Все")
                                                    .size(11.0)
                                                    .strong()
                                                    .color(egui::Color32::from_rgb(224, 231, 255)),
                                            )
                                            .fill(egui::Color32::from_rgb(49, 46, 129))
                                            .stroke(egui::Stroke::new(
                                                1.0_f32,
                                                egui::Color32::from_rgb(99, 102, 241),
                                            ))
                                            .rounding(6.0)
                                            .min_size(egui::vec2(40.0, 22.0)),
                                        )
                                        .clicked()
                                    {
                                        self.use_wb = true;
                                        self.use_ozon = true;
                                        self.use_ali = true;
                                        self.use_ym = true;
                                        self.use_avito = true;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            marketplace_checkbox(ui, &mut self.use_wb, Marketplace::Wildberries, self.mp_icons.get(&Marketplace::Wildberries));
                            marketplace_checkbox(ui, &mut self.use_ozon, Marketplace::Ozon, self.mp_icons.get(&Marketplace::Ozon));
                            marketplace_checkbox(ui, &mut self.use_ali, Marketplace::AliExpress, self.mp_icons.get(&Marketplace::AliExpress));
                            marketplace_checkbox(ui, &mut self.use_ym, Marketplace::YandexMarket, self.mp_icons.get(&Marketplace::YandexMarket));
                            marketplace_checkbox(ui, &mut self.use_avito, Marketplace::Avito, self.mp_icons.get(&Marketplace::Avito));

                            if self.use_avito {
                                ui.add_space(4.0);
                                let sub_w = inner_w;
                                egui::Frame::none()
                                    .fill(egui::Color32::from_rgb(13, 17, 27))
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        egui::Color32::from_rgb(33, 42, 62),
                                    ))
                                    .rounding(8.0)
                                    .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                                    .show(ui, |ui| {
                                        let sub_inner = (sub_w - 20.0).max(180.0);
                                        ui.set_min_width(sub_inner);
                                        ui.set_max_width(sub_inner);
                                        ui.spacing_mut().item_spacing.y = 4.0;
                                        ui.label(
                                            egui::RichText::new("Параметры Avito")
                                                .size(11.5)
                                                .strong()
                                                .color(egui::Color32::from_rgb(52, 211, 153)),
                                        );
                                        ui.radio_value(
                                            &mut self.avito_scope,
                                            AvitoScope::MyCity,
                                            "Только в моём городе",
                                        );
                                        ui.radio_value(
                                            &mut self.avito_scope,
                                            AvitoScope::AllRussia,
                                            "По всей России",
                                        );
                                        filter_changed |= ui
                                            .checkbox(
                                                &mut self.avito_delivery_only,
                                                "Только с Авито Доставкой",
                                            )
                                            .changed();
                                        ui.add_space(2.0);
                                        let combo_w = (sub_inner - 78.0).max(120.0);
                                        ui.horizontal(|ui| {
                                            ui.add_sized(
                                                [70.0, 22.0],
                                                egui::Label::new(
                                                    egui::RichText::new("Состояние")
                                                        .small()
                                                        .color(egui::Color32::from_rgb(148, 163, 184)),
                                                ),
                                            );
                                            egui::ComboBox::from_id_salt("avito_cond_combo")
                                                .width(combo_w)
                                                .selected_text(self.avito_condition.label())
                                                .show_ui(ui, |ui| {
                                                    for &cond in AvitoCondition::ALL {
                                                        ui.selectable_value(
                                                            &mut self.avito_condition,
                                                            cond,
                                                            cond.label(),
                                                        );
                                                    }
                                                });
                                        });
                                        ui.horizontal(|ui| {
                                            ui.add_sized(
                                                [70.0, 22.0],
                                                egui::Label::new(
                                                    egui::RichText::new("Категория")
                                                        .small()
                                                        .color(egui::Color32::from_rgb(148, 163, 184)),
                                                ),
                                            );
                                            egui::ComboBox::from_id_salt("avito_cat_combo")
                                                .width(combo_w)
                                                .selected_text(self.avito_category.label())
                                                .show_ui(ui, |ui| {
                                                    for &cat in AvitoCategory::ALL {
                                                        ui.selectable_value(
                                                            &mut self.avito_category,
                                                            cat,
                                                            cat.label(),
                                                        );
                                                    }
                                                });
                                        });
                                    });
                            }
                        });

                        panel_card(ui, card_w, |ui, inner_w| {
                            ui.label(
                                egui::RichText::new("Город / регион")
                                    .strong()
                                    .size(13.5)
                                    .color(egui::Color32::from_rgb(241, 245, 249)),
                            );
                            ui.add_space(2.0);
                            let btn_w = 88.0;
                            let gap = 6.0;
                            let input_w = (inner_w - btn_w - gap - 18.0).max(110.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.address_input)
                                        .desired_width(input_w)
                                        .vertical_align(egui::Align::Center)
                                        .margin(egui::Margin::symmetric(8.0, 5.0))
                                        .hint_text("Город или адрес..."),
                                );
                                let apply_btn = egui::Button::new(
                                    egui::RichText::new(if self.geo_busy { "..." } else { "Применить" })
                                        .size(12.0)
                                        .strong()
                                        .color(egui::Color32::from_rgb(224, 231, 255)),
                                )
                                .fill(egui::Color32::from_rgb(49, 46, 129))
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    egui::Color32::from_rgb(99, 102, 241),
                                ))
                                .rounding(7.0)
                                .min_size(egui::vec2(btn_w, 28.0));
                                if (ui.add_enabled(!self.geo_busy, apply_btn).clicked()
                                    || (resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))))
                                    && !self.geo_busy
                                {
                                    self.resolve_geo(ctx.clone());
                                }
                            });
                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new(format!("📍 {}", self.location.display_name))
                                    .small()
                                    .color(egui::Color32::from_rgb(165, 180, 252)),
                            );
                            if let Some(pvz) = &self.location.nearest_pvz {
                                ui.label(
                                    egui::RichText::new(format!("ПВЗ: {pvz}"))
                                        .small()
                                        .color(egui::Color32::from_rgb(100, 116, 139)),
                                );
                            }
                        });

                        panel_card(ui, card_w, |ui, inner_w| {
                            ui.label(
                                egui::RichText::new("Фильтры и сортировка")
                                    .strong()
                                    .size(13.5)
                                    .color(egui::Color32::from_rgb(241, 245, 249)),
                            );
                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new("Приоритет доставки")
                                    .small()
                                    .strong()
                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                            );
                            filter_changed |= ui
                                .radio_value(
                                    &mut self.delivery_pref,
                                    DeliveryPreference::DoesNotMatter,
                                    "Только минимальная цена",
                                )
                                .changed();
                            filter_changed |= ui
                                .radio_value(
                                    &mut self.delivery_pref,
                                    DeliveryPreference::Faster,
                                    "Сначала быстрая доставка",
                                )
                                .changed();

                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new("Лимит срока доставки")
                                    .small()
                                    .strong()
                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                            )
                            .on_hover_text(
                                "Фильтрует WB, Ozon, AliExpress и Я.Маркет по середине диапазона дат. Объявления Avito не скрываются, т.к. Avito не указывает дни доставки в выдаче.",
                            );
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                filter_changed |= ui
                                    .checkbox(&mut self.max_delivery_days_enabled, "До (дн.):")
                                    .changed();
                                let days_resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.max_delivery_days_input)
                                        .desired_width(40.0)
                                        .margin(egui::Margin::symmetric(6.0, 3.0)),
                                );
                                if days_resp.changed() {
                                    self.max_delivery_days_input
                                        .retain(|c| c.is_ascii_digit());
                                    if !self.max_delivery_days_input.is_empty() {
                                        self.max_delivery_days_enabled = true;
                                    }
                                    filter_changed = true;
                                }
                                for preset in [3u32, 7, 14] {
                                    let active = self.max_delivery_days_enabled
                                        && self.max_delivery_days_input.trim() == preset.to_string();
                                    let btn = egui::Button::new(
                                        egui::RichText::new(format!("{preset}д"))
                                            .size(11.0)
                                            .color(if active {
                                                egui::Color32::WHITE
                                            } else {
                                                egui::Color32::from_rgb(148, 163, 184)
                                            }),
                                    )
                                    .fill(if active {
                                        egui::Color32::from_rgb(79, 70, 229)
                                    } else {
                                        egui::Color32::from_rgb(23, 29, 46)
                                    })
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        if active {
                                            egui::Color32::from_rgb(129, 140, 248)
                                        } else {
                                            egui::Color32::from_rgb(44, 53, 78)
                                        },
                                    ))
                                    .rounding(6.0)
                                    .min_size(egui::vec2(28.0, 22.0));
                                    if ui.add(btn).clicked() {
                                        if active {
                                            self.max_delivery_days_enabled = false;
                                        } else {
                                            self.max_delivery_days_enabled = true;
                                            self.max_delivery_days_input = preset.to_string();
                                        }
                                        filter_changed = true;
                                    }
                                }
                            });

                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new("Стоимость доставки")
                                    .small()
                                    .strong()
                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                            );
                            filter_changed |=
                                ui.radio_value(&mut self.delivery_cost_mode, 0, "Любая").changed();
                            filter_changed |= ui
                                .radio_value(&mut self.delivery_cost_mode, 1, "Только бесплатная")
                                .changed();
                            ui.horizontal(|ui| {
                                filter_changed |= ui
                                    .radio_value(&mut self.delivery_cost_mode, 2, "До (₽):")
                                    .changed();
                                let cost_resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.delivery_cost_max_input)
                                        .desired_width(68.0)
                                        .margin(egui::Margin::symmetric(6.0, 3.0)),
                                );
                                if cost_resp.changed() {
                                    self.delivery_cost_max_input.retain(|c| c.is_ascii_digit());
                                    self.delivery_cost_mode = 2;
                                    filter_changed = true;
                                }
                            });

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new("Дополнительные фильтры")
                                    .small()
                                    .strong()
                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                            );
                            filter_changed |= ui
                                .checkbox(&mut self.hide_ali_combo, "Скрывать AliExpress Комбо")
                                .changed();
                            filter_changed |= ui
                                .checkbox(&mut self.allow_no_reviews, "Показывать без отзывов")
                                .changed();

                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new("Мин. рейтинг продавца (Avito / Ali)")
                                    .small()
                                    .strong()
                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                            )
                            .on_hover_text(
                                "Фильтрует продавцов Avito (и проверенные магазины AliExpress). Для WB, Ozon и Я.Маркета используется рейтинг товара ≥ 4.0.",
                            );
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.spacing_mut().slider_width = (inner_w - 64.0).max(120.0);
                                filter_changed |= ui
                                    .add(
                                        egui::Slider::new(&mut self.min_seller_rating, 3.0..=5.0)
                                            .step_by(0.1)
                                            .show_value(false),
                                    )
                                    .changed();
                                egui::Frame::none()
                                    .fill(egui::Color32::from_rgb(30, 36, 54))
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        egui::Color32::from_rgb(56, 67, 98),
                                    ))
                                    .rounding(6.0)
                                    .inner_margin(egui::Margin::symmetric(7.0, 2.0))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{:.1} ★",
                                                self.min_seller_rating
                                            ))
                                            .strong()
                                            .size(12.0)
                                            .color(egui::Color32::from_rgb(250, 204, 21)),
                                        );
                                    });
                            });
                        });
                        if filter_changed && !self.is_scanning {
                            self.reapply_local_filters();
                        }
                        ui.add_space(8.0);
                    });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .fill(egui::Color32::from_rgb(9, 11, 18))
                    .inner_margin(egui::Margin::symmetric(26.0, 22.0)),
            )
            .show(ctx, |ui| {
                let visible_count = if self.result_filter_mps.is_empty() {
                    self.display_offers.len()
                } else {
                    self.display_offers
                        .iter()
                        .filter(|d| self.result_filter_mps.contains(&d.offer.marketplace))
                        .count()
                };
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Поиск лучших цен")
                            .strong()
                            .size(24.0)
                            .color(egui::Color32::from_rgb(248, 250, 252)),
                    );
                    if !self.raw_verified_offers.is_empty() {
                        ui.add_space(8.0);
                        let badge_txt = if self.result_filter_mps.is_empty() {
                            format!("Найдено: {}", self.display_offers.len())
                        } else {
                            format!("Показано: {} из {}", visible_count, self.display_offers.len())
                        };
                        egui::Frame::none()
                            .fill(egui::Color32::from_rgb(30, 27, 75))
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                egui::Color32::from_rgb(79, 70, 229),
                            ))
                            .rounding(999.0)
                            .inner_margin(egui::Margin::symmetric(10.0, 3.0))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(badge_txt)
                                        .size(12.0)
                                        .strong()
                                        .color(egui::Color32::from_rgb(199, 210, 254)),
                                );
                            });
                        if !self.is_scanning
                            && (!self.history.cached_searches.is_empty()
                                || !self.history.recent_queries.is_empty())
                        {
                            let hist_btn = egui::Button::new(
                                egui::RichText::new("История")
                                    .size(12.0)
                                    .color(egui::Color32::from_rgb(203, 213, 225)),
                            )
                            .fill(egui::Color32::from_rgb(18, 22, 34))
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                egui::Color32::from_rgb(35, 43, 66),
                            ))
                            .rounding(7.0)
                            .min_size(egui::vec2(76.0, 26.0));
                            if ui.add(hist_btn).clicked() {
                                self.close_results_to_history();
                            }
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (mode, tooltip) in [
                            (ViewMode::Compact, "Таблица (компактный список)"),
                            (ViewMode::Grid, "Сетка"),
                            (ViewMode::List, "Список карточек"),
                        ] {
                            let active = self.view_mode == mode;
                            if view_mode_icon_button(ui, mode, active, tooltip).clicked() {
                                self.view_mode = mode;
                            }
                        }
                    });
                });
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let input_w = (ui.available_width() - 110.0 - 10.0 - 28.0).max(160.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.device_query)
                            .min_size(egui::vec2(0.0, 38.0))
                            .desired_width(input_w)
                            .vertical_align(egui::Align::Center)
                            .margin(egui::Margin::symmetric(14.0, 8.0))
                            .hint_text("Введите модель: KZ EDC PRO, MCHOSE Jet 75 HE, iPhone 15..."),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if self.is_scanning {
                        let cancel_btn = egui::Button::new(
                            egui::RichText::new("Отмена")
                                .strong()
                                .size(14.0)
                                .color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(185, 28, 28))
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            egui::Color32::from_rgb(239, 68, 68),
                        ))
                        .rounding(9.0)
                        .min_size(egui::vec2(110.0, 38.0));
                        if ui.add(cancel_btn).clicked() {
                            self.cancel_search();
                        }
                    } else {
                        let find_btn = egui::Button::new(
                            egui::RichText::new("Найти")
                                .strong()
                                .size(14.0)
                                .color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(99, 102, 241))
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            egui::Color32::from_rgb(129, 140, 248),
                        ))
                        .rounding(9.0)
                        .min_size(egui::vec2(110.0, 38.0));
                        if ui.add(find_btn).clicked() || enter {
                            self.search_device(ctx.clone());
                        }
                    }
                });

                ui.add_space(8.0);
                if self.is_scanning {
                    let pct = (self.scan_progress * 100.0).round() as u32;
                    ui.add(
                        egui::ProgressBar::new(self.scan_progress)
                            .desired_height(5.0)
                            .fill(egui::Color32::from_rgb(99, 102, 241))
                            .animate(true),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        egui::RichText::new(format!("{pct}% · {}", self.status_line))
                            .small()
                            .color(egui::Color32::from_rgb(148, 163, 184)),
                    );
                } else {
                    ui.label(
                        egui::RichText::new(&self.status_line)
                            .small()
                            .color(egui::Color32::from_rgb(148, 163, 184)),
                    );
                }

                if let Some(ts) = self.viewing_cache_ts {
                    if !self.is_scanning && !self.raw_verified_offers.is_empty() {
                        ui.add_space(6.0);
                        egui::Frame::none()
                            .fill(egui::Color32::from_rgb(24, 28, 46))
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                egui::Color32::from_rgb(67, 56, 202),
                            ))
                            .rounding(8.0)
                            .inner_margin(egui::Margin::symmetric(12.0, 6.0))
                            .show(ui, |ui| {
                                ui.set_width((ui.available_width() - 2.0).max(200.0));
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "Сохранённые результаты ({})",
                                            history::format_relative_time(ts)
                                        ))
                                        .size(12.0)
                                        .color(egui::Color32::from_rgb(199, 210, 254)),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let refresh_btn = egui::Button::new(
                                                egui::RichText::new("Обновить цены")
                                                    .size(11.5)
                                                    .strong()
                                                    .color(egui::Color32::WHITE),
                                            )
                                            .fill(egui::Color32::from_rgb(79, 70, 229))
                                            .stroke(egui::Stroke::NONE)
                                            .rounding(6.0)
                                            .min_size(egui::vec2(106.0, 24.0));
                                            if ui.add(refresh_btn).clicked() {
                                                if !self.last_query.is_empty() {
                                                    self.device_query = self.last_query.clone();
                                                }
                                                self.search_device(ctx.clone());
                                            }
                                        },
                                    );
                                });
                            });
                    }
                }

                if !self.warnings.is_empty() {
                    ui.add_space(4.0);
                    for w in &self.warnings {
                        ui.label(
                            egui::RichText::new(format!("⚠ {w}"))
                                .color(egui::Color32::from_rgb(251, 191, 36))
                                .small(),
                        );
                    }
                }

                if !self.display_offers.is_empty() {
                    ui.add_space(10.0);

                    egui::Frame::none()
                        .fill(egui::Color32::from_rgb(15, 19, 30))
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            egui::Color32::from_rgb(33, 41, 62),
                        ))
                        .rounding(10.0)
                        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                        .show(ui, |ui| {
                            ui.set_width((ui.available_width() - 2.0).max(200.0));
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                                let all_active = self.result_filter_mps.is_empty();
                                let all_btn = egui::Button::new(
                                    egui::RichText::new(format!("Все · {}", self.display_offers.len()))
                                        .size(12.0)
                                        .strong()
                                        .color(if all_active {
                                            egui::Color32::WHITE
                                        } else {
                                            egui::Color32::from_rgb(203, 213, 225)
                                        }),
                                )
                                .fill(if all_active {
                                    egui::Color32::from_rgb(99, 102, 241)
                                } else {
                                    egui::Color32::from_rgb(22, 27, 42)
                                })
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    if all_active {
                                        egui::Color32::from_rgb(129, 140, 248)
                                    } else {
                                        egui::Color32::from_rgb(44, 53, 78)
                                    },
                                ))
                                .rounding(999.0)
                                .min_size(egui::vec2(0.0, 28.0));
                                if ui.add(all_btn).clicked() {
                                    self.result_filter_mps.clear();
                                }

                                for mp in [
                                    Marketplace::Wildberries,
                                    Marketplace::Ozon,
                                    Marketplace::AliExpress,
                                    Marketplace::YandexMarket,
                                    Marketplace::Avito,
                                ] {
                                    let cnt = self.mp_counts[mp_index(mp)];
                                    if cnt == 0 {
                                        continue;
                                    }
                                    let st = marketplace_style(mp);
                                    let active = self.result_filter_mps.contains(&mp);
                                    let btn = if let Some(icon) = self.mp_icons.get(&mp) {
                                        egui::Button::image_and_text(
                                            egui::Image::new(icon)
                                                .fit_to_exact_size(egui::vec2(16.0, 16.0))
                                                .rounding(4.0),
                                            egui::RichText::new(format!("{} · {}", st.short_name, cnt))
                                                .size(12.0)
                                                .strong()
                                                .color(if active {
                                                    st.fg
                                                } else {
                                                    egui::Color32::from_rgb(226, 232, 240)
                                                }),
                                        )
                                    } else {
                                        egui::Button::new(
                                            egui::RichText::new(format!(
                                                "{} {} · {}",
                                                st.badge, st.short_name, cnt
                                            ))
                                            .size(12.0)
                                            .strong()
                                            .color(if active {
                                                st.fg
                                            } else {
                                                egui::Color32::from_rgb(226, 232, 240)
                                            }),
                                        )
                                    }
                                    .fill(if active {
                                        st.accent
                                    } else {
                                        egui::Color32::from_rgb(22, 27, 42)
                                    })
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        if active {
                                            st.accent
                                        } else {
                                            egui::Color32::from_rgb(44, 53, 78)
                                        },
                                    ))
                                    .rounding(999.0)
                                    .min_size(egui::vec2(0.0, 28.0));
                                    if ui.add(btn).clicked() {
                                        if active {
                                            self.result_filter_mps.remove(&mp);
                                        } else {
                                            self.result_filter_mps.insert(mp);
                                        }
                                    }
                                }
                            });
                        });
                }

                ui.add_space(10.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.raw_verified_offers.is_empty() {
                            let has_history = !self.history.cached_searches.is_empty()
                                || !self.history.recent_queries.is_empty();
                            if !has_history || self.is_scanning {
                                ui.add_space(48.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        egui::RichText::new("Введите название устройства сверху и нажмите «Найти»")
                                            .size(14.5)
                                            .color(egui::Color32::from_rgb(148, 163, 184)),
                                    );
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new("Сравним цены, доставку и рейтинги сразу по выбранным маркетплейсам")
                                            .size(12.0)
                                            .color(egui::Color32::from_rgb(100, 116, 139)),
                                    );
                                });
                            } else {
                                let list_w = (ui.available_width() - 12.0).max(320.0);
                                let mut open_cache_idx: Option<usize> = None;
                                let mut refresh_query: Option<String> = None;
                                let mut delete_cache_idx: Option<usize> = None;
                                let mut delete_query: Option<String> = None;
                                let mut clear_queries = false;
                                let mut clear_cached = false;

                                if !self.history.cached_searches.is_empty() {
                                    ui.horizontal(|ui| {
                                        ui.set_width(list_w);
                                        ui.label(
                                            egui::RichText::new("Последние поиски (сохранённые результаты)")
                                                .strong()
                                                .size(14.0)
                                                .color(egui::Color32::from_rgb(241, 245, 249)),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let clr = egui::Button::new(
                                                    egui::RichText::new("Очистить")
                                                        .size(11.0)
                                                        .color(egui::Color32::from_rgb(148, 163, 184)),
                                                )
                                                .fill(egui::Color32::from_rgb(18, 22, 34))
                                                .stroke(egui::Stroke::new(
                                                    1.0_f32,
                                                    egui::Color32::from_rgb(35, 43, 66),
                                                ))
                                                .rounding(6.0)
                                                .min_size(egui::vec2(64.0, 22.0));
                                                if ui.add(clr).clicked() {
                                                    clear_cached = true;
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(6.0);

                                    for (idx, entry) in self.history.cached_searches.iter().enumerate() {
                                        let inner_w = (list_w - 28.0).max(240.0);
                                        egui::Frame::none()
                                            .fill(egui::Color32::from_rgb(16, 20, 32))
                                            .stroke(egui::Stroke::new(
                                                1.0_f32,
                                                egui::Color32::from_rgb(33, 41, 62),
                                            ))
                                            .rounding(10.0)
                                            .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                                            .show(ui, |ui| {
                                                ui.set_min_width(inner_w);
                                                ui.set_max_width(inner_w);
                                                ui.horizontal(|ui| {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(egui::Align::Center),
                                                        |ui| {
                                                            ui.spacing_mut().item_spacing.x = 6.0;
                                                            let del_btn = egui::Button::new(
                                                                egui::RichText::new("×")
                                                                    .size(14.0)
                                                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                                                            )
                                                            .fill(egui::Color32::from_rgb(22, 27, 42))
                                                            .stroke(egui::Stroke::new(
                                                                1.0_f32,
                                                                egui::Color32::from_rgb(44, 53, 78),
                                                            ))
                                                            .rounding(7.0)
                                                            .min_size(egui::vec2(28.0, 28.0));
                                                            if ui.add(del_btn).clicked() {
                                                                delete_cache_idx = Some(idx);
                                                            }

                                                            let ref_btn = egui::Button::new(
                                                                egui::RichText::new("Обновить")
                                                                    .size(12.0)
                                                                    .color(egui::Color32::from_rgb(203, 213, 225)),
                                                            )
                                                            .fill(egui::Color32::from_rgb(22, 27, 42))
                                                            .stroke(egui::Stroke::new(
                                                                1.0_f32,
                                                                egui::Color32::from_rgb(44, 53, 78),
                                                            ))
                                                            .rounding(7.0)
                                                            .min_size(egui::vec2(78.0, 28.0));
                                                            if ui.add(ref_btn).clicked() {
                                                                refresh_query = Some(entry.query.clone());
                                                            }

                                                            let open_btn = egui::Button::new(
                                                                egui::RichText::new("Открыть")
                                                                    .strong()
                                                                    .size(12.0)
                                                                    .color(egui::Color32::WHITE),
                                                            )
                                                            .fill(egui::Color32::from_rgb(79, 70, 229))
                                                            .stroke(egui::Stroke::NONE)
                                                            .rounding(7.0)
                                                            .min_size(egui::vec2(78.0, 28.0));
                                                            if ui.add(open_btn).clicked() {
                                                                open_cache_idx = Some(idx);
                                                            }

                                                            ui.with_layout(
                                                                egui::Layout::top_down(egui::Align::LEFT),
                                                                |ui| {
                                                                    ui.spacing_mut().item_spacing.y = 4.0;
                                                                    ui.horizontal(|ui| {
                                                                        ui.spacing_mut().item_spacing.x = 8.0;
                                                                        ui.add(
                                                                            egui::Label::new(
                                                                                egui::RichText::new(&entry.query)
                                                                                    .strong()
                                                                                    .size(14.5)
                                                                                    .color(egui::Color32::from_rgb(248, 250, 252)),
                                                                            )
                                                                            .truncate(),
                                                                        );
                                                                        if let Some(min_p) = entry.min_price_rub {
                                                                            ui.label(
                                                                                egui::RichText::new(format!("от {min_p} ₽"))
                                                                                    .strong()
                                                                                    .size(13.0)
                                                                                    .color(egui::Color32::from_rgb(110, 231, 183)),
                                                                            );
                                                                        }
                                                                        ui.label(
                                                                            egui::RichText::new(format!(
                                                                                "· {} предл.",
                                                                                entry.visible_count
                                                                            ))
                                                                            .size(12.0)
                                                                            .color(egui::Color32::from_rgb(148, 163, 184)),
                                                                        );
                                                                    });
                                                                    ui.horizontal(|ui| {
                                                                        ui.spacing_mut().item_spacing.x = 6.0;
                                                                        for &mp in &entry.marketplaces {
                                                                            if let Some(icon) = self.mp_icons.get(&mp) {
                                                                                ui.add(
                                                                                    egui::Image::new(icon)
                                                                                        .fit_to_exact_size(egui::vec2(15.0, 15.0))
                                                                                        .rounding(3.0),
                                                                                );
                                                                            }
                                                                        }
                                                                        let short_city = entry
                                                                            .city_name
                                                                            .split(',')
                                                                            .next()
                                                                            .map(str::trim)
                                                                            .filter(|s| !s.is_empty())
                                                                            .unwrap_or(&entry.city_name);
                                                                        let city_resp = ui.add(
                                                                            egui::Label::new(
                                                                                egui::RichText::new(format!(
                                                                                    "📍 {} · {}",
                                                                                    short_city,
                                                                                    history::format_relative_time(entry.timestamp_unix)
                                                                                ))
                                                                                .size(11.5)
                                                                                .color(egui::Color32::from_rgb(148, 163, 184)),
                                                                            )
                                                                            .truncate(),
                                                                        );
                                                                        if short_city != entry.city_name {
                                                                            city_resp.on_hover_text(&entry.city_name);
                                                                        }
                                                                    });
                                                                },
                                                            );
                                                        },
                                                    );
                                                });
                                            });
                                        ui.add_space(7.0);
                                    }
                                    ui.add_space(10.0);
                                }

                                if !self.history.recent_queries.is_empty() {
                                    ui.horizontal(|ui| {
                                        ui.set_width(list_w);
                                        ui.label(
                                            egui::RichText::new("История запросов")
                                                .strong()
                                                .size(14.0)
                                                .color(egui::Color32::from_rgb(241, 245, 249)),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let clr = egui::Button::new(
                                                    egui::RichText::new("Очистить")
                                                        .size(11.0)
                                                        .color(egui::Color32::from_rgb(148, 163, 184)),
                                                )
                                                .fill(egui::Color32::from_rgb(18, 22, 34))
                                                .stroke(egui::Stroke::new(
                                                    1.0_f32,
                                                    egui::Color32::from_rgb(35, 43, 66),
                                                ))
                                                .rounding(6.0)
                                                .min_size(egui::vec2(64.0, 22.0));
                                                if ui.add(clr).clicked() {
                                                    clear_queries = true;
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(6.0);

                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                                        for q in &self.history.recent_queries {
                                            egui::Frame::none()
                                                .fill(egui::Color32::from_rgb(22, 27, 42))
                                                .stroke(egui::Stroke::new(
                                                    1.0_f32,
                                                    egui::Color32::from_rgb(44, 53, 78),
                                                ))
                                                .rounding(999.0)
                                                .inner_margin(egui::Margin::symmetric(10.0, 4.0))
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.spacing_mut().item_spacing.x = 6.0;
                                                        let lbl = ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(q)
                                                                    .size(12.0)
                                                                    .color(egui::Color32::from_rgb(226, 232, 240)),
                                                            )
                                                            .sense(egui::Sense::click()),
                                                        );
                                                        if lbl.clicked() {
                                                            refresh_query = Some(q.clone());
                                                        }
                                                        let x = ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new("×")
                                                                    .size(12.0)
                                                                    .color(egui::Color32::from_rgb(148, 163, 184)),
                                                            )
                                                            .sense(egui::Sense::click()),
                                                        );
                                                        if x.clicked() {
                                                            delete_query = Some(q.clone());
                                                        }
                                                    });
                                                });
                                        }
                                    });
                                }

                                if let Some(idx) = open_cache_idx {
                                    self.open_cached_search(idx);
                                } else if let Some(q) = refresh_query {
                                    self.device_query = q;
                                    self.search_device(ctx.clone());
                                }
                                if let Some(idx) = delete_cache_idx {
                                    self.history.remove_cached(idx);
                                    history::save(&self.history);
                                }
                                if let Some(q) = delete_query {
                                    self.history.remove_query(&q);
                                    history::save(&self.history);
                                }
                                if clear_cached {
                                    self.history.cached_searches.clear();
                                    history::save(&self.history);
                                }
                                if clear_queries {
                                    self.history.recent_queries.clear();
                                    history::save(&self.history);
                                }
                            }
                        } else {
                            let list_w = (ui.available_width() - 12.0).max(320.0);
                            let visible_indices: Vec<usize> = self
                                .display_offers
                                .iter()
                                .enumerate()
                                .filter(|(_, d)| {
                                    self.result_filter_mps.is_empty()
                                        || self.result_filter_mps.contains(&d.offer.marketplace)
                                })
                                .map(|(i, _)| i)
                                .collect();
                            let min_visible_price = visible_indices
                                .iter()
                                .map(|&i| self.display_offers[i].total_price_rub)
                                .min();
                            let best_idx = min_visible_price.and_then(|min_p| {
                                visible_indices
                                    .iter()
                                    .copied()
                                    .find(|&i| self.display_offers[i].total_price_rub == min_p)
                            });

                            if visible_indices.is_empty() {
                                ui.add_space(28.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        egui::RichText::new("По выбранным фильтрам ничего не найдено.")
                                            .size(13.5)
                                            .color(egui::Color32::from_rgb(148, 163, 184)),
                                    );
                                });
                            } else {
                                match self.view_mode {
                                    ViewMode::List => {
                                        for &idx in &visible_indices {
                                            let is_best_price = best_idx == Some(idx);
                                            let img_url = self.display_offers[idx].offer.image_url.clone();
                                            let mp = self.display_offers[idx].offer.marketplace;
                                            let tex = self.ensure_image(ctx, &img_url);
                                            let mp_icon = self.mp_icons.get(&mp);
                                            render_offer_card(
                                                ui,
                                                &self.display_offers[idx],
                                                tex.as_ref(),
                                                mp_icon,
                                                is_best_price,
                                                list_w,
                                            );
                                            ui.add_space(9.0);
                                        }
                                    }
                                    ViewMode::Grid => {
                                        let gap = 10.0_f32;
                                        let cols = ((list_w + gap) / 260.0).floor().clamp(2.0, 4.0) as usize;
                                        let col_w = ((list_w - gap * (cols as f32 - 1.0)) / cols as f32).max(200.0);
                                        for row in visible_indices.chunks(cols) {
                                            ui.horizontal_top(|ui| {
                                                ui.spacing_mut().item_spacing.x = gap;
                                                for &idx in row {
                                                    let is_best_price = best_idx == Some(idx);
                                                    let img_url = self.display_offers[idx].offer.image_url.clone();
                                                    let mp = self.display_offers[idx].offer.marketplace;
                                                    let tex = self.ensure_image(ctx, &img_url);
                                                    let mp_icon = self.mp_icons.get(&mp);
                                                    render_offer_grid_card(
                                                        ui,
                                                        &self.display_offers[idx],
                                                        tex.as_ref(),
                                                        mp_icon,
                                                        is_best_price,
                                                        col_w,
                                                    );
                                                }
                                            });
                                            ui.add_space(gap);
                                        }
                                    }
                                    ViewMode::Compact => {
                                        for &idx in &visible_indices {
                                            let is_best_price = best_idx == Some(idx);
                                            let mp = self.display_offers[idx].offer.marketplace;
                                            let mp_icon = self.mp_icons.get(&mp);
                                            render_offer_compact_row(
                                                ui,
                                                &self.display_offers[idx],
                                                mp_icon,
                                                is_best_price,
                                                list_w,
                                            );
                                            ui.add_space(4.0);
                                        }
                                    }
                                }
                            }
                        }
                    });
            });

        self.maybe_persist_settings(Some(ctx), false);
    }
}

struct MarketplaceStyle {
    badge: &'static str,
    short_name: &'static str,
    accent: egui::Color32,
    fg: egui::Color32,
    soft_bg: egui::Color32,
}

fn marketplace_style(mp: Marketplace) -> MarketplaceStyle {
    match mp {
        Marketplace::Wildberries => MarketplaceStyle {
            badge: "WB",
            short_name: "Wildberries",
            accent: egui::Color32::from_rgb(168, 85, 247),
            fg: egui::Color32::WHITE,
            soft_bg: egui::Color32::from_rgba_unmultiplied(168, 85, 247, 28),
        },
        Marketplace::Ozon => MarketplaceStyle {
            badge: "OZ",
            short_name: "Ozon",
            accent: egui::Color32::from_rgb(0, 91, 255),
            fg: egui::Color32::WHITE,
            soft_bg: egui::Color32::from_rgba_unmultiplied(0, 91, 255, 28),
        },
        Marketplace::AliExpress => MarketplaceStyle {
            badge: "AE",
            short_name: "AliExpress",
            accent: egui::Color32::from_rgb(234, 67, 26),
            fg: egui::Color32::WHITE,
            soft_bg: egui::Color32::from_rgba_unmultiplied(234, 67, 26, 28),
        },
        Marketplace::YandexMarket => MarketplaceStyle {
            badge: "ЯМ",
            short_name: "Я.Маркет",
            accent: egui::Color32::from_rgb(255, 204, 0),
            fg: egui::Color32::from_rgb(17, 17, 19),
            soft_bg: egui::Color32::from_rgba_unmultiplied(255, 204, 0, 28),
        },
        Marketplace::Avito => MarketplaceStyle {
            badge: "AV",
            short_name: "Avito",
            accent: egui::Color32::from_rgb(0, 196, 120),
            fg: egui::Color32::from_rgb(9, 11, 18),
            soft_bg: egui::Color32::from_rgba_unmultiplied(0, 196, 120, 28),
        },
    }
}

fn view_mode_icon_button(
    ui: &mut egui::Ui,
    mode: ViewMode,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let size = egui::vec2(32.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let hovered = resp.hovered();

    let bg = if active {
        egui::Color32::from_rgb(79, 70, 229)
    } else if hovered {
        egui::Color32::from_rgb(30, 38, 60)
    } else {
        egui::Color32::from_rgb(18, 22, 34)
    };
    let border = if active {
        egui::Color32::from_rgb(129, 140, 248)
    } else if hovered {
        egui::Color32::from_rgb(99, 102, 241)
    } else {
        egui::Color32::from_rgb(35, 43, 66)
    };
    let fg = if active || hovered {
        egui::Color32::WHITE
    } else {
        egui::Color32::from_rgb(148, 163, 184)
    };

    let p = ui.painter();
    p.rect_filled(rect, 7.0, bg);
    p.rect_stroke(rect, 7.0, egui::Stroke::new(1.0_f32, border));

    let c = rect.center();
    let x0 = (c.x - 7.0).round();
    let y0 = (c.y - 6.0).round();

    match mode {
        ViewMode::List => {
            for row in 0..2 {
                let ry = y0 + (row as f32) * 7.0;
                p.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x0, ry), egui::vec2(4.5, 5.0)),
                    1.2,
                    fg,
                );
                p.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x0 + 6.5, ry + 0.5), egui::vec2(7.5, 1.6)),
                    0.8,
                    fg,
                );
                p.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x0 + 6.5, ry + 3.2), egui::vec2(5.5, 1.4)),
                    0.7,
                    fg.linear_multiply(0.75),
                );
            }
        }
        ViewMode::Grid => {
            for r in 0..2 {
                for col in 0..2 {
                    let rx = x0 + 0.5 + (col as f32) * 7.5;
                    let ry = y0 + (r as f32) * 7.0;
                    p.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(rx, ry), egui::vec2(5.5, 5.0)),
                        1.4,
                        fg,
                    );
                }
            }
        }
        ViewMode::Compact => {
            for row in 0..4 {
                let ry = y0 + (row as f32) * 3.5;
                p.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x0, ry), egui::vec2(2.4, 1.8)),
                    0.8,
                    fg,
                );
                p.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(x0 + 4.0, ry), egui::vec2(10.0, 1.8)),
                    0.8,
                    fg,
                );
            }
        }
    }

    resp.on_hover_text(tooltip)
}

fn panel_card(ui: &mut egui::Ui, card_w: f32, add_contents: impl FnOnce(&mut egui::Ui, f32)) {
    let inner_w = (card_w - 24.0).max(200.0);
    egui::Frame::none()
        .fill(egui::Color32::from_rgb(18, 22, 34))
        .stroke(egui::Stroke::new(
            1.0_f32,
            egui::Color32::from_rgb(35, 43, 66),
        ))
        .rounding(11.0)
        .inner_margin(egui::Margin::symmetric(12.0, 11.0))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 5.0;
            add_contents(ui, inner_w);
        });
}

fn marketplace_checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    mp: Marketplace,
    icon: Option<&egui::TextureHandle>,
) {
    let st = marketplace_style(mp);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 7.0;
        ui.checkbox(checked, "");
        if let Some(tex) = icon {
            let img_resp = ui.add(
                egui::Image::new(tex)
                    .fit_to_exact_size(egui::vec2(18.0, 18.0))
                    .rounding(4.0)
                    .sense(egui::Sense::click()),
            );
            if img_resp.clicked() {
                *checked = !*checked;
            }
        } else {
            let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 5.0, st.accent);
        }
        let lbl = ui.add(
            egui::Label::new(
                egui::RichText::new(st.short_name)
                    .size(13.0)
                    .color(if *checked {
                        egui::Color32::from_rgb(241, 245, 249)
                    } else {
                        egui::Color32::from_rgb(148, 163, 184)
                    }),
            )
            .sense(egui::Sense::click()),
        );
        if lbl.clicked() {
            *checked = !*checked;
        }
    });
}

fn paint_marketplace_badge(
    ui: &mut egui::Ui,
    mp: Marketplace,
    icon: Option<&egui::TextureHandle>,
) {
    let st = marketplace_style(mp);
    egui::Frame::none()
        .fill(st.soft_bg)
        .stroke(egui::Stroke::new(1.0_f32, st.accent.linear_multiply(0.6)))
        .rounding(7.0)
        .inner_margin(egui::Margin::symmetric(6.0, 3.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if let Some(tex) = icon {
                    ui.add(
                        egui::Image::new(tex)
                            .fit_to_exact_size(egui::vec2(18.0, 18.0))
                            .rounding(4.0),
                    );
                } else {
                    let (icon_rect, _) =
                        ui.allocate_exact_size(egui::vec2(20.0, 16.0), egui::Sense::hover());
                    ui.painter().rect_filled(icon_rect, 4.0, st.accent);
                    ui.painter().text(
                        icon_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        st.badge,
                        egui::FontId::proportional(9.5),
                        st.fg,
                    );
                }
                ui.label(
                    egui::RichText::new(st.short_name)
                        .size(12.0)
                        .strong()
                        .color(egui::Color32::from_rgb(248, 250, 252)),
                );
            });
        });
}

fn paint_condition_badge(ui: &mut egui::Ui, cond: ItemCondition) {
    let (bg, border, fg) = match cond {
        ItemCondition::New => (
            egui::Color32::from_rgb(6, 78, 59),
            egui::Color32::from_rgb(16, 185, 129),
            egui::Color32::from_rgb(110, 231, 183),
        ),
        ItemCondition::LikeNew => (
            egui::Color32::from_rgb(12, 74, 110),
            egui::Color32::from_rgb(14, 165, 233),
            egui::Color32::from_rgb(125, 211, 252),
        ),
        ItemCondition::Used => (
            egui::Color32::from_rgb(113, 63, 18),
            egui::Color32::from_rgb(245, 158, 11),
            egui::Color32::from_rgb(253, 224, 71),
        ),
        ItemCondition::NeedsRepair => (
            egui::Color32::from_rgb(127, 29, 29),
            egui::Color32::from_rgb(239, 68, 68),
            egui::Color32::from_rgb(252, 165, 165),
        ),
    };
    egui::Frame::none()
        .fill(bg)
        .stroke(egui::Stroke::new(1.0_f32, border))
        .rounding(6.0)
        .inner_margin(egui::Margin::symmetric(6.0, 2.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(cond.label()).size(10.5).strong().color(fg));
        });
}

fn render_offer_card(
    ui: &mut egui::Ui,
    d: &DisplayOffer,
    tex: Option<&egui::TextureHandle>,
    mp_icon: Option<&egui::TextureHandle>,
    highlight: bool,
    card_w: f32,
) {
    let o = &d.offer;
    let mp_st = marketplace_style(o.marketplace);
    let frame = egui::Frame::none()
        .fill(if highlight {
            egui::Color32::from_rgb(21, 26, 42)
        } else {
            egui::Color32::from_rgb(16, 20, 32)
        })
        .stroke(egui::Stroke::new(
            1.0_f32,
            if highlight {
                egui::Color32::from_rgb(79, 70, 229)
            } else {
                egui::Color32::from_rgb(33, 41, 62)
            },
        ))
        .rounding(12.0)
        .inner_margin(egui::Margin {
            left: 16.0,
            right: 14.0,
            top: 12.0,
            bottom: 12.0,
        });

    let inner_w = (card_w - 30.0).max(260.0);
    let resp = frame.show(ui, |ui| {
        ui.set_min_width(inner_w);
        ui.set_max_width(inner_w);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            if let Some(t) = tex {
                let r = ui.add(
                    egui::Image::new(t)
                        .fit_to_exact_size(egui::vec2(80.0, 80.0))
                        .rounding(9.0),
                );
                ui.painter().rect_stroke(
                    r.rect,
                    9.0,
                    egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(42, 51, 76)),
                );
            } else {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(80.0, 80.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, 9.0, egui::Color32::from_rgb(24, 30, 48));
                ui.painter().rect_stroke(
                    rect,
                    9.0,
                    egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(42, 51, 76)),
                );
            }

            let right_w = (inner_w - 96.0).max(160.0);
            ui.vertical(|ui| {
                ui.set_min_width(right_w);
                ui.set_max_width(right_w);
                ui.spacing_mut().item_spacing.y = 6.0;

                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let open_btn = egui::Button::new(
                            egui::RichText::new("Открыть ↗")
                                .strong()
                                .size(12.5)
                                .color(mp_st.fg),
                        )
                        .fill(mp_st.accent)
                        .stroke(egui::Stroke::NONE)
                        .rounding(8.0)
                        .min_size(egui::vec2(106.0, 32.0));
                        if ui.add(open_btn).clicked() && is_safe_http_url(&o.url) {
                            let _ = open::that_detached(&o.url);
                        }

                        ui.with_layout(
                            egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                            |ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                                ui.label(
                                    egui::RichText::new(format!("{} ₽", o.price_rub))
                                        .strong()
                                        .size(20.0)
                                        .color(egui::Color32::from_rgb(248, 250, 252)),
                                );
                                paint_marketplace_badge(ui, o.marketplace, mp_icon);

                                if let Some(cond) = o.condition {
                                    paint_condition_badge(ui, cond);
                                }

                                if highlight {
                                    egui::Frame::none()
                                        .fill(egui::Color32::from_rgb(6, 78, 59))
                                        .stroke(egui::Stroke::new(
                                            1.0_f32,
                                            egui::Color32::from_rgb(16, 185, 129),
                                        ))
                                        .rounding(6.0)
                                        .inner_margin(egui::Margin::symmetric(7.0, 2.0))
                                        .show(ui, |ui| {
                                            ui.label(
                                                egui::RichText::new("ЛУЧШАЯ ЦЕНА")
                                                    .size(10.0)
                                                    .strong()
                                                    .color(egui::Color32::from_rgb(110, 231, 183)),
                                            );
                                        });
                                }

                                if let Some(dc) = o.delivery_cost_rub.filter(|&c| c > 0) {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "+{dc} ₽ дост. = {} ₽",
                                            d.total_price_rub
                                        ))
                                        .small()
                                        .strong()
                                        .color(egui::Color32::from_rgb(251, 191, 36)),
                                    );
                                }
                                if let (Some(pct), Some(rp)) = (o.discount_pct, o.ref_price_rub) {
                                    if pct >= 15 {
                                        ui.label(
                                            egui::RichText::new(format!("-{pct}% (рынок ~{rp} ₽)"))
                                                .small()
                                                .strong()
                                                .color(egui::Color32::from_rgb(74, 222, 128)),
                                        );
                                    }
                                }
                                if o.is_ali_combo {
                                    ui.label(
                                        egui::RichText::new("Комбо-корзина")
                                            .small()
                                            .strong()
                                            .color(egui::Color32::from_rgb(251, 191, 36)),
                                    );
                                }
                            },
                        );
                    });
                });

                ui.label(
                    egui::RichText::new(&o.title)
                        .size(13.5)
                        .color(egui::Color32::from_rgb(226, 232, 240)),
                );

                if !o.description.is_empty() {
                    ui.label(
                        egui::RichText::new(&o.description)
                            .small()
                            .color(egui::Color32::from_rgb(148, 163, 184)),
                    );
                }

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(12.0, 4.0);
                    if !d.location_display.is_empty() {
                        ui.label(
                            egui::RichText::new(&d.location_display)
                                .size(12.0)
                                .color(egui::Color32::from_rgb(165, 180, 252)),
                        );
                    }
                    if !d.delivery_display.is_empty() {
                        ui.label(
                            egui::RichText::new(&d.delivery_display)
                                .size(12.0)
                                .color(egui::Color32::from_rgb(56, 189, 248)),
                        );
                    }
                    ui.label(
                        egui::RichText::new(&d.rating_display)
                            .size(12.0)
                            .color(egui::Color32::from_rgb(203, 213, 225)),
                    );
                    ui.label(
                        egui::RichText::new(&d.seller_display)
                            .size(12.0)
                            .color(egui::Color32::from_rgb(148, 163, 184)),
                    );
                });
            });
        });
    });

    let r = resp.response.rect;
    let strip = egui::Rect::from_min_max(
        egui::pos2(r.left() + 1.0, r.top() + 10.0),
        egui::pos2(r.left() + 4.5, r.bottom() - 10.0),
    );
    ui.painter().rect_filled(strip, 2.0, mp_st.accent);
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let head: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn render_offer_grid_card(
    ui: &mut egui::Ui,
    d: &DisplayOffer,
    tex: Option<&egui::TextureHandle>,
    mp_icon: Option<&egui::TextureHandle>,
    highlight: bool,
    card_w: f32,
) {
    let o = &d.offer;
    let mp_st = marketplace_style(o.marketplace);
    let inner_w = (card_w - 24.0).max(180.0);
    let card_h = 336.0;
    let frame = egui::Frame::none()
        .fill(if highlight {
            egui::Color32::from_rgb(21, 26, 42)
        } else {
            egui::Color32::from_rgb(16, 20, 32)
        })
        .stroke(egui::Stroke::new(
            1.0_f32,
            if highlight {
                egui::Color32::from_rgb(79, 70, 229)
            } else {
                egui::Color32::from_rgb(33, 41, 62)
            },
        ))
        .rounding(12.0)
        .inner_margin(egui::Margin::symmetric(12.0, 12.0));

    let resp = frame.show(ui, |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(inner_w, card_h),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
                ui.spacing_mut().item_spacing.y = 7.0;

                let img_box_h = 156.0;
                let (img_rect, _) = ui.allocate_exact_size(
                    egui::vec2(inner_w, img_box_h),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(
                    img_rect,
                    9.0,
                    egui::Color32::from_rgb(12, 15, 25),
                );
                ui.painter().rect_stroke(
                    img_rect,
                    9.0,
                    egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(30, 38, 58)),
                );
                if let Some(t) = tex {
                    let tex_sz = t.size_vec2();
                    let pad = 6.0;
                    let max_w = (img_rect.width() - pad * 2.0).max(32.0);
                    let max_h = (img_rect.height() - pad * 2.0).max(32.0);
                    let scale = if tex_sz.x > 0.0 && tex_sz.y > 0.0 {
                        (max_w / tex_sz.x).min(max_h / tex_sz.y)
                    } else {
                        1.0
                    };
                    let draw_sz = egui::vec2(tex_sz.x * scale, tex_sz.y * scale);
                    let draw_rect = egui::Rect::from_center_size(img_rect.center(), draw_sz);
                    egui::Image::new(t).rounding(7.0).paint_at(ui, draw_rect);
                }

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    ui.label(
                        egui::RichText::new(format!("{} ₽", o.price_rub))
                            .strong()
                            .size(18.5)
                            .color(egui::Color32::from_rgb(248, 250, 252)),
                    );
                    paint_marketplace_badge(ui, o.marketplace, mp_icon);
                    if let Some(cond) = o.condition {
                        paint_condition_badge(ui, cond);
                    }
                    if highlight {
                        egui::Frame::none()
                            .fill(egui::Color32::from_rgb(6, 78, 59))
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                egui::Color32::from_rgb(16, 185, 129),
                            ))
                            .rounding(6.0)
                            .inner_margin(egui::Margin::symmetric(6.0, 2.0))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new("ЛУЧШАЯ")
                                        .size(9.5)
                                        .strong()
                                        .color(egui::Color32::from_rgb(110, 231, 183)),
                                );
                            });
                    }
                    if let Some(dc) = o.delivery_cost_rub.filter(|&c| c > 0) {
                        ui.label(
                            egui::RichText::new(format!("+{dc} ₽ дост. = {} ₽", d.total_price_rub))
                                .size(11.0)
                                .strong()
                                .color(egui::Color32::from_rgb(251, 191, 36)),
                        );
                    }
                });

                ui.add(
                    egui::Label::new(
                        egui::RichText::new(truncate_chars(&o.title, 76))
                            .size(12.5)
                            .color(egui::Color32::from_rgb(226, 232, 240)),
                    )
                    .wrap(),
                );

                if !d.location_display.is_empty() {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&d.location_display)
                                .size(11.5)
                                .color(egui::Color32::from_rgb(165, 180, 252)),
                        )
                        .truncate(),
                    );
                }
                if !d.delivery_display.is_empty() {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&d.delivery_display)
                                .size(11.5)
                                .color(egui::Color32::from_rgb(56, 189, 248)),
                        )
                        .wrap(),
                    );
                }

                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&d.rating_display)
                            .size(11.0)
                            .color(egui::Color32::from_rgb(148, 163, 184)),
                    )
                    .wrap(),
                );

                let rem_h = (ui.available_height() - 34.0).max(4.0);
                ui.allocate_space(egui::vec2(0.0, rem_h));
                let open_btn = egui::Button::new(
                    egui::RichText::new("Открыть ↗")
                        .strong()
                        .size(12.5)
                        .color(mp_st.fg),
                )
                .fill(mp_st.accent)
                .stroke(egui::Stroke::NONE)
                .rounding(8.0);
                if ui.add_sized([inner_w, 32.0], open_btn).clicked()
                    && is_safe_http_url(&o.url)
                {
                    let _ = open::that_detached(&o.url);
                }
            },
        );
    });

    let r = resp.response.rect;
    let strip = egui::Rect::from_min_max(
        egui::pos2(r.left() + 12.0, r.top() + 1.0),
        egui::pos2(r.right() - 12.0, r.top() + 4.0),
    );
    ui.painter().rect_filled(strip, 2.0, mp_st.accent);
}

fn render_offer_compact_row(
    ui: &mut egui::Ui,
    d: &DisplayOffer,
    mp_icon: Option<&egui::TextureHandle>,
    highlight: bool,
    row_w: f32,
) {
    let o = &d.offer;
    let mp_st = marketplace_style(o.marketplace);
    let inner_w = (row_w - 22.0).max(260.0);
    let frame = egui::Frame::none()
        .fill(if highlight {
            egui::Color32::from_rgb(21, 26, 42)
        } else {
            egui::Color32::from_rgb(16, 20, 32)
        })
        .stroke(egui::Stroke::new(
            1.0_f32,
            if highlight {
                egui::Color32::from_rgb(79, 70, 229)
            } else {
                egui::Color32::from_rgb(30, 37, 56)
            },
        ))
        .rounding(8.0)
        .inner_margin(egui::Margin::symmetric(11.0, 6.0));

    let resp = frame.show(ui, |ui| {
        ui.set_min_width(inner_w);
        ui.set_max_width(inner_w);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            if let Some(tex) = mp_icon {
                ui.add(
                    egui::Image::new(tex)
                        .fit_to_exact_size(egui::vec2(18.0, 18.0))
                        .rounding(4.0),
                );
            } else {
                ui.label(
                    egui::RichText::new(mp_st.badge)
                        .size(11.0)
                        .strong()
                        .color(mp_st.accent),
                );
            }

            ui.add_sized(
                [78.0, 20.0],
                egui::Label::new(
                    egui::RichText::new(format!("{} ₽", d.total_price_rub))
                        .strong()
                        .size(13.5)
                        .color(if highlight {
                            egui::Color32::from_rgb(110, 231, 183)
                        } else {
                            egui::Color32::from_rgb(248, 250, 252)
                        }),
                ),
            );

            if let Some(cond) = o.condition {
                paint_condition_badge(ui, cond);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let open_btn = egui::Button::new(
                    egui::RichText::new("↗")
                        .strong()
                        .size(12.5)
                        .color(mp_st.fg),
                )
                .fill(mp_st.accent)
                .stroke(egui::Stroke::NONE)
                .rounding(6.0)
                .min_size(egui::vec2(30.0, 24.0));
                if ui.add(open_btn).clicked() && is_safe_http_url(&o.url) {
                    let _ = open::that_detached(&o.url);
                }

                let meta = if !d.delivery_display.is_empty() {
                    &d.delivery_display
                } else if !d.location_display.is_empty() {
                    &d.location_display
                } else {
                    &d.rating_display
                };
                ui.label(
                    egui::RichText::new(truncate_chars(meta, 28))
                        .size(11.5)
                        .color(egui::Color32::from_rgb(56, 189, 248)),
                );

                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&o.title)
                                .size(12.5)
                                .color(egui::Color32::from_rgb(226, 232, 240)),
                        )
                        .truncate(),
                    );
                });
            });
        });
    });

    let r = resp.response.rect;
    let strip = egui::Rect::from_min_max(
        egui::pos2(r.left() + 1.0, r.top() + 5.0),
        egui::pos2(r.left() + 4.0, r.bottom() - 5.0),
    );
    ui.painter().rect_filled(strip, 1.5, mp_st.accent);
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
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

fn ru_month_genitive(m: u32) -> &'static str {
    match m {
        1 => "января",
        2 => "февраля",
        3 => "марта",
        4 => "апреля",
        5 => "мая",
        6 => "июня",
        7 => "июля",
        8 => "августа",
        9 => "сентября",
        10 => "октября",
        11 => "ноября",
        _ => "декабря",
    }
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

fn parse_ru_month(s: &str) -> Option<u32> {
    let low = s.to_lowercase();
    for (prefix, m) in [
        ("янв", 1),
        ("фев", 2),
        ("мар", 3),
        ("апр", 4),
        ("мая", 5),
        ("май", 5),
        ("июн", 6),
        ("июл", 7),
        ("авг", 8),
        ("сен", 9),
        ("окт", 10),
        ("ноя", 11),
        ("дек", 12),
    ] {
        if low.contains(prefix) {
            return Some(m);
        }
    }
    None
}

fn format_range(d1: u32, m1: u32, d2: u32, m2: u32) -> String {
    if m1 == m2 {
        format!("с {d1} по {d2} {}", ru_month_genitive(m1))
    } else {
        format!("с {d1} {} по {d2} {}", ru_month_genitive(m1), ru_month_genitive(m2))
    }
}

fn format_delivery_with_dates(o: &Offer) -> String {
    let clean_text = o
        .delivery_text
        .replace(", бесплатно", "")
        .replace("бесплатно", "")
        .trim()
        .trim_end_matches(',')
        .trim()
        .to_string();
    let base = if clean_text.is_empty() {
        o.delivery_text.clone()
    } else {
        clean_text
    };
    let low = base.to_lowercase();

    let now_days = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64
        + 3 * 3600)
        / 86400;
    let (cur_y, cur_m, _) = civil_from_days(now_days);

    if low.contains("послезавтра") {
        let (_, m, d) = civil_from_days(now_days + 2);
        return format!("послезавтра ({d} {})", ru_month_genitive(m));
    }
    if low.contains("завтра") {
        let (_, m, d) = civil_from_days(now_days + 1);
        return format!("завтра ({d} {})", ru_month_genitive(m));
    }
    if low.contains("сегодня") {
        let (_, m, d) = civil_from_days(now_days);
        return format!("сегодня ({d} {})", ru_month_genitive(m));
    }

    // Если написано «С 26 декабря» или одиночная дата «8 января» (больше чем через 2 дня) — разворачиваем в «с X по Y»
    let stripped = low.strip_prefix("с ").unwrap_or(low.as_str()).trim();
    let has_verified = low.contains("✔ проверено");
    let clean_stripped = stripped.replace("· ✔ проверено", "").replace("✔ проверено", "").trim().to_string();
    if !clean_stripped.contains("по ") && !clean_stripped.contains('–') && !clean_stripped.contains('-') {
        let parts: Vec<&str> = clean_stripped.split_whitespace().collect();
        if parts.len() >= 2 {
            if let (Ok(d1), Some(m1)) = (parts[0].parse::<u32>(), parse_ru_month(parts[1])) {
                if (1..=31).contains(&d1) {
                    let y1 = if m1 < cur_m && cur_m >= 11 { cur_y + 1 } else { cur_y };
                    let z1 = days_from_civil(y1, m1, d1);
                    let diff = z1 - now_days;
                    let core = if diff <= 2 && !low.starts_with("с ") {
                        format!("{d1} {}", ru_month_genitive(m1))
                    } else {
                        let (_, m2, d2) = civil_from_days(z1 + 3);
                        format_range(d1, m1, d2, m2)
                    };
                    return if has_verified { format!("{core} · ✔ проверено") } else { core };
                }
            }
        }
    }

    let has_range = low.contains("по ") || base.contains('–') || base.contains('-');
    let has_date = parse_ru_month(&low).is_some();
    if has_range || (has_date && o.delivery_hours.is_none()) {
        return base;
    }

    let Some(hours) = o.delivery_hours else {
        return base;
    };
    let days = ((hours + 23) / 24).max(1) as i64;
    if days <= 1 {
        let (_, m1, d1) = civil_from_days(now_days + 1);
        return format!("завтра ({d1} {})", ru_month_genitive(m1));
    }
    if low.contains("до ") {
        let start_off = (days / 2).max(2);
        let (_, m1, d1) = civil_from_days(now_days + start_off);
        let (_, m2, d2) = civil_from_days(now_days + days);
        return format!("{} ({})", format_range(d1, m1, d2, m2), base);
    }
    let (_, m1, d1) = civil_from_days(now_days + days);
    let (_, m2, d2) = civil_from_days(now_days + days + 2);
    format_range(d1, m1, d2, m2)
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut candidates: Vec<String> = Vec::new();

    #[cfg(unix)]
    {
        if let Ok(out) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "sans:lang=ru"])
            .output()
        {
            if out.status.success() {
                let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !p.is_empty() {
                    candidates.push(p);
                }
            }
        }
    }

    for path in [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/DejaVuSans.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
    ] {
        candidates.push(path.to_string());
    }

    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            fonts
                .font_data
                .insert("sys_font".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "sys_font".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("sys_font".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn setup_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();

    style.visuals.panel_fill = egui::Color32::from_rgb(9, 11, 18);
    style.visuals.window_fill = egui::Color32::from_rgb(18, 22, 34);
    style.visuals.extreme_bg_color = egui::Color32::from_rgb(11, 14, 23);
    style.visuals.faint_bg_color = egui::Color32::from_rgb(15, 19, 30);
    style.visuals.selection.bg_fill = egui::Color32::from_rgb(79, 70, 229);
    style.visuals.selection.stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(199, 210, 254));

    style.visuals.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(18, 22, 34);
    style.visuals.widgets.noninteractive.bg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(35, 43, 66));
    style.visuals.widgets.noninteractive.fg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(203, 213, 225));
    style.visuals.widgets.noninteractive.rounding = egui::Rounding::same(6.0);

    style.visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(23, 29, 46);
    style.visuals.widgets.inactive.bg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(48, 58, 86));
    style.visuals.widgets.inactive.fg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(241, 245, 249));
    style.visuals.widgets.inactive.rounding = egui::Rounding::same(4.0);

    style.visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(34, 42, 66);
    style.visuals.widgets.hovered.bg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(99, 102, 241));
    style.visuals.widgets.hovered.fg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    style.visuals.widgets.hovered.rounding = egui::Rounding::same(4.0);

    style.visuals.widgets.active.bg_fill = egui::Color32::from_rgb(49, 46, 129);
    style.visuals.widgets.active.bg_stroke =
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(165, 180, 252));
    style.visuals.widgets.active.rounding = egui::Rounding::same(4.0);

    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.spacing.scroll.floating = false;
    style.spacing.scroll.bar_width = 5.0;
    style.spacing.scroll.bar_inner_margin = 4.0;
    style.spacing.scroll.bar_outer_margin = 2.0;

    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    ctx.set_style(style);
}

fn run_diag(query: &str, geo_q: &str) -> anyhow::Result<()> {
    browser::set_captcha_interactive(false);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let client = Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .timeout(Duration::from_secs(20))
        .build()?;

    let mut log = String::new();
    rt.block_on(async {
        let b_msg = browser::launch_verification_browser(
            &client,
            &[
                "https://www.wildberries.ru/",
                "https://www.ozon.ru/",
                "https://aliexpress.ru/",
                "https://market.yandex.ru/",
                "https://www.avito.ru/",
            ],
        )
        .await;
        log.push_str(&format!("Browser: {:?}\n", b_msg));
        tokio::time::sleep(Duration::from_secs(2)).await;

        let (loc, _) = match geo::resolve_location(&client, geo_q).await {
            Ok(v) => v,
            Err(e) => {
                log.push_str(&format!("Geo({geo_q}) ERR: {e}\n"));
                return;
            }
        };
        log.push_str(&format!(
            "Geo({geo_q}): {} | wb_dest={} | ym_lr={}\n",
            loc.display_name, loc.wb_dest, loc.ym_region_id
        ));

        let cfg = SearchConfig {
            marketplaces: vec![
                Marketplace::Wildberries,
                Marketplace::Ozon,
                Marketplace::AliExpress,
                Marketplace::YandexMarket,
                Marketplace::Avito,
            ],
            location: loc,
            delivery_pref: DeliveryPreference::DoesNotMatter,
            max_delivery_days: None,
            delivery_cost_filter: DeliveryCostFilter::Any,
            avito_scope: AvitoScope::AllRussia,
            avito_condition: AvitoCondition::Any,
            avito_category: AvitoCategory::All,
            avito_delivery_only: false,
            only_great_deals: false,
            min_deal_discount_pct: 30,
            hide_ali_combo: false,
            min_seller_rating: 4.3,
            allow_no_reviews: true,
            min_product_rating: 4.0,
        };

        let (raw, warns) = markets::search_all(&client, query, &cfg).await;
        log.push_str(&format!("Raw offers for '{query}': {}\n", raw.len()));
        let raw_ozon: Vec<_> = raw.iter().filter(|o| o.marketplace == Marketplace::Ozon).collect();
        log.push_str(&format!("Raw Ozon: {}\n", raw_ozon.len()));
        for o in raw_ozon.iter().take(8) {
            log.push_str(&format!("  RAW OZON: {} ₽ | {} | rev={}\n", o.price_rub, o.title, o.reviews_count));
        }
        let raw_ali: Vec<_> = raw.iter().filter(|o| o.marketplace == Marketplace::AliExpress).collect();
        log.push_str(&format!("Raw Ali: {}\n", raw_ali.len()));
        for o in raw_ali.iter().take(8) {
            log.push_str(&format!("  RAW ALI: {} ₽ | {} | combo={}\n", o.price_rub, o.title, o.is_ali_combo));
        }
        let raw_ym: Vec<_> = raw.iter().filter(|o| o.marketplace == Marketplace::YandexMarket).collect();
        log.push_str(&format!("Raw YM: {}\n", raw_ym.len()));
        for o in raw_ym.iter().take(12) {
            log.push_str(&format!("  RAW YM: {} ₽ | {}\n", o.price_rub, o.title));
        }
        for w in &warns {
            log.push_str(&format!("  WARN: {w}\n"));
        }
        let filtered = filter::filter_and_sort(query, None, None, raw, &cfg);
        let verified = verify::verify_top_offers(&client, query, None, filtered, &cfg, 3).await.offers;
        let final_offers = filter::annotate_and_filter_deals(verified, None, &cfg);
        log.push_str(&format!("Final offers: {}\n", final_offers.len()));
        let mut empty_by_mp: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut total_by_mp: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for o in &final_offers {
            let k = o.marketplace.to_string();
            *total_by_mp.entry(k.clone()).or_default() += 1;
            if o.image_url.is_empty() {
                *empty_by_mp.entry(k).or_default() += 1;
            }
        }
        for (mp, tot) in &total_by_mp {
            let emp = empty_by_mp.get(mp).copied().unwrap_or(0);
            log.push_str(&format!("  IMG STATS [{mp}]: total={tot}, empty_img={emp}\n"));
        }
        for o in final_offers.iter().take(12) {
            log.push_str(&format!(
                "  OK [{}] {} ₽ | {} | img={}\n",
                o.marketplace, o.price_rub, o.title, o.image_url
            ));
        }
        for o in final_offers.iter().filter(|o| o.marketplace == models::Marketplace::Ozon).take(5) {
            log.push_str(&format!("  OZON TOP: {} ₽ | {} | deliv={}\n", o.price_rub, o.title, format_delivery_with_dates(o)));
        }
        for o in final_offers.iter().filter(|o| o.marketplace == models::Marketplace::Wildberries).take(5) {
            log.push_str(&format!("  WB TOP: {} ₽ | {} | deliv={}\n", o.price_rub, o.title, format_delivery_with_dates(o)));
        }
        for o in final_offers.iter().filter(|o| o.marketplace == models::Marketplace::AliExpress).take(5) {
            log.push_str(&format!("  ALI TOP: {} ₽ | {} | rev={}\n", o.price_rub, o.title, o.reviews_count));
        }
        for o in final_offers.iter().filter(|o| o.marketplace == models::Marketplace::YandexMarket).take(5) {
            log.push_str(&format!("  YM TOP: {} ₽ | {} | rev={}\n", o.price_rub, o.title, o.reviews_count));
        }
        let mut img_ok = 0usize;
        let mut img_fail = 0usize;
        for o in final_offers.iter().filter(|o| !o.image_url.is_empty()).take(15) {
            let u = if o.image_url.starts_with("//") {
                format!("https:{}", o.image_url)
            } else {
                o.image_url.clone()
            };
            match client
                .get(&u)
                .header("Accept", "image/webp,image/png,image/jpeg,*/*;q=0.8")
                .timeout(Duration::from_secs(8))
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    let st = r.status();
                    match r.bytes().await {
                        Ok(b) => match image::load_from_memory(&b) {
                            Ok(_) => img_ok += 1,
                            Err(e) => {
                                img_fail += 1;
                                log.push_str(&format!("  IMG DECODE ERR [{}] ({st}): {e} | {u}\n", o.marketplace));
                            }
                        },
                        Err(e) => {
                            img_fail += 1;
                            log.push_str(&format!("  IMG BYTES ERR [{}]: {e} | {u}\n", o.marketplace));
                        }
                    }
                }
                Ok(r) => {
                    img_fail += 1;
                    log.push_str(&format!("  IMG HTTP {} [{}]: {u}\n", r.status(), o.marketplace));
                }
                Err(e) => {
                    img_fail += 1;
                    log.push_str(&format!("  IMG REQ ERR [{}]: {e} | {u}\n", o.marketplace));
                }
            }
        }
        log.push_str(&format!("IMG FETCH TEST (first 15): ok={img_ok}, fail={img_fail}\n"));
        browser::close_browser_if_launched(&client).await;
    });

    webview_host::hide_window();
    webview_host::shutdown_if_hidden();
    std::fs::write("diag.log", log)?;
    Ok(())
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--diag") {
        let q = args.get(pos + 1).map(|s| s.as_str()).unwrap_or("KZ EDC PRO");
        let geo_q = args.get(pos + 2).map(|s| s.as_str()).unwrap_or("Москва");
        let _ = run_diag(q, geo_q);
        return Ok(());
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("device-price-finder")
        .with_inner_size([1100.0, 740.0])
        .with_min_inner_size([860.0, 580.0]);
    if let Ok(img) = image::load_from_memory(include_bytes!("../assets/icons/app.png")) {
        let rgba = img.to_rgba8();
        viewport = viewport.with_icon(egui::IconData {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        });
    }
    let opts = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "Device Price Finder",
        opts,
        Box::new(|cc| Ok(Box::new(AppState::new(cc)))),
    )
}
