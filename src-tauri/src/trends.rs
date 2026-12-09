//! Tendances du jour de Bing : les recherches que Bing propose quand on clique dans sa barre
//! de recherche vide (rubrique « Tendance »). Elles sont proposées dans le bandeau « Mes
//! recherches », à part de la liste de l'utilisateur, et ne sont lancées que sur son clic.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Suggestions de Bing pour une barre de recherche vide : ce sont ses tendances.
const TRENDS_URL: &str = "https://api.bing.com/osjson.aspx?query=&mkt=fr-FR";
/// Les tendances changent dans la journée : relues toutes les deux heures.
const FRESH_FOR: Duration = Duration::from_secs(2 * 3600);
/// Après un échec, nouvel essai un quart d'heure plus tard au plus tôt.
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);

/// Dernière lecture : date et tendances (vide si la lecture a échoué).
static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);

/// Tendances en mémoire si elles sont encore fraîches ; `None` s'il faut les relire.
pub fn cached() -> Option<Vec<String>> {
    let cache = CACHE.lock().unwrap();
    let (at, list) = cache.as_ref()?;
    let limit = if list.is_empty() {
        RETRY_AFTER
    } else {
        FRESH_FOR
    };
    (at.elapsed() < limit).then(|| list.clone())
}

/// La recherche fait-elle partie des tendances lues (seules celles-ci sont acceptées) ?
pub fn contains(query: &str) -> bool {
    CACHE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|(_, list)| list.iter().any(|t| t == query))
}

/// Relit les tendances de Bing. Un échec est retenu (liste vide) pour ne pas réessayer
/// à chaque page.
pub async fn refresh(client: &reqwest::Client) -> Vec<String> {
    let list = match fetch(client).await {
        Ok(list) => list,
        Err(err) => {
            log::info!("Tendances Bing indisponibles : {err}");
            Vec::new()
        }
    };
    *CACHE.lock().unwrap() = Some((Instant::now(), list.clone()));
    list
}

async fn fetch(client: &reqwest::Client) -> Result<Vec<String>, String> {
    let body: serde_json::Value = client
        .get(TRENDS_URL)
        .header("Accept-Language", "fr-FR,fr;q=0.9")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    Ok(parse(&body))
}

/// Réponse au format OpenSearch : `["", ["tendance 1", "tendance 2", …], …]`.
fn parse(body: &serde_json::Value) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    for item in body.get(1).and_then(|v| v.as_array()).into_iter().flatten() {
        let Some(q) = item.as_str().map(str::trim) else {
            continue;
        };
        if !q.is_empty() && q.chars().count() <= 100 && !list.iter().any(|t| t == q) {
            list.push(q.to_string());
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lit_les_tendances() {
        let body = serde_json::json!([
            "",
            ["psg aston villa", " mathilde panot ", "", "psg aston villa"],
            [],
            [],
            {"google:suggestrelevance": [1300, 1299]}
        ]);
        assert_eq!(parse(&body), vec!["psg aston villa", "mathilde panot"]);
        assert!(parse(&serde_json::json!({"erreur": 1})).is_empty());
    }
}
