//! Accès à distance : relie l'application au serveur personnel de l'utilisateur (dossier
//! `server/` du dépôt), pour suivre ses points depuis un téléphone.
//!
//! C'est l'application qui se connecte au serveur, jamais l'inverse : aucun port à ouvrir.
//! Elle envoie son état quand il change, et attend les ordres. Seuls ceux reconnus par
//! [`run_command`] sont exécutés. Les cookies et jetons Microsoft ne quittent pas le PC.

use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::Notify;
use url::Url;

use crate::rewards::{FetchError, RewardsSummary};
use crate::AppState;

const KEYRING_SERVICE: &str = "com.powange.rewardsautoplay";
const KEYRING_USER: &str = "remote-token";
/// Durée d'une attente d'ordres (le serveur répond au plus tard après ce délai).
const WAIT_SECONDS: u64 = 25;
/// L'état est comparé chaque minute au dernier envoyé, en plus des envois immédiats.
const PUSH_EVERY: Duration = Duration::from_secs(60);
const RETRY_MIN: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(120);
/// Sans PC associé, la boucle vérifie de loin en loin (l'association la réveille).
const IDLE: Duration = Duration::from_secs(30);

/// Serveur associé, enregistré avec les réglages ; le jeton est dans le gestionnaire
/// d'identifiants de Windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteServer {
    pub url: String,
    pub user: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub server: Option<RemoteServer>,
    /// Dernier échange réussi ; sinon `error` dit pourquoi.
    pub connected: bool,
    pub error: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum RemoteError {
    /// Le serveur ne connaît plus ce PC (dissocié depuis le site).
    Unknown,
    Other(String),
}

/// Ordre venu du site.
#[derive(Debug, Clone, Deserialize)]
struct Command {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    args: Value,
}

/// Actions que cette version sait faire : le site ne propose que celles-ci.
const FEATURES: [&str; 4] = ["task", "search", "xbox", "windows"];
/// Résultats des derniers ordres (identifiant, erreur éventuelle), renvoyés au site.
static RESULTS: Mutex<Vec<(String, Option<String>)>> = Mutex::new(Vec::new());

/// Un ordre est terminé : le site l'apprend avec le prochain état, envoyé tout de suite.
pub fn finish_command(id: String, result: Result<(), String>) {
    if let Err(err) = &result {
        log::info!("Accès à distance : action impossible ({err})");
    }
    {
        let mut results = RESULTS.lock().unwrap();
        results.push((id, result.err()));
        let excess = results.len().saturating_sub(10);
        results.drain(..excess);
    }
    PUSH.notify_one();
}

#[derive(Clone, PartialEq, Eq)]
struct Link {
    url: String,
    token: String,
}

/// Association en cours, gardée en mémoire.
static LINK: Mutex<Option<Link>> = Mutex::new(None);
static STATUS: Mutex<(bool, Option<String>)> = Mutex::new((false, None));
/// Résultat de la dernière lecture de Rewards (`None` : aucune depuis le démarrage).
static LAST_READ: Mutex<Option<Result<(), ReadProblem>>> = Mutex::new(None);
/// Envoi demandé, même si l'état n'a pas changé.
static PUSH: Notify = Notify::const_new();
/// Fenêtres ouvertes, fermées ou renommées : envoi si l'état a changé.
static WINDOWS: Notify = Notify::const_new();
static LINKED: Notify = Notify::const_new();

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReadProblem {
    LoggedOut,
    Failed(String),
}

fn link() -> Option<Link> {
    LINK.lock().unwrap().clone()
}

/// Adresse du serveur ramenée à son origine. Le HTTPS est exigé, sauf sur ce PC (essais).
fn server_origin(text: &str) -> Result<String, String> {
    let text = text.trim();
    let full = if text.contains("://") {
        text.to_string()
    } else {
        format!("https://{text}")
    };
    let url = Url::parse(&full).map_err(|_| "Adresse du serveur invalide.".to_string())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
    if url.host_str().is_none() || !(url.scheme() == "https" || url.scheme() == "http" && local) {
        return Err("L'adresse du serveur doit commencer par https://.".into());
    }
    Ok(url.origin().ascii_serialization())
}

fn client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(concat!("RewardsAutoplay/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(WAIT_SECONDS + 15))
                // Le jeton ne doit pas suivre une redirection vers un autre site.
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("client HTTP")
        })
        .clone()
}

async fn answer(request: reqwest::RequestBuilder) -> Result<Value, RemoteError> {
    let response = request
        .send()
        .await
        .map_err(|_| RemoteError::Other("serveur injoignable".into()))?;
    let status = response.status();
    let body: Option<Value> = response.json().await.ok();
    if status.is_success() {
        return body.ok_or_else(|| {
            RemoteError::Other("cette adresse n'est pas celle d'un serveur Rewards Autoplay".into())
        });
    }
    let field = |name: &str| body.as_ref().and_then(|b| b.get(name)?.as_str());
    // Un 401 du proxy (protection par mot de passe…) ne doit pas dissocier le PC.
    if field("code") == Some("device_unknown") {
        return Err(RemoteError::Unknown);
    }
    Err(RemoteError::Other(match field("error") {
        Some(message) => message.to_string(),
        None => format!("le serveur a répondu par une erreur {}", status.as_u16()),
    }))
}

async fn send_pair(url: &str, code: &str, device: &str) -> Result<(String, String), RemoteError> {
    let body = answer(
        client()
            .post(format!("{url}/api/agent/pair"))
            .json(&json!({ "code": code, "device": device })),
    )
    .await?;
    let field = |name: &str| body.get(name)?.as_str().map(str::to_string);
    field("token").zip(field("user")).ok_or_else(|| {
        RemoteError::Other("cette adresse n'est pas celle d'un serveur Rewards Autoplay".into())
    })
}

async fn send_state(link: &Link, body: String) -> Result<(), RemoteError> {
    answer(
        client()
            .post(format!("{}/api/agent/state", link.url))
            .bearer_auth(&link.token)
            .header("Content-Type", "application/json")
            .body(body),
    )
    .await
    .map(|_| ())
}

async fn next_commands(link: &Link, wait: u64) -> Result<Vec<Command>, RemoteError> {
    let body = answer(
        client()
            .get(format!("{}/api/agent/commands?wait={wait}", link.url))
            .bearer_auth(&link.token),
    )
    .await?;
    let Some(commands) = body.get("commands").and_then(Value::as_array) else {
        return Err(RemoteError::Other("réponse inattendue du serveur".into()));
    };
    Ok(commands
        .iter()
        .filter_map(|c| serde_json::from_value(c.clone()).ok())
        .collect())
}

fn keyring_entry() -> keyring::Result<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
}

pub fn status<R: Runtime>(app: &AppHandle<R>) -> RemoteStatus {
    let (connected, error) = STATUS.lock().unwrap().clone();
    let server = link().and_then(|_| app.state::<AppState>().store.remote_server());
    RemoteStatus {
        connected: connected && server.is_some(),
        error: error.filter(|_| server.is_some()),
        server,
    }
}

/// Note le résultat d'un échange et prévient l'interface s'il change.
fn set_status<R: Runtime>(app: &AppHandle<R>, connected: bool, error: Option<String>) {
    {
        let mut status = STATUS.lock().unwrap();
        if *status == (connected, error.clone()) {
            return;
        }
        *status = (connected, error);
    }
    let _ = app.emit("remote-updated", self::status(app));
}

/// Associe ce PC à un compte du serveur, avec le code affiché par le site.
pub async fn pair<R: Runtime>(
    app: &AppHandle<R>,
    url: &str,
    code: &str,
) -> Result<RemoteStatus, String> {
    let url = server_origin(url)?;
    let device = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
    let (token, user) = send_pair(&url, code, &device)
        .await
        .map_err(|err| match err {
            RemoteError::Other(message) => message,
            RemoteError::Unknown => "PC refusé par le serveur".into(),
        })?;
    // Ancien serveur : il oublie ce PC.
    if let Some(previous) = link() {
        let _ = send_unpair(&previous).await;
    }
    keyring_entry()
        .and_then(|entry| entry.set_password(&token))
        .map_err(|e| format!("enregistrement du jeton impossible : {e}"))?;
    app.state::<AppState>()
        .store
        .set_remote_server(Some(RemoteServer {
            url: url.clone(),
            user,
        }));
    *STATUS.lock().unwrap() = (true, None);
    *LINK.lock().unwrap() = Some(Link { url, token });
    LINKED.notify_waiters();
    PUSH.notify_one();
    Ok(status(app))
}

async fn send_unpair(link: &Link) -> Result<(), RemoteError> {
    answer(
        client()
            .post(format!("{}/api/agent/unpair", link.url))
            .bearer_auth(&link.token),
    )
    .await
    .map(|_| ())
}

/// Dissocie ce PC ; le serveur efface ses données s'il est joignable.
pub async fn unpair<R: Runtime>(app: &AppHandle<R>) -> RemoteStatus {
    if let Some(link) = link() {
        if let Err(RemoteError::Other(err)) = send_unpair(&link).await {
            log::warn!("Accès à distance : le serveur n'a pas pu être prévenu ({err})");
        }
        forget(app, &link);
    }
    status(app)
}

/// Oublie l'association `old`, sauf si une autre l'a déjà remplacée.
fn forget<R: Runtime>(app: &AppHandle<R>, old: &Link) {
    {
        let mut current = LINK.lock().unwrap();
        if current.as_ref() != Some(old) {
            return;
        }
        *current = None;
    }
    if let Ok(entry) = keyring_entry() {
        let _ = entry.delete_credential();
    }
    app.state::<AppState>().store.set_remote_server(None);
    *STATUS.lock().unwrap() = (false, None);
    let _ = app.emit("remote-updated", status(app));
}

/// Une fenêtre de tâche s'est ouverte, fermée, ou a changé de titre.
pub fn note_windows() {
    WINDOWS.notify_one();
}

/// Rewards vient d'être relu : le résultat part au serveur.
pub fn note_read(result: &Result<RewardsSummary, FetchError>) {
    *LAST_READ.lock().unwrap() = Some(match result {
        Ok(_) => Ok(()),
        Err(FetchError::NotLoggedIn) => Err(ReadProblem::LoggedOut),
        Err(err) => Err(ReadProblem::Failed(err.to_string())),
    });
    PUSH.notify_one();
}

/// État envoyé au serveur, ou `None` tant que Rewards n'a pas été lu depuis le démarrage.
fn snapshot<R: Runtime>(app: &AppHandle<R>) -> Option<Value> {
    let read = LAST_READ.lock().unwrap().clone()?;
    let state = app.state::<AppState>();
    // À part, sans aucun verrou pris : les titres sont demandés au thread principal.
    let windows = crate::auth::task_windows(app);
    let settings = state.store.settings();
    let history = state.store.points_history();
    let recent = &history[history.len().saturating_sub(32)..];
    let mut body = json!({
        "version": app.package_info().version.to_string(),
        "features": FEATURES,
        "windows": windows,
        "commands": RESULTS
            .lock()
            .unwrap()
            .iter()
            .map(|(id, error)| json!({ "id": id, "error": error }))
            .collect::<Vec<_>>(),
        "nextSearch": crate::auth::next_free_search(app),
        "xbox": state.store.xbox_progress(),
        "devices": {
            "xboxPc": settings.xbox_pc,
            "xboxConsole": settings.xbox_console,
            "xboxMobile": settings.xbox_mobile,
            "gamePass": matches!(
                settings.subscription,
                crate::store::Subscription::Premium
                    | crate::store::Subscription::Ultimate
                    | crate::store::Subscription::PcGamePass
            ),
        },
        "goal": state.store.goal().map(|g| json!({ "title": g.title, "price": g.price })),
        "history": recent
            .iter()
            .map(|(date, balance)| json!({ "date": date, "balance": balance }))
            .collect::<Vec<_>>(),
    });
    let summary = state.summary.lock().unwrap().clone();
    // Recherches libres : en cours ou non, nombre du jour et bonus « cherchez plus ».
    body["search"] = json!({
        "open": crate::auth::free_search_open(app),
        "today": state.store.searches_done_today(),
        "bonus": summary.as_ref().and_then(RewardsSummary::search_bonus),
    });
    // Sans données à cause d'une panne, le champ est absent : le serveur garde les dernières.
    if summary.is_some() || read == Err(ReadProblem::LoggedOut) {
        body["summary"] = json!(summary);
    }
    if let Err(ReadProblem::Failed(message)) = read {
        body["error"] = json!(message);
    }
    Some(body)
}

/// Exécute un ordre venu du site. Un ordre inconnu (serveur plus récent) est ignoré.
fn run_command<R: Runtime>(app: &AppHandle<R>, command: Command) {
    let Command { id, kind, args } = command;
    match kind.as_str() {
        "refresh" => {
            let app = app.clone();
            // À part : l'attente d'ordres continue pendant la lecture.
            tauri::async_runtime::spawn(async move {
                crate::rewards::forget_quest_pages();
                // L'échec d'une lecture figure déjà dans l'état envoyé.
                let _ = crate::refresh(&app).await;
                finish_command(id, Ok(()));
            });
        }
        // L'interface fait le même travail qu'un clic sur la tâche, puis rend compte.
        "task" => {
            let key = args.get("key").and_then(Value::as_str).unwrap_or_default();
            let _ = app.emit_to("main", "remote-task", json!({ "id": id, "key": key }));
        }
        "search" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let result = crate::auth::launch_next_search(&app).await;
                finish_command(id, result);
            });
        }
        "close" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let window = args.get("window").and_then(Value::as_str);
                finish_command(id, crate::auth::close_task_window(&app, window).await);
            });
        }
        "xbox" => {
            let activity = args
                .get("activity")
                .and_then(|a| serde_json::from_value(a.clone()).ok());
            let done = args.get("done").and_then(Value::as_bool);
            let (Some(activity), Some(done)) = (activity, done) else {
                return finish_command(id, Err("quête Xbox inconnue".into()));
            };
            let store = &app.state::<AppState>().store;
            store.set_xbox_activity(chrono::Local::now().date_naive(), activity, done);
            let _ = app.emit("xbox-progress-updated", store.xbox_progress());
            finish_command(id, Ok(()));
        }
        other => {
            log::warn!("Accès à distance : ordre inconnu « {other} »");
            finish_command(id, Err("action inconnue de cette version".into()));
        }
    }
}

/// Attend la fin du délai, ou une nouvelle association.
async fn pause(delay: Duration) {
    tokio::select! {
        _ = tokio::time::sleep(delay) => {}
        _ = LINKED.notified() => {}
    }
}

/// Traite l'échec d'un échange : PC dissocié, ou nouvel essai de plus en plus espacé.
async fn failed<R: Runtime>(
    app: &AppHandle<R>,
    link: &Link,
    err: RemoteError,
    retry: &mut Duration,
) {
    match err {
        RemoteError::Unknown => {
            log::info!("Accès à distance : ce PC a été dissocié sur le serveur");
            forget(app, link);
        }
        RemoteError::Other(message) => {
            if self::link().as_ref() == Some(link) {
                if STATUS.lock().unwrap().1.as_ref() != Some(&message) {
                    log::warn!("Accès à distance : {message}");
                }
                set_status(app, false, Some(message));
            }
            pause(*retry).await;
            *retry = (*retry * 2).min(RETRY_MAX);
        }
    }
}

pub fn spawn<R: Runtime>(app: AppHandle<R>) {
    let server = app.state::<AppState>().store.remote_server();
    if let (Some(server), Ok(token)) = (server, keyring_entry().and_then(|e| e.get_password())) {
        *LINK.lock().unwrap() = Some(Link {
            url: server.url,
            token,
        });
    }

    // Attente des ordres.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut retry = RETRY_MIN;
        loop {
            let Some(link) = link() else {
                pause(IDLE).await;
                continue;
            };
            match next_commands(&link, WAIT_SECONDS).await {
                Ok(commands) => {
                    retry = RETRY_MIN;
                    // Dissocié ou associé à un autre serveur pendant l'attente : rien à faire.
                    if self::link().as_ref() != Some(&link) {
                        continue;
                    }
                    set_status(&handle, true, None);
                    // Un serveur qui répond aussitôt sans ordre ne doit pas être sollicité en boucle.
                    if commands.is_empty() {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    for command in commands {
                        run_command(&handle, command);
                    }
                }
                Err(err) => failed(&handle, &link, err, &mut retry).await,
            }
        }
    });

    // Envoi de l'état.
    tauri::async_runtime::spawn(async move {
        let mut sent: Option<(Link, String)> = None;
        let mut retry = RETRY_MIN;
        loop {
            let asked = tokio::select! {
                _ = PUSH.notified() => true,
                _ = WINDOWS.notified() => {
                    // Une page qui se charge change plusieurs fois de titre.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    false
                }
                _ = tokio::time::sleep(PUSH_EVERY) => false,
            };
            let Some(link) = link() else { continue };
            let Some(body) = snapshot(&app).map(|b| b.to_string()) else {
                continue;
            };
            let unchanged = sent.as_ref().is_some_and(|(l, b)| *l == link && *b == body);
            if unchanged && !asked {
                continue;
            }
            match send_state(&link, body.clone()).await {
                Ok(()) => {
                    retry = RETRY_MIN;
                    sent = Some((link, body));
                }
                Err(err) => {
                    sent = None;
                    failed(&app, &link, err, &mut retry).await;
                    PUSH.notify_one();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adresse_du_serveur() {
        assert_eq!(
            server_origin(" rewards.exemple.fr/ ").unwrap(),
            "https://rewards.exemple.fr"
        );
        assert_eq!(
            server_origin("https://rewards.exemple.fr:8443/#compte").unwrap(),
            "https://rewards.exemple.fr:8443"
        );
        assert!(server_origin("http://127.0.0.1:8080").is_ok());
        assert!(server_origin("http://rewards.exemple.fr").is_err());
        assert!(server_origin("").is_err());
    }

    /// Échange complet avec un vrai serveur : `REMOTE_TEST=adresse,code`.
    #[test]
    #[ignore = "demande un serveur lancé"]
    fn echange_avec_le_serveur() {
        let config = std::env::var("REMOTE_TEST").unwrap();
        let (url, code) = config.split_once(',').unwrap();
        tauri::async_runtime::block_on(async {
            assert!(matches!(
                send_pair(url, "FAUX", "PC").await,
                Err(RemoteError::Other(_))
            ));
            let (token, user) = send_pair(url, code, "PC de test").await.unwrap();
            assert!(!user.is_empty());
            let link = Link {
                url: url.to_string(),
                token,
            };
            let body = json!({ "summary": { "availablePoints": 42 } }).to_string();
            send_state(&link, body).await.unwrap();
            let commands = next_commands(&link, 20).await.unwrap();
            assert_eq!(commands.len(), 1);
            assert!(!commands[0].id.is_empty());
            assert_eq!(commands[0].kind, "task");
            assert_eq!(commands[0].args["key"], "a#1");
            send_unpair(&link).await.unwrap();
            assert_eq!(
                next_commands(&link, 0).await.unwrap_err(),
                RemoteError::Unknown
            );
        });
    }
}
