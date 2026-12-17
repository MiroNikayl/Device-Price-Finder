use crate::models::Device;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// Читает `data/sheets.js` (или `Github/data/sheets.js`) и извлекает все актуальные девайсы.
pub fn load_devices(path: &Path, include_strikethrough: bool) -> Result<Vec<Device>> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("Не удалось прочитать файл таблицы: {}", path.display()))?;

    let start = raw
        .find('{')
        .context("В sheets.js не найден JSON-объект")?;
    let end = raw
        .rfind('}')
        .context("В sheets.js не найдена закрывающая скобка JSON")?;
    let json: Value = serde_json::from_str(&raw[start..=end])
        .context("Ошибка разбора JSON из sheets.js")?;

    let mut devices = Vec::new();
    let mut seen = HashSet::new();

    for (category, label) in [
        ("keyboards", "Клавиатуры"),
        ("switches", "Свитчи"),
        ("monitors", "Мониторы"),
    ] {
        if let Some(rows) = json.get(category).and_then(|v| v.as_array()) {
            extract_table_rows(rows, label, include_strikethrough, &mut seen, &mut devices);
        }
    }

    if let Some(rows) = json.get("mouse").and_then(|v| v.as_array()) {
        extract_mouse_rows(rows, &mut seen, &mut devices);
    }

    Ok(devices)
}

fn cell_str(row: &[Value], col: usize) -> Option<(String, bool)> {
    for cell in row {
        if cell.get("c").and_then(|v| v.as_u64()) == Some(col as u64) {
            let text = cell
                .get("t")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .replace('\n', " ");
            let strike = cell.get("st").and_then(|v| v.as_u64()).unwrap_or(0) == 1;
            return Some((text, strike));
        }
    }
    None
}

fn extract_table_rows(
    rows: &[Value],
    category: &str,
    include_strikethrough: bool,
    seen: &mut HashSet<String>,
    out: &mut Vec<Device>,
) {
    let mut in_table = false;
    let mut price_col = 4usize;

    for row_val in rows {
        let Some(row) = row_val.as_array() else {
            continue;
        };
        if row.is_empty() {
            continue;
        }

        let c0 = cell_str(row, 0).map(|(t, _)| t).unwrap_or_default();
        let lower0 = c0.to_lowercase();
        if (lower0 == "тир" || lower0 == "tier" || lower0 == "матрица") && row.len() >= 3 {
            in_table = true;
            for cell in row {
                let t = cell.get("t").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                if t.contains("цена") || t.contains("стоим") || t.contains("price") {
                    if let Some(c) = cell.get("c").and_then(|v| v.as_u64()) {
                        price_col = c as usize;
                    }
                }
            }
            continue;
        }
        if !in_table || row.len() == 1 {
            continue;
        }

        let Some((name, name_strike)) = cell_str(row, 1) else {
            continue;
        };
        if name.is_empty() || (!include_strikethrough && name_strike) {
            continue;
        }

        let sheet_price = cell_str(row, price_col)
            .map(|(t, _)| t)
            .unwrap_or_default();

        let key = format!("{category}::{}", name.to_lowercase());
        if seen.insert(key) {
            out.push(Device {
                category: category.to_string(),
                tier: c0,
                name,
                sheet_price,
            });
        }
    }
}

fn extract_mouse_rows(
    rows: &[Value],
    seen: &mut HashSet<String>,
    out: &mut Vec<Device>,
) {
    for row_val in rows {
        let Some(row) = row_val.as_array() else {
            continue;
        };
        for cell in row {
            let text = cell
                .get("t")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            // Вкладка мышей содержит ссылки на конкретные модели вида `1. Endgame gear op1 8k v2`
            let has_link = cell.get("l").is_some();
            if !has_link || text.is_empty() {
                continue;
            }
            let clean = text
                .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ' ')
                .split('(')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if clean.len() < 4 || clean.to_lowercase().contains("сравнить") {
                continue;
            }
            let key = format!("Мыши::{}", clean.to_lowercase());
            if seen.insert(key) {
                out.push(Device {
                    category: "Мыши".to_string(),
                    tier: "-".to_string(),
                    name: clean,
                    sheet_price: String::new(),
                });
            }
        }
    }
}
