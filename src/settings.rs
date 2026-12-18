use crate::models::{
    AvitoCategory, AvitoCondition, AvitoScope, DeliveryPreference, GeoLocation, ViewMode,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedSettings {
    pub use_wb: bool,
    pub use_ozon: bool,
    pub use_ali: bool,
    pub use_ym: bool,
    pub use_avito: bool,
    pub avito_scope: AvitoScope,
    pub avito_condition: AvitoCondition,
    pub avito_category: AvitoCategory,
    pub avito_delivery_only: bool,
    pub address_input: String,
    pub location: GeoLocation,
    pub delivery_pref: DeliveryPreference,
    pub max_delivery_days_enabled: bool,
    pub max_delivery_days_input: String,
    pub delivery_cost_mode: u8,
    pub delivery_cost_max_input: String,
    pub hide_ali_combo: bool,
    pub allow_no_reviews: bool,
    pub min_seller_rating: f32,
    pub view_mode: ViewMode,
}

impl Default for PersistedSettings {
    fn default() -> Self {
        Self {
            use_wb: true,
            use_ozon: true,
            use_ali: true,
            use_ym: true,
            use_avito: true,
            avito_scope: AvitoScope::MyCity,
            avito_condition: AvitoCondition::Any,
            avito_category: AvitoCategory::All,
            avito_delivery_only: false,
            address_input: "Москва".to_string(),
            location: GeoLocation {
                query: "Москва".to_string(),
                display_name: "Москва (по умолчанию)".to_string(),
                lat: 55.7558,
                lon: 37.6173,
                wb_dest: -1257786,
                nearest_pvz: None,
                ym_region_id: 213,
                avito_slug: "moskva".to_string(),
            },
            delivery_pref: DeliveryPreference::DoesNotMatter,
            max_delivery_days_enabled: false,
            max_delivery_days_input: "7".to_string(),
            delivery_cost_mode: 0,
            delivery_cost_max_input: "200".to_string(),
            hide_ali_combo: false,
            allow_no_reviews: false,
            min_seller_rating: 4.3,
            view_mode: ViewMode::List,
        }
    }
}

pub fn config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for key in ["APPDATA", "LOCALAPPDATA"] {
            if let Some(val) = std::env::var_os(key) {
                if !val.is_empty() {
                    return Some(PathBuf::from(val).join("device-price-finder"));
                }
            }
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| {
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("device-price-finder")
            })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            let p = PathBuf::from(xdg);
            if p.is_absolute() {
                return Some(p.join("device-price-finder"));
            }
        }
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join(".config").join("device-price-finder"))
    }
}

pub fn atomic_write_file(path: &Path, data: &str) -> bool {
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let pid = std::process::id();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{pid}.{seq}.tmp"));
    if std::fs::write(&tmp, data).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if std::fs::rename(&tmp, path).is_ok() {
        return true;
    }
    std::thread::sleep(std::time::Duration::from_millis(20));
    if std::fs::rename(&tmp, path).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&tmp);
    false
}

fn config_file_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("settings.json"))
}

pub fn load() -> PersistedSettings {
    let Some(path) = config_file_path() else {
        return PersistedSettings::default();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return PersistedSettings::default();
    };
    let mut parsed: PersistedSettings = serde_json::from_str(&raw).unwrap_or_default();
    parsed.min_seller_rating = parsed.min_seller_rating.clamp(3.0, 5.0);
    if parsed.delivery_cost_mode > 2 {
        parsed.delivery_cost_mode = 0;
    }
    parsed
}

pub fn save(settings: &PersistedSettings) -> bool {
    let Some(path) = config_file_path() else {
        return false;
    };
    let Ok(json) = serde_json::to_string_pretty(settings) else {
        return false;
    };
    atomic_write_file(&path, &json)
}
