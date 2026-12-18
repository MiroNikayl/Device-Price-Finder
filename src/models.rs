use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Marketplace {
    Wildberries,
    Ozon,
    AliExpress,
    YandexMarket,
    Avito,
}

impl Marketplace {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Wildberries => "Wildberries",
            Self::Ozon => "Ozon",
            Self::AliExpress => "AliExpress",
            Self::YandexMarket => "Yandex Market",
            Self::Avito => "Avito",
        }
    }
}

impl fmt::Display for Marketplace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliveryPreference {
    Faster,
    DoesNotMatter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    #[default]
    List,
    Grid,
    Compact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemCondition {
    New,
    LikeNew,
    Used,
    NeedsRepair,
}

impl ItemCondition {
    pub fn label(self) -> &'static str {
        match self {
            Self::New => "Новое",
            Self::LikeNew => "Как новое",
            Self::Used => "Б/У",
            Self::NeedsRepair => "На запчасти",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeliveryCostFilter {
    Any,
    FreeOnly,
    MaxRub(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AvitoScope {
    MyCity,
    AllRussia,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AvitoCondition {
    Any,
    NewOnly,
    LikeNew,
    Excellent,
    Good,
    Satisfactory,
    UsedOnly,
    NeedsRepair,
}

impl AvitoCondition {
    pub const ALL: &'static [AvitoCondition] = &[
        Self::Any,
        Self::NewOnly,
        Self::LikeNew,
        Self::Excellent,
        Self::Good,
        Self::Satisfactory,
        Self::UsedOnly,
        Self::NeedsRepair,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Любое (Новые и Б/У)",
            Self::NewOnly => "Только новое",
            Self::LikeNew => "Как новое",
            Self::Excellent => "Отличное",
            Self::Good => "Хорошее",
            Self::Satisfactory => "Удовлетворительное",
            Self::UsedOnly => "Только Б/У",
            Self::NeedsRepair => "Требует ремонта",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AvitoCategory {
    All,
    Phones,
    Computer,
    AudioVideo,
    Laptops,
    Tablets,
    Gaming,
    Photo,
}

impl AvitoCategory {
    pub const ALL: &'static [AvitoCategory] = &[
        Self::All,
        Self::Phones,
        Self::Computer,
        Self::AudioVideo,
        Self::Laptops,
        Self::Tablets,
        Self::Gaming,
        Self::Photo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "Все категории",
            Self::Phones => "Телефоны",
            Self::Computer => "Товары для компьютера",
            Self::AudioVideo => "Аудио и видео",
            Self::Laptops => "Ноутбуки",
            Self::Tablets => "Планшеты и книги",
            Self::Gaming => "Игры и приставки",
            Self::Photo => "Фототехника",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::All => "",
            Self::Phones => "telefony",
            Self::Computer => "tovary_dlya_kompyutera",
            Self::AudioVideo => "audio_i_video",
            Self::Laptops => "noutbuki",
            Self::Tablets => "planshety_i_elektronnye_knigi",
            Self::Gaming => "igry_pristavki_i_programmy",
            Self::Photo => "fototehnika",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeoLocation {
    pub query: String,
    pub display_name: String,
    pub lat: f64,
    pub lon: f64,
    pub wb_dest: i64,
    pub nearest_pvz: Option<String>,
    pub ym_region_id: i64,
    pub avito_slug: String,
}

impl Default for GeoLocation {
    fn default() -> Self {
        Self {
            query: "Москва".to_string(),
            display_name: "Москва (по умолчанию)".to_string(),
            lat: 55.7558,
            lon: 37.6173,
            wb_dest: -1257786,
            nearest_pvz: None,
            ym_region_id: 213,
            avito_slug: "moskva".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchConfig {
    pub marketplaces: Vec<Marketplace>,
    pub location: GeoLocation,
    pub delivery_pref: DeliveryPreference,
    pub max_delivery_days: Option<u32>,
    pub delivery_cost_filter: DeliveryCostFilter,
    pub avito_scope: AvitoScope,
    pub avito_condition: AvitoCondition,
    pub avito_category: AvitoCategory,
    pub avito_delivery_only: bool,
    pub only_great_deals: bool,
    pub min_deal_discount_pct: u32,
    pub hide_ali_combo: bool,
    pub min_seller_rating: f32,
    pub allow_no_reviews: bool,
    pub min_product_rating: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub category: String,
    pub tier: String,
    pub name: String,
    pub sheet_price: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Offer {
    pub marketplace: Marketplace,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub image_url: String,
    #[serde(default)]
    pub price_rub: u64,
    #[serde(default)]
    pub delivery_hours: Option<u32>,
    #[serde(default)]
    pub delivery_cost_rub: Option<u64>,
    #[serde(default)]
    pub delivery_text: String,
    #[serde(default)]
    pub product_rating: Option<f32>,
    #[serde(default)]
    pub reviews_count: u32,
    #[serde(default)]
    pub seller_name: String,
    #[serde(default)]
    pub seller_rating: Option<f32>,
    #[serde(default)]
    pub ref_price_rub: Option<u64>,
    #[serde(default)]
    pub discount_pct: Option<i32>,
    #[serde(default)]
    pub is_ali_combo: bool,
    #[serde(default)]
    pub condition: Option<ItemCondition>,
    #[serde(default)]
    pub has_avito_delivery: Option<bool>,
    #[serde(default)]
    pub location_text: Option<String>,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceResult {
    pub device: Device,
    pub best_offer: Option<Offer>,
    pub alternatives: Vec<Offer>,
    pub warnings: Vec<String>,
}
