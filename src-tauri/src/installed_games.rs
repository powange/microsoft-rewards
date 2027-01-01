//! Jeux du Microsoft Store et de l'app Xbox installés sur ce PC, à lancer d'un clic pour les
//! quêtes Xbox (un jeu PC lancé avec le compte Microsoft compte pour « Jouer à un jeu PC »).
//!
//! Windows liste les applications installées (`Get-AppxPackage`) et celles du menu Démarrer
//! avec leur identifiant de lancement (`Get-StartApps`). Sont retenus comme jeux : ceux qui
//! portent le fichier de configuration des jeux Xbox (`MicrosoftGame.config`) et ceux du
//! catalogue Game Pass. Le lancement passe par le dossier des applications de Windows, comme
//! un clic dans le menu Démarrer.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledGame {
    pub name: String,
    /// Identifiant de lancement (AUMID) : `Famille!Application`.
    pub app_id: String,
    pub game_pass: bool,
    /// Gratuit sans abonnement (Fortnite, Solitaire…).
    pub free: bool,
}

#[derive(Debug, Deserialize)]
struct StartApp {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "AppID")]
    app_id: String,
}

#[derive(Debug, Deserialize)]
struct Package {
    #[serde(rename = "Pfn")]
    family: String,
    #[serde(rename = "Game")]
    game: bool,
}

#[derive(Debug, Deserialize)]
struct Listing {
    #[serde(default)]
    apps: Vec<StartApp>,
    #[serde(default)]
    packages: Vec<Package>,
}

/// Script PowerShell : applications du menu Démarrer et paquets installés, en JSON (UTF-8).
const LIST_SCRIPT: &str = r#"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$apps = @(Get-StartApps | Where-Object { $_.AppID -like '*!*' } | Select-Object Name, AppID)
$packages = @(Get-AppxPackage | Where-Object { -not $_.IsFramework -and -not $_.IsResourcePackage } | ForEach-Object {
  $config = if ($_.InstallLocation) { Join-Path $_.InstallLocation 'MicrosoftGame.config' } else { '' }
  [pscustomobject]@{ Pfn = $_.PackageFamilyName; Game = [bool]($config -and (Test-Path -LiteralPath $config -ErrorAction SilentlyContinue)) }
})
@{ apps = $apps; packages = $packages } | ConvertTo-Json -Depth 3 -Compress
"#;

#[cfg(windows)]
fn run_listing() -> Result<Listing, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            LIST_SCRIPT,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("PowerShell indisponible : {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "liste des applications illisible : {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(text.trim().trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn run_listing() -> Result<Listing, String> {
    Err("disponible seulement sous Windows".into())
}

/// Jeux installés, triés par nom. `catalog` : familles du catalogue Game Pass → gratuit, lu
/// en même temps que la liste de Windows (les deux prennent plusieurs secondes).
pub async fn list(
    catalog: impl std::future::Future<Output = BTreeMap<String, bool>>,
) -> Result<Vec<InstalledGame>, String> {
    let listing = tauri::async_runtime::spawn_blocking(run_listing);
    let catalog = catalog.await;
    let listing = listing.await.map_err(|e| e.to_string())??;
    Ok(select_games(listing, &catalog))
}

fn select_games(listing: Listing, catalog: &BTreeMap<String, bool>) -> Vec<InstalledGame> {
    let installed: BTreeMap<&str, bool> = listing
        .packages
        .iter()
        .map(|p| (p.family.as_str(), p.game))
        .collect();
    let mut games: Vec<InstalledGame> = listing
        .apps
        .into_iter()
        .filter_map(|app| {
            let family = app.app_id.split('!').next()?.to_string();
            let has_config = *installed.get(family.as_str())?;
            let in_catalog = catalog.get(&family).copied();
            if !has_config && in_catalog.is_none() {
                return None;
            }
            Some(InstalledGame {
                name: app.name,
                app_id: app.app_id,
                game_pass: in_catalog.is_some(),
                free: in_catalog == Some(true),
            })
        })
        .collect();
    games.sort_by_key(|g| g.name.to_lowercase());
    // Un jeu peut avoir plusieurs entrées dans le menu Démarrer : une seule ligne par nom.
    games.dedup_by(|b, a| a.name.eq_ignore_ascii_case(&b.name));
    games
}

/// Lance un jeu par son identifiant de lancement, comme depuis le menu Démarrer.
pub fn launch(app_id: &str) -> Result<(), String> {
    // Identifiant attendu : « Famille_éditeur!Application », sans autre caractère.
    let valid = app_id.contains('!')
        && app_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '!'));
    if !valid {
        return Err("identifiant de jeu invalide".into());
    }
    std::process::Command::new("explorer.exe")
        .arg(format!("shell:AppsFolder\\{app_id}"))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("lancement impossible : {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retient_les_jeux_installes() {
        let listing: Listing = serde_json::from_str(r#"{
            "apps": [
                {"Name": "Microsoft Solitaire Collection", "AppID": "Microsoft.MicrosoftSolitaireCollection_8wekyb3d8bbwe!App"},
                {"Name": "Sea of Thieves", "AppID": "Microsoft.SeaofThieves_8wekyb3d8bbwe!SeaofThieves"},
                {"Name": "Calculatrice", "AppID": "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"},
                {"Name": "Jeu acheté", "AppID": "Studio.Jeu_abc!Game"},
                {"Name": "Jeu désinstallé", "AppID": "Studio.Ancien_abc!Game"}
            ],
            "packages": [
                {"Pfn": "Microsoft.MicrosoftSolitaireCollection_8wekyb3d8bbwe", "Game": false},
                {"Pfn": "Microsoft.SeaofThieves_8wekyb3d8bbwe", "Game": true},
                {"Pfn": "Microsoft.WindowsCalculator_8wekyb3d8bbwe", "Game": false},
                {"Pfn": "Studio.Jeu_abc", "Game": true}
            ]
        }"#).unwrap();
        let catalog: BTreeMap<String, bool> = [
            (
                "Microsoft.MicrosoftSolitaireCollection_8wekyb3d8bbwe".to_string(),
                true,
            ),
            ("Microsoft.SeaofThieves_8wekyb3d8bbwe".to_string(), false),
        ]
        .into();
        let games = select_games(listing, &catalog);
        let names: Vec<_> = games
            .iter()
            .map(|g| (g.name.as_str(), g.game_pass, g.free))
            .collect();
        assert_eq!(
            names,
            vec![
                ("Jeu acheté", false, false),
                ("Microsoft Solitaire Collection", true, true),
                ("Sea of Thieves", true, false),
            ]
        );
        assert!(launch("Studio.Jeu_abc!Game; calc").is_err());
    }
}
