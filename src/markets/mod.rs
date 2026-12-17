pub mod ali;
pub mod avito;
pub mod ozon;
pub mod wb;
pub mod ymarket;

use crate::models::{Marketplace, Offer, SearchConfig};
use futures_util::future::join_all;
use reqwest::Client;

pub async fn search_all(
    client: &Client,
    query: &str,
    cfg: &SearchConfig,
) -> (Vec<Offer>, Vec<String>) {
    search_all_with_progress(client, query, cfg, |_, _, _| {}).await
}

pub async fn search_all_with_progress<F>(
    client: &Client,
    query: &str,
    cfg: &SearchConfig,
    mut on_progress: F,
) -> (Vec<Offer>, Vec<String>)
where
    F: FnMut(usize, usize, Marketplace),
{
    let total = cfg.marketplaces.len().max(1);
    let mut offers = Vec::new();
    let mut warnings = Vec::new();

    if crate::webview_host::is_running() {
        for (idx, &mp) in cfg.marketplaces.iter().enumerate() {
            on_progress(idx + 1, total, mp);
            let res = match mp {
                Marketplace::Wildberries => wb::search(client, query, cfg).await,
                Marketplace::Ozon => ozon::search(client, query, cfg).await,
                Marketplace::AliExpress => ali::search(client, query, cfg).await,
                Marketplace::YandexMarket => ymarket::search(client, query, cfg).await,
                Marketplace::Avito => avito::search(client, query, cfg).await,
            };
            match res {
                Ok(mut list) => offers.append(&mut list),
                Err(err) => warnings.push(format!("{mp}: {err}")),
            }
        }
        return (offers, warnings);
    }

    on_progress(1, total, cfg.marketplaces[0]);
    let futs = cfg.marketplaces.iter().map(|&mp| async move {
        let res = match mp {
            Marketplace::Wildberries => wb::search(client, query, cfg).await,
            Marketplace::Ozon => ozon::search(client, query, cfg).await,
            Marketplace::AliExpress => ali::search(client, query, cfg).await,
            Marketplace::YandexMarket => ymarket::search(client, query, cfg).await,
            Marketplace::Avito => avito::search(client, query, cfg).await,
        };
        (mp, res)
    });

    let results = join_all(futs).await;

    for (mp, res) in results {
        match res {
            Ok(mut list) => offers.append(&mut list),
            Err(err) => warnings.push(format!("{mp}: {err}")),
        }
    }

    (offers, warnings)
}
