use crate::models::{Marketplace, Offer};
use crate::settings;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT_QUERIES: usize = 16;
const MAX_CACHED_SEARCHES: usize = 5;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CachedSearch {
    pub query: String,
    pub city_name: String,
    pub timestamp_unix: u64,
    pub raw_offers: Vec<Offer>,
    pub min_price_rub: Option<u64>,
    pub visible_count: usize,
    pub marketplaces: Vec<Marketplace>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchHistory {
    pub recent_queries: Vec<String>,
    pub cached_searches: Vec<CachedSearch>,
}

impl SearchHistory {
    pub fn record_query(&mut self, query: &str) {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = trimmed.to_lowercase();
        self.recent_queries.retain(|q| q.to_lowercase() != key);
        self.recent_queries.insert(0, trimmed.to_string());
        self.recent_queries.truncate(MAX_RECENT_QUERIES);
    }

    pub fn record_results(
        &mut self,
        query: &str,
        city_name: &str,
        raw_offers: Vec<Offer>,
        min_price_rub: Option<u64>,
        visible_count: usize,
        marketplaces: Vec<Marketplace>,
    ) {
        self.record_query(query);
        if raw_offers.is_empty() {
            return;
        }
        let trimmed = query.trim();
        let key = trimmed.to_lowercase();
        self.cached_searches
            .retain(|c| c.query.to_lowercase() != key);
        let timestamp_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.cached_searches.insert(
            0,
            CachedSearch {
                query: trimmed.to_string(),
                city_name: city_name.to_string(),
                timestamp_unix,
                raw_offers,
                min_price_rub,
                visible_count,
                marketplaces,
            },
        );
        self.cached_searches.truncate(MAX_CACHED_SEARCHES);
    }

    pub fn remove_query(&mut self, query: &str) {
        let key = query.to_lowercase();
        self.recent_queries.retain(|q| q.to_lowercase() != key);
    }

    pub fn remove_cached(&mut self, idx: usize) {
        if idx < self.cached_searches.len() {
            self.cached_searches.remove(idx);
        }
    }
}

fn history_file_path() -> Option<PathBuf> {
    settings::config_dir().map(|d| d.join("history.json"))
}

pub fn load() -> SearchHistory {
    let Some(path) = history_file_path() else {
        return SearchHistory::default();
    };
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return SearchHistory::default();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return SearchHistory::default();
    };
    let recent_queries = val
        .get("recent_queries")
        .and_then(|v| serde_json::from_value::<Vec<String>>(v.clone()).ok())
        .unwrap_or_default();
    let cached_searches = val
        .get("cached_searches")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| serde_json::from_value::<CachedSearch>(item.clone()).ok())
                .filter(|c| !c.query.trim().is_empty())
                .take(MAX_CACHED_SEARCHES)
                .collect()
        })
        .unwrap_or_default();
    SearchHistory {
        recent_queries,
        cached_searches,
    }
}

pub fn save(history: &SearchHistory) {
    let Some(path) = history_file_path() else {
        return;
    };
    let Ok(json) = serde_json::to_string(history) else {
        return;
    };
    let _ = settings::atomic_write_file(&path, &json);
}

pub fn format_relative_time(ts_unix: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let diff = now.saturating_sub(ts_unix);
    if diff < 60 {
        "только что".to_string()
    } else if diff < 3600 {
        format!("{} мин. назад", diff / 60)
    } else if diff < 86400 {
        format!("{} ч. назад", diff / 3600)
    } else {
        format!("{} дн. назад", diff / 86400)
    }
}
