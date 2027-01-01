//! Connexion au compte Microsoft via la vraie page de connexion, dans une fenêtre WebView2.
//!
//! L'app ne voit jamais le mot de passe : elle lit seulement les cookies de session une fois
//! la connexion terminée. Cette fenêtre n'a accès à aucune commande de l'application.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use url::Url;

const LOGIN_LABEL: &str = "login";
const LOGIN_URL: &str = "https://rewards.bing.com/auth/login";

pub fn open_login<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(LOGIN_LABEL) {
        window.show()?;
        return window.set_focus();
    }
    WebviewWindowBuilder::new(
        app,
        LOGIN_LABEL,
        WebviewUrl::External(Url::parse(LOGIN_URL).unwrap()),
    )
    .title("Connexion à Microsoft Rewards")
    .inner_size(520.0, 760.0)
    .center()
    .on_page_load(|window, payload| {
        // Le retour sur rewards.bing.com signale une connexion probablement réussie :
        // on le confirme en lisant le tableau de bord.
        if payload.event() != PageLoadEvent::Finished
            || payload.url().host_str() != Some("rewards.bing.com")
        {
            return;
        }
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn(async move {
            if crate::refresh(&app).await.is_ok() {
                if let Some(login) = app.get_webview_window(LOGIN_LABEL) {
                    let _ = login.close();
                }
                crate::show_main(&app);
            }
        });
    })
    .build()?;
    Ok(())
}

/// Supprime les cookies et données de navigation, ce qui déconnecte le compte Microsoft.
pub async fn logout<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or("fenêtre principale introuvable")?;
    tauri::async_runtime::spawn_blocking(move || window.clear_all_browsing_data())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

const SITE_LABEL: &str = "rewards-site";

/// Lien et titre de la tâche sur laquelle cliquer au prochain chargement de la fenêtre Rewards.
static PENDING_CLICK: Mutex<Option<(String, Option<String>)>> = Mutex::new(None);

/// Script injecté dans la page Rewards : attend que la tâche dont le lien est `target` soit
/// affichée et active (React branché), puis clique dessus comme l'utilisateur le ferait.
/// C'est ce clic qui fait valider l'activité par le site, qui ouvre ensuite la recherche Bing.
const CLICK_SCRIPT: &str = r#"(() => {
  const target = __TARGET__;
  const norm = (u) => {
    try {
      const x = new URL(u, location.href);
      const params = [...x.searchParams].map(([k, v]) => [k.toLowerCase(), v])
        .filter(([k]) => k !== "rnoreward").sort();
      return (x.host.replace(/^www\./, "") + x.pathname.replace(/\/$/, "") + "?"
        + params.map((p) => p.join("=")).join("&")).toLowerCase();
    } catch { return ""; }
  };
  const want = norm(target);
  // Repli : même page de destination et même requête `q`, quand les autres paramètres du
  // lien ont changé entre l'actualisation et l'affichage de la page.
  const loose = (u) => {
    try {
      const x = new URL(u, location.href);
      return (x.host.replace(/^www\./, "") + x.pathname.replace(/\/$/, "") + "?"
        + (x.searchParams.get("q") || "")).toLowerCase();
    } catch { return ""; }
  };
  const wantLoose = (() => {
    try { return new URL(target).searchParams.get("q") ? loose(target) : null; } catch { return null; }
  })();
  const props = (el) => {
    const key = Object.keys(el).find((k) => k.startsWith("__reactProps"));
    return key ? el[key] : null;
  };
  // Plusieurs éléments peuvent avoir le même lien : toutes les cartes « Explorer sur Bing »
  // mènent à l'accueil de Bing, plusieurs étapes d'une quête aussi. On garde celui qui
  // contient le titre de la tâche, dans son propre bloc. Si l'ambiguïté reste, on ne clique pas.
  const clean = (s) => (s || "").replace(/[\u200b\s]+/g, " ").trim().toLowerCase();
  const rawTitle = __TITLE__;
  const wantTitle = clean(rawTitle);
  const owns = (el, all) => {
    if (!wantTitle) return false;
    for (let n = el, depth = 0; n && depth < 8; n = n.parentElement, depth++) {
      if (all.some((o) => o !== el && n.contains(o))) return false;
      if (clean(n.textContent).includes(wantTitle)) return true;
    }
    return false;
  };
  const pick = (els) => {
    const list = [...new Set(els)];
    if (!list.length) return null;
    const mine = list.filter((el) => owns(el, list));
    if (mine.length) return mine[0];
    return list.length === 1 ? list[0] : null;
  };
  const result = (el) => (el ? { el, ready: Boolean(props(el)) } : null);
  const find = () => exact() || looseMatch();
  const looseMatch = () => {
    if (!wantLoose) return null;
    return result(pick([...document.querySelectorAll("a[href]")]
      .filter((el) => loose(el.getAttribute("href")) === wantLoose)));
  };
  const exact = () => {
    const direct = [...document.querySelectorAll("a[href], button, [role=button], [role=link]")]
      .filter((el) => {
        const p = props(el);
        const link = el.getAttribute("href") || (p && (p.href || p.destination));
        return link && norm(link) === want;
      });
    if (direct.length) return result(pick(direct));
    const nested = [...document.querySelectorAll("*")]
      .filter((el) => {
        const p = props(el);
        const link = p && (p.href || p.destination);
        return typeof link === "string" && norm(link) === want;
      })
      .map((el) => el.querySelector("a, button, [role=button]") || el);
    const el = pick(nested);
    return el ? { el, ready: true } : null;
  };
  const started = Date.now();
  const tick = () => {
    const found = find();
    if (found && found.ready) {
      found.el.scrollIntoView({ block: "center" });
      found.el.style.outline = "3px solid #4cc28a";
      setTimeout(() => {
        found.el.click();
        // Signal à l'application (la page n'a pas d'autre moyen de la joindre) : le titre de
        // la page change un instant. Elle vérifie ensuite que le site a bien ouvert sa fenêtre.
        const title = document.title;
        document.title = "__rewards-autoplay-clicked__";
        setTimeout(() => { document.title = title; }, 100);
      }, 700);
      return;
    }
    if (Date.now() - started < 20000) setTimeout(tick, 300);
    else notFound();
  };
  // Tâche introuvable : on le dit plutôt que de laisser l'utilisateur attendre un clic.
  const notFound = () => {
    const bar = document.createElement("div");
    bar.setAttribute("role", "status");
    bar.style.cssText = "position:fixed;left:50%;top:16px;transform:translateX(-50%);z-index:2147483647;"
      + "max-width:min(640px,calc(100% - 32px));padding:12px 44px 12px 16px;border-radius:10px;"
      + "background:#1f2a24;color:#fff;font:14px/1.4 system-ui,sans-serif;box-shadow:0 6px 24px rgba(0,0,0,.35)";
    bar.textContent = "Rewards Autoplay n'a pas trouvé "
      + (rawTitle ? "« " + rawTitle + " »" : "la tâche")
      + " sur cette page. Cliquez dessus vous-même : c'est ce clic qui valide les points.";
    const close = document.createElement("button");
    close.type = "button";
    close.textContent = "×";
    close.setAttribute("aria-label", "Fermer");
    close.style.cssText = "position:absolute;right:8px;top:6px;border:0;background:none;color:#fff;font-size:20px;cursor:pointer";
    close.onclick = () => bar.remove();
    bar.append(close);
    document.body.append(bar);
  };
  tick();
})();"#;

/// Étape en cours d'une session guidée (« Faire mes tâches »).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct GuideStep {
    pub index: usize,
    pub total: usize,
    pub title: String,
}

static GUIDE: Mutex<Option<GuideStep>> = Mutex::new(None);

/// Arrête la session guidée et retire son bandeau de la fenêtre Rewards.
pub fn stop_guide<R: Runtime>(app: &AppHandle<R>) {
    *GUIDE.lock().unwrap() = None;
    if let Some(window) = app.get_webview_window(SITE_LABEL) {
        let _ = window.eval("document.getElementById('rewards-autoplay-guide')?.remove()");
    }
}

/// Session guidée menée à son terme : les fenêtres Rewards et de recherche ne servent plus.
pub fn finish_guide<R: Runtime>(app: &AppHandle<R>) {
    stop_guide(app);
    close_task_windows(app);
}

/// Ferme les fenêtres de recherche et la fenêtre Rewards.
fn close_task_windows<R: Runtime>(app: &AppHandle<R>) {
    for (label, window) in app.webview_windows() {
        if label.starts_with(SEARCH_LABEL) || label == SITE_LABEL {
            let _ = window.close();
        }
    }
}

/// Fenêtre de tâche ouverte, telle que la montre l'accès à distance.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TaskWindow {
    pub id: String,
    /// « rewards » (site Microsoft Rewards) ou « search » (recherche Bing).
    pub kind: &'static str,
    pub title: String,
}

fn task_window_kind(label: &str) -> Option<&'static str> {
    if label == SITE_LABEL {
        Some("rewards")
    } else if label.starts_with(SEARCH_LABEL) {
        Some("search")
    } else {
        None
    }
}

/// Fenêtres Rewards et de recherche ouvertes. Interroge les fenêtres : ne pas appeler avec un
/// verrou pris (voir [`keep_live_geometry`]).
pub fn task_windows<R: Runtime>(app: &AppHandle<R>) -> Vec<TaskWindow> {
    let mut windows: Vec<TaskWindow> = app
        .webview_windows()
        .into_iter()
        .filter_map(|(label, window)| {
            Some(TaskWindow {
                kind: task_window_kind(&label)?,
                title: window.title().unwrap_or_default(),
                id: label,
            })
        })
        .collect();
    windows.sort_by(|a, b| a.id.cmp(&b.id));
    windows
}

/// Ferme une fenêtre de tâche (`None` : toutes) et attend qu'elle ait disparu. Une fenêtre
/// déjà fermée n'est pas une erreur ; les autres fenêtres de l'application sont refusées.
pub async fn close_task_window<R: Runtime>(
    app: &AppHandle<R>,
    id: Option<&str>,
) -> Result<(), String> {
    if id.is_some_and(|id| task_window_kind(id).is_none()) {
        return Err("fenêtre inconnue".into());
    }
    let open = || {
        app.webview_windows()
            .into_iter()
            .filter(|(label, _)| {
                task_window_kind(label).is_some() && id.is_none_or(|id| id == label)
            })
            .map(|(_, window)| window)
            .collect::<Vec<_>>()
    };
    for window in open() {
        let _ = window.close();
    }
    for _ in 0..40 {
        if open().is_empty() {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err("la fenêtre ne s'est pas fermée".into())
}

/// Maximum de points de recherche PC atteint : ferme les fenêtres des recherches libres.
/// Pendant une session guidée, la fenêtre Rewards reste ouverte pour la suite. Renvoie
/// `true` si des fenêtres ont été fermées.
pub fn close_free_search<R: Runtime>(app: &AppHandle<R>) -> bool {
    if !MY_SEARCH_MODE.load(Ordering::SeqCst) {
        return false;
    }
    let guided = GUIDE.lock().unwrap().is_some();
    let mut closed = false;
    for (label, window) in app.webview_windows() {
        if label.starts_with(SEARCH_LABEL) || (label == SITE_LABEL && !guided) {
            closed |= window.close().is_ok();
        }
    }
    closed
}

/// Adresse réservée : les boutons du bandeau y naviguent, l'application intercepte la
/// navigation (la page Rewards n'a aucun accès aux commandes de l'application).
const GUIDE_PATH: &str = "/__rewards-autoplay/";

/// Bandeau de la session guidée, en bas de la page Rewards.
const GUIDE_SCRIPT: &str = r##"(() => {
  const step = __STEP__;
  document.getElementById("rewards-autoplay-guide")?.remove();
  const bar = document.createElement("div");
  bar.id = "rewards-autoplay-guide";
  bar.setAttribute("role", "region");
  bar.setAttribute("aria-label", "Session guidée Rewards Autoplay");
  bar.style.cssText = "position:fixed;left:50%;bottom:16px;transform:translateX(-50%);z-index:2147483647;"
    + "display:flex;align-items:center;gap:12px;flex-wrap:wrap;max-width:calc(100% - 32px);"
    + "padding:10px 12px 10px 16px;border-radius:12px;background:#1f2a24;color:#fff;"
    + "font:14px/1.4 system-ui,sans-serif;box-shadow:0 6px 24px rgba(0,0,0,.35)";
  const text = document.createElement("span");
  text.textContent = "Tâche " + (step.index + 1) + " / " + step.total + " · " + step.title;
  const go = (action) => () => { location.href = location.origin + "/__rewards-autoplay/" + action; };
  const button = (label, action, primary) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    b.onclick = go(action);
    b.style.cssText = "border:0;border-radius:8px;padding:6px 12px;cursor:pointer;font:600 14px system-ui,sans-serif;"
      + (primary ? "background:#4cc28a;color:#0b130f" : "background:transparent;color:#fff;border:1px solid #5b6b62");
    return b;
  };
  const last = step.index + 1 >= step.total;
  bar.append(text, button(last ? "Terminer ✓" : "Tâche suivante ▸", last ? "finish" : "next", true));
  if (!last) bar.append(button("Arrêter", "end", false));
  document.body.append(bar);
})();"##;

/// Texte à chercher pour une tâche « recherchez sur Bing … », mis dans le champ de recherche
/// de Bing quand la page s'ouvre, puis lancé : c'est la suite du clic de l'utilisateur sur la
/// tâche (une tâche, une recherche).
static PENDING_QUERY: Mutex<Option<String>> = Mutex::new(None);

/// Préfixe des fenêtres de recherche ouvertes par le site Rewards.
const SEARCH_LABEL: &str = "bing-search";
static SEARCH_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Script injecté dans une page Bing : si le champ de recherche est vide, y met `query`,
/// lui donne le focus, puis lance la recherche une fois écoulé l'écart minimal avec la
/// précédente (`__WAIT__`, en millisecondes).
const FILL_SCRIPT: &str = r##"(() => {
  const query = __QUERY__;
  const wait = __WAIT__;
  const started = Date.now();
  // La recherche est lancée comme un appui sur Entrée, une fois écoulé l'écart que Microsoft
  // demande depuis la recherche précédente (sinon elle ne compte pas).
  const submit = (box) => {
    if (box.value.trim() !== query) return;
    const form = box.form || document.querySelector("#sb_form");
    if (form && form.requestSubmit) return form.requestSubmit();
    for (const type of ["keydown", "keypress", "keyup"]) {
      box.dispatchEvent(new KeyboardEvent(type, { key: "Enter", code: "Enter", keyCode: 13, which: 13, bubbles: true }));
    }
  };
  const tick = () => {
    const box = document.querySelector("#sb_form_q, textarea[name=q], input[name=q]");
    if (box) {
      if (!box.value.trim()) {
        const proto = box instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
        Object.getOwnPropertyDescriptor(proto, "value").set.call(box, query);
        box.dispatchEvent(new Event("input", { bubbles: true }));
        setTimeout(() => submit(box), Math.max(wait, 1200));
      }
      box.focus();
      box.select();
      return;
    }
    if (Date.now() - started < 15000) setTimeout(tick, 300);
  };
  tick();
})();"##;

/// Tâche ouverte depuis une notification : les fenêtres se ferment d'elles-mêmes une fois la
/// recherche Bing affichée.
static AUTO_CLOSE: Mutex<bool> = Mutex::new(false);
/// Numéro de la dernière tâche ouverte : une fermeture programmée pour une tâche ne doit pas
/// fermer les fenêtres de la suivante.
static TASK_NUMBER: AtomicUsize = AtomicUsize::new(0);

/// Délai entre l'affichage des résultats de la recherche et la fermeture des fenêtres : le
/// temps que Bing enregistre la recherche pour Microsoft Rewards.
const AUTO_CLOSE_DELAY: std::time::Duration = std::time::Duration::from_secs(10);

/// Page de résultats Bing chargée pour une tâche faite d'une seule recherche : ferme la
/// fenêtre de recherche et la fenêtre Rewards quelques secondes plus tard.
fn maybe_close_after_search<R: Runtime>(app: &AppHandle<R>, url: &Url) {
    let host = url.host_str().unwrap_or_default();
    let is_results = (host == "bing.com" || host == "www.bing.com")
        && url.path().starts_with("/search")
        && url.query_pairs().any(|(k, v)| k == "q" && !v.is_empty());
    if !is_results || !std::mem::take(&mut *AUTO_CLOSE.lock().unwrap()) {
        return;
    }
    let app = app.clone();
    let task = TASK_NUMBER.load(Ordering::SeqCst);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(AUTO_CLOSE_DELAY).await;
        if TASK_NUMBER.load(Ordering::SeqCst) == task {
            close_task_windows(&app);
        }
    });
}

/// Remplit le champ de recherche si la page chargée est Bing et qu'un texte est en attente,
/// puis lance la recherche.
fn fill_pending_query<R: Runtime>(window: &tauri::WebviewWindow<R>, url: &Url) {
    let host = url.host_str().unwrap_or_default();
    let is_bing = host == "bing.com" || host == "www.bing.com";
    if !is_bing {
        return;
    }
    if let Some(query) = PENDING_QUERY.lock().unwrap().take() {
        let query = serde_json::to_string(&query).unwrap_or_default();
        let wait = search_wait().as_millis().to_string();
        let _ = window.eval(
            FILL_SCRIPT
                .replace("__QUERY__", &query)
                .replace("__WAIT__", &wait),
        );
    }
}

/// Bandeau « Mes recherches » dans les pages Bing : la prochaine recherche de la liste de
/// l'utilisateur, lancée seulement quand il clique. Comme pour la session guidée, les boutons
/// naviguent vers une adresse réservée que l'application intercepte.
const MY_SEARCH_SCRIPT: &str = r##"(() => {
  const info = __INFO__;
  document.getElementById("rewards-autoplay-searches")?.remove();
  // « Recherches associées » de la page de résultats : liens vers d'autres recherches Bing.
  const related = () => {
    const current = (new URL(location.href).searchParams.get("q") || "").trim().toLowerCase();
    const queries = new Map();
    // Bing fait passer ses liens par une redirection /ck/a?…&u=a1<adresse en base64>.
    const target = (href) => {
      const u = new URL(href, location.href);
      if (u.pathname !== "/ck/a") return u;
      const enc = u.searchParams.get("u") || "";
      if (!enc.startsWith("a1")) return null;
      const b64 = enc.slice(2).replace(/-/g, "+").replace(/_/g, "/");
      const bytes = Uint8Array.from(atob(b64 + "=".repeat((4 - b64.length % 4) % 4)), (c) => c.charCodeAt(0));
      return new URL(new TextDecoder().decode(bytes), location.href);
    };
    const add = (a) => {
      try {
        const u = target(a.getAttribute("href") || "");
        const q = (u?.searchParams.get("q") || "").trim();
        if (!u || !/(^|\.)bing\.com$/.test(u.hostname) || u.pathname !== "/search" || !q) return;
        if (u.searchParams.has("filters") || q.toLowerCase() === current) return;
        queries.set(q.toLowerCase(), q);
      } catch {}
    };
    const boxes = new Set(document.querySelectorAll("#brsv3, #inline_rs, .b_rs, .b_rrsr, .richrswrapper,"
      + " [aria-label*='Recherches associ' i], [aria-label*='Related searches' i]"));
    for (const h of document.querySelectorAll("h2, h3")) {
      if (!/recherches associ|related searches/i.test(h.textContent || "")) continue;
      const box = h.closest(".b_rs, .b_ans, aside, section") || h.parentElement;
      if (box) boxes.add(box);
    }
    for (const box of boxes) box.querySelectorAll("a[href]").forEach(add);
    return [...queries.values()];
  };
  const bar = document.createElement("div");
  bar.id = "rewards-autoplay-searches";
  bar.setAttribute("role", "region");
  bar.setAttribute("aria-label", "Mes recherches");
  bar.style.cssText = "position:fixed;right:16px;bottom:16px;z-index:2147483647;max-width:min(420px,calc(100% - 32px));"
    + "display:flex;flex-direction:column;gap:8px;padding:12px 14px;border-radius:12px;background:#1f2a24;color:#fff;"
    + "font:14px/1.4 system-ui,sans-serif;box-shadow:0 6px 24px rgba(0,0,0,.35)";
  const head = document.createElement("div");
  head.style.cssText = "display:flex;justify-content:space-between;gap:12px;color:#b8c7bf;font-size:12px";
  const stats = document.createElement("span");
  stats.id = "rewards-autoplay-stats";
  stats.textContent = info.stats;
  const close = document.createElement("button");
  close.type = "button";
  close.textContent = "×";
  close.setAttribute("aria-label", "Masquer");
  close.style.cssText = "border:0;background:none;color:#fff;font-size:18px;line-height:1;cursor:pointer";
  close.onclick = () => bar.remove();
  head.append(stats, close);
  bar.append(head);
  const go = (action, q) => () => {
    location.href = location.origin + "/__rewards-autoplay/" + action + (q ? "?q=" + encodeURIComponent(q) : "");
  };
  const button = (label, primary) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    b.style.cssText = "border:0;border-radius:8px;padding:8px 12px;cursor:pointer;text-align:left;font:600 14px system-ui,sans-serif;"
      + (primary ? "background:#4cc28a;color:#0b130f" : "background:#2d3b33;color:#fff");
    return b;
  };
  // Microsoft ne compte pas une recherche lancée quelques secondes à peine après la
  // précédente : les boutons attendent la fin du délai.
  const ready = Date.now() + (info.waitMs || 0);
  const actions = [];
  const action = (b, run) => {
    actions.push(b);
    b.onclick = () => { if (Date.now() >= ready) run(); };
    return b;
  };
  const wait = document.createElement("div");
  wait.style.cssText = "color:#f3c969;font-size:12px";
  if (info.query) bar.append(action(button("Rechercher « " + info.query + " » ▸", true), go("my-search")));
  // Recherche associée tirée au hasard au moment du clic (la section peut s'afficher après coup).
  const relatedButton = button("Recherche associée au hasard ▸", !info.query);
  relatedButton.hidden = true;
  action(relatedButton, () => {
    const list = related();
    if (list.length) go("related-search", list[Math.floor(Math.random() * list.length)])();
  });
  bar.append(relatedButton);
  // Tendance du jour de Bing : à part de la liste, proposée une par une.
  if (info.trend) {
    bar.append(action(button("Tendance Bing : « " + info.trend + " » ▸", !info.query), go("trend-search", info.trend)));
  }
  bar.append(wait);
  const countdown = () => {
    const left = Math.ceil((ready - Date.now()) / 1000);
    for (const b of actions) {
      b.disabled = left > 0;
      b.style.opacity = left > 0 ? "0.5" : "1";
      b.style.cursor = left > 0 ? "default" : "pointer";
    }
    wait.hidden = left <= 0;
    wait.textContent = "Patientez " + left + " s : Microsoft ne compte pas une recherche trop rapprochée de la précédente.";
    if (left > 0) setTimeout(countdown, 250);
  };
  countdown();
  if (info.query) {
    const skip = document.createElement("button");
    skip.type = "button";
    skip.textContent = "Passer à la suivante";
    skip.style.cssText = "align-self:flex-start;border:0;background:none;color:#b8c7bf;cursor:pointer;font:13px system-ui,sans-serif;padding:0";
    skip.onclick = go("skip-search");
    bar.append(skip);
  }
  const started = Date.now();
  const watch = () => {
    const found = info.related ? related().length : 0;
    relatedButton.hidden = !found;
    if (found) relatedButton.textContent = "Recherche associée au hasard (" + found + ") ▸";
    // Sans liste, tendance ni recherches associées, le bandeau n'a rien à proposer.
    bar.style.display = !info.query && !info.trend && !found ? "none" : "flex";
    if (Date.now() - started < 15000) setTimeout(watch, 700);
  };
  bar.style.display = info.query || info.trend ? "flex" : "none";
  document.body.append(bar);
  watch();
  // Certaines pages de Bing (réponse IA d'une question…) se reconstruisent après le
  // chargement et effacent le bandeau : il est remis tant qu'il n'a pas été fermé.
  let closed = false;
  close.addEventListener("click", () => { closed = true; });
  const keep = setInterval(() => {
    if (closed || document.getElementById("rewards-autoplay-searches") !== null && !bar.isConnected) {
      return clearInterval(keep);
    }
    if (!bar.isConnected && document.body) document.body.append(bar);
  }, 1000);
})();"##;

/// Recherches libres en cours : le bandeau « Mes recherches » est proposé.
static MY_SEARCH_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Activité quotidienne de recherches libres (« Rechercher pour gagner »).
fn is_search_to_earn(title: &str) -> bool {
    let t = title.to_lowercase();
    t.contains("rechercher pour gagner") || t.contains("search to earn")
}

/// Affiche le bandeau « Mes recherches » sur une page Bing : prochaine recherche de la liste,
/// tendance du jour de Bing et recherche associée de la page, selon les réglages.
fn show_my_search_bar<R: Runtime>(window: &tauri::WebviewWindow<R>, url: &Url) {
    if !MY_SEARCH_MODE.load(Ordering::SeqCst) {
        return;
    }
    if !is_bing(url) {
        return;
    }
    let app = window.app_handle();
    let state = app.state::<crate::AppState>();
    let next = state.store.next_search();
    let settings = state.store.settings();
    let trend = if settings.search_trends {
        match crate::trends::cached() {
            Some(list) => state.store.next_trend(&list),
            None => {
                // Tendances pas encore lues : le bandeau est remis une fois qu'elles le sont.
                let client = state.http.clone();
                let (window, url) = (window.clone(), url.clone());
                tauri::async_runtime::spawn(async move {
                    if !crate::trends::refresh(&client).await.is_empty()
                        && window.url().is_ok_and(|u| u == url)
                    {
                        show_my_search_bar(&window, &url);
                    }
                });
                None
            }
        }
    } else {
        None
    };
    let related = settings.search_related && url.path().starts_with("/search");
    if next.is_none() && trend.is_none() && !related {
        return;
    }
    let info = serde_json::json!({
        "query": next.map(|n| n.query),
        "trend": trend,
        "related": related,
        "stats": bar_stats(app),
        "waitMs": search_wait().as_millis() as u64,
    });
    let _ = window.eval(MY_SEARCH_SCRIPT.replace("__INFO__", &info.to_string()));
}

/// Écart minimal entre deux recherches pour que Microsoft les compte toutes les deux
/// (constaté : 6 à 7 secondes ; on garde une marge).
const SEARCH_SPACING: std::time::Duration = std::time::Duration::from_secs(8);
/// Dernière page de résultats Bing chargée, et quand.
static LAST_SEARCH_PAGE: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);

fn is_bing(url: &Url) -> bool {
    matches!(url.host_str(), Some("bing.com" | "www.bing.com"))
}

/// Page de résultats Bing pour `query`.
fn bing_search_url(query: &str, form: &str) -> Url {
    let mut target = Url::parse("https://www.bing.com/search").unwrap();
    target
        .query_pairs_mut()
        .append_pair("q", query)
        .append_pair("form", form);
    target
}

/// Retient qu'une page de résultats vient de se charger, quelle que soit la tâche qui l'a
/// ouverte : toutes les recherches comptent dans l'écart à respecter. Une page rechargée à
/// l'identique n'est pas une nouvelle recherche.
fn note_search_page<R: Runtime>(app: &AppHandle<R>, url: &Url) {
    if !is_bing(url) || !url.path().starts_with("/search") {
        return;
    }
    {
        let mut last = LAST_SEARCH_PAGE.lock().unwrap();
        if last.as_ref().is_some_and(|(u, _)| u == url.as_str()) {
            return;
        }
        *last = Some((url.to_string(), std::time::Instant::now()));
    }
    if MY_SEARCH_MODE.load(Ordering::SeqCst) {
        tauri::async_runtime::spawn(read_points_after_search(app.clone()));
    }
}

/// Numéro de la dernière recherche libre affichée.
static FREE_SEARCH_NUMBER: AtomicUsize = AtomicUsize::new(0);
/// Lectures des points après une recherche libre : la première avant que la suivante soit
/// possible, la seconde si Microsoft n'avait encore rien compté.
const POINTS_DELAYS: [std::time::Duration; 2] = [
    std::time::Duration::from_secs(6),
    std::time::Duration::from_secs(14),
];

/// Relit les points après chaque recherche libre, même quand elles s'enchaînent ou que la
/// fenêtre principale est cachée (ses minuteries sont alors ralenties).
async fn read_points_after_search<R: Runtime>(app: AppHandle<R>) {
    let number = FREE_SEARCH_NUMBER.fetch_add(1, Ordering::SeqCst) + 1;
    let counters = |s: &crate::rewards::RewardsSummary| {
        let searches: Vec<i64> = s.searches.iter().map(|c| c.progress).collect();
        (s.available_points, searches, s.search_bonus())
    };
    let state = app.state::<crate::AppState>();
    let before = state.summary.lock().unwrap().as_ref().map(counters);
    for delay in POINTS_DELAYS {
        tokio::time::sleep(delay).await;
        let read = crate::refresh(&app).await;
        let changed = read.is_ok_and(|s| Some(counters(&s)) != before);
        // Une recherche plus récente fait sa propre lecture.
        if changed || FREE_SEARCH_NUMBER.load(Ordering::SeqCst) != number {
            return;
        }
    }
}

/// Des recherches libres sont en cours : leur fenêtre est ouverte.
pub fn free_search_open<R: Runtime>(app: &AppHandle<R>) -> bool {
    MY_SEARCH_MODE.load(Ordering::SeqCst)
        && app
            .webview_windows()
            .keys()
            .any(|label| task_window_kind(label).is_some())
}

/// Temps à attendre avant de proposer une nouvelle recherche, compté depuis le chargement de
/// la dernière page de résultats.
fn search_wait() -> std::time::Duration {
    LAST_SEARCH_PAGE
        .lock()
        .unwrap()
        .as_ref()
        .map(|(_, at)| SEARCH_SPACING.saturating_sub(at.elapsed()))
        .unwrap_or_default()
}

/// Ligne du haut du bandeau : recherches lancées aujourd'hui et points PC du jour.
fn bar_stats<R: Runtime>(app: &AppHandle<R>) -> String {
    let state = app.state::<crate::AppState>();
    let done = state.store.searches_done_today();
    let mut text = format!(
        "Mes recherches · {done} lancée{} aujourd'hui",
        if done > 1 { "s" } else { "" }
    );
    let pc = state.summary.lock().unwrap().as_ref().and_then(|s| {
        s.searches
            .iter()
            .find(|c| !c.label.to_lowercase().contains("mobile"))
            .map(|c| format!("PC {} / {} pts", c.progress, c.max))
    });
    if let Some(pc) = pc {
        text.push_str(" · ");
        text.push_str(&pc);
    }
    text
}

/// Les points viennent d'être relus : le bandeau déjà affiché dans les fenêtres Bing est mis
/// à jour (il n'est sinon calculé qu'au chargement de la page, avant que la recherche compte).
pub fn update_search_bars<R: Runtime>(app: &AppHandle<R>) {
    let text = serde_json::to_string(&bar_stats(app)).unwrap_or_default();
    let script = format!(
        "(() => {{ const s = document.getElementById(\"rewards-autoplay-stats\"); if (s) s.textContent = {text}; }})();"
    );
    for (label, window) in app.webview_windows() {
        if label.starts_with(SEARCH_LABEL) || label == SITE_LABEL {
            let _ = window.eval(&script);
        }
    }
}

/// Lance une recherche libre dans une fenêtre Bing neuve (la précédente est fermée). Lancée
/// depuis la fenêtre Rewards partie sur Bing, celle-ci ne sert plus à rien : elle est fermée
/// aussi, sauf pendant une session guidée, qui en a besoin.
fn open_free_search<R: Runtime>(app: &AppHandle<R>, from: &str, target: Url) {
    if let Err(err) = open_search_window(app, SearchSource::Direct(target)) {
        log::warn!("Fenêtre de recherche impossible à créer : {err}");
        return;
    }
    if from == SITE_LABEL && GUIDE.lock().unwrap().is_none() {
        if let Some(site) = app.get_webview_window(SITE_LABEL) {
            let _ = site.close();
        }
    }
}

/// Recherche que lancerait [`launch_next_search`] : la suivante de la liste de
/// l'utilisateur, sinon une tendance du jour déjà lue.
pub fn next_free_search<R: Runtime>(app: &AppHandle<R>) -> Option<String> {
    let store = &app.state::<crate::AppState>().store;
    store.next_search().map(|n| n.query).or_else(|| {
        let trends = crate::trends::cached().filter(|_| store.settings().search_trends)?;
        store.next_trend(&trends)
    })
}

/// Attente maximale de la page de résultats avant de rendre compte à l'accès à distance.
const RESULTS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Lance UNE recherche libre, demandée depuis l'accès à distance : l'équivalent d'un clic sur
/// le bandeau « Mes recherches ». L'écart minimal entre deux recherches est exigé.
pub async fn launch_next_search<R: Runtime>(app: &AppHandle<R>) -> Result<(), String> {
    let wait = search_wait();
    if !wait.is_zero() {
        return Err(format!(
            "patientez encore {} s avant la recherche suivante",
            wait.as_secs() + 1
        ));
    }
    let state = app.state::<crate::AppState>();
    let target = if let Some(next) = state.store.next_search() {
        state.store.advance_search(true);
        bing_search_url(&next.query, "QBLH")
    } else {
        if state.store.settings().search_trends && crate::trends::cached().is_none() {
            crate::trends::refresh(&state.http).await;
        }
        let trend = next_free_search(app).ok_or(
            "aucune recherche à proposer : ajoutez-en dans Paramètres › Mes recherches Bing",
        )?;
        state.store.mark_trend(&trend);
        bing_search_url(&trend, "QBLH")
    };
    // Remplace la tâche précédente, comme une recherche libre ouverte sur le PC.
    TASK_NUMBER.fetch_add(1, Ordering::SeqCst);
    *AUTO_CLOSE.lock().unwrap() = false;
    *PENDING_QUERY.lock().unwrap() = None;
    MY_SEARCH_MODE.store(true, Ordering::SeqCst);
    let started = std::time::Instant::now();
    open_free_search(app, SITE_LABEL, target);
    // Répond une fois les résultats affichés : l'écart avant la suivante part de là.
    let shown = || {
        let last = LAST_SEARCH_PAGE.lock().unwrap();
        last.as_ref().is_some_and(|(_, at)| *at > started)
    };
    while !shown() && started.elapsed() < RESULTS_TIMEOUT {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    Ok(())
}

/// Boutons du bandeau « Mes recherches ». Renvoie `true` si la navigation était l'un d'eux.
fn handle_my_search_nav<R: Runtime>(app: &AppHandle<R>, label: &str, url: &Url) -> bool {
    let store = &app.state::<crate::AppState>().store;
    let query = || {
        url.query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.trim().to_string())
            .filter(|q| !q.is_empty() && q.chars().count() <= 200)
    };
    let open = |target: Url| {
        let (app, label) = (app.clone(), label.to_string());
        // Hors du gestionnaire de navigation : y ouvrir une fenêtre bloquerait WebView2.
        tauri::async_runtime::spawn(async move { open_free_search(&app, &label, target) });
    };
    // Recherche associée tirée au hasard dans la page : ouverte dans une fenêtre neuve.
    if url.path() == "/__rewards-autoplay/related-search" {
        if let Some(query) = query() {
            store.count_other_search();
            open(bing_search_url(&query, "QBRE"));
        }
        return true;
    }
    // Tendance du jour de Bing : seules celles lues chez Bing sont acceptées.
    if url.path() == "/__rewards-autoplay/trend-search" {
        if let Some(query) = query().filter(|q| crate::trends::contains(q)) {
            store.mark_trend(&query);
            open(bing_search_url(&query, "QBLH"));
        }
        return true;
    }
    let launched = match url.path() {
        "/__rewards-autoplay/my-search" => true,
        "/__rewards-autoplay/skip-search" => false,
        _ => return false,
    };
    let Some(next) = store.next_search() else {
        return true;
    };
    store.advance_search(launched);
    if launched {
        open(bing_search_url(&next.query, "QBLH"));
        return true;
    }
    let (app, label) = (app.clone(), label.to_string());
    tauri::async_runtime::spawn(async move {
        let Some(window) = app.get_webview_window(&label) else {
            return;
        };
        if let Ok(current) = window.url() {
            show_my_search_bar(&window, &current);
        }
    });
    true
}

/// Fenêtres dont la place est retenue d'une ouverture à l'autre.
const GEOMETRY_REWARDS: &str = "rewards";
const GEOMETRY_SEARCH: &str = "search";

/// Dernière place connue de chaque type de fenêtre, enregistrée à sa fermeture (les
/// déplacements, nombreux pendant un glisser, ne touchent pas au fichier).
static LIVE_GEOMETRY: Mutex<Vec<(&'static str, crate::store::WindowGeometry)>> =
    Mutex::new(Vec::new());

/// Retient la place actuelle d'une fenêtre encore ouverte (agrandie : sa place d'avant,
/// avec le mode agrandi).
fn keep_live_geometry<R: Runtime>(
    window: &tauri::WebviewWindow<R>,
    kind: &'static str,
    fallback: Option<crate::store::WindowGeometry>,
) {
    use crate::store::WindowGeometry;
    if window.is_minimized().unwrap_or(false) {
        return;
    }
    // La fenêtre est interrogée AVANT de prendre le verrou : hors du thread principal, chaque
    // question attend sa réponse. S'il attendait lui-même ce verrou (fenêtre déplacée ou
    // fermée au même moment), l'application se bloquerait pour de bon.
    let normal = if window.is_maximized().unwrap_or(false) {
        None
    } else {
        match (window.outer_position(), window.inner_size()) {
            (Ok(pos), Ok(size)) => Some(WindowGeometry {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
                maximized: false,
            }),
            _ => return,
        }
    };
    let mut live = LIVE_GEOMETRY.lock().unwrap();
    let previous = live.iter().find(|(k, _)| *k == kind).map(|(_, g)| *g);
    let geometry = match normal.or(previous.or(fallback).map(|g| WindowGeometry {
        maximized: true,
        ..g
    })) {
        Some(g) => g,
        None => return,
    };
    live.retain(|(k, _)| *k != kind);
    live.push((kind, geometry));
}

/// Remet la fenêtre à sa dernière taille et position (écran compris), si cet écran est
/// toujours branché, puis retient ses déplacements pour la prochaine ouverture.
fn remember_geometry<R: Runtime>(window: &tauri::WebviewWindow<R>, kind: &'static str) {
    use tauri::{PhysicalPosition, PhysicalSize};
    // La fenêtre précédente peut être encore ouverte (une recherche en remplace une autre) :
    // sa place n'est pas encore enregistrée, on prend celle retenue en mémoire.
    let live_geometry = LIVE_GEOMETRY
        .lock()
        .unwrap()
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, g)| *g);
    let store_geometry = live_geometry.or_else(|| {
        window
            .app_handle()
            .state::<crate::AppState>()
            .store
            .window_geometry(kind)
    });
    let target = store_geometry.filter(|g| {
        window
            .available_monitors()
            .unwrap_or_default()
            .iter()
            .any(|m| {
                let (p, size) = (m.position(), m.size());
                let (x, y) = (g.x + 60, g.y + 20);
                x >= p.x && y >= p.y && x < p.x + size.width as i32 && y < p.y + size.height as i32
            })
    });
    let place = move |window: &tauri::WebviewWindow<R>| {
        if let Some(g) = target {
            // La position d'abord : changer d'écran peut redimensionner la fenêtre (échelle).
            let _ = window.set_position(PhysicalPosition::new(g.x, g.y));
            let _ = window.set_size(PhysicalSize::new(g.width, g.height));
            if g.maximized {
                let _ = window.maximize();
            }
        }
    };
    place(window);
    // Juste après la création, WebView2 peut encore déplacer la fenêtre (une fenêtre ouverte
    // par le site prend la place de celle qui l'ouvre) : ces mouvements ne sont pas retenus,
    // et la place voulue est remise une fois la fenêtre installée.
    let settled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let (window, settled) = (window.clone(), settled.clone());
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            place(&window);
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            settled.store(true, Ordering::SeqCst);
            keep_live_geometry(&window, kind, store_geometry);
        });
    }
    let tracked = window.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Moved(_) | WindowEvent::Resized(_) if settled.load(Ordering::SeqCst) => {
            keep_live_geometry(&tracked, kind, store_geometry);
        }
        WindowEvent::Destroyed => {
            // Copie d'abord : le verrou n'est pas gardé pendant l'écriture du fichier.
            let last = LIVE_GEOMETRY
                .lock()
                .unwrap()
                .iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, g)| *g);
            if let Some(g) = last {
                tracked
                    .app_handle()
                    .state::<crate::AppState>()
                    .store
                    .set_window_geometry(kind, g);
            }
        }
        _ => {}
    });
}

/// Lien vers un réglage d'Edge (`microsoft-edge://?ux=searchbar`…) : WebView2 ne sait pas
/// l'ouvrir, on le confie à Windows, qui le passe à Edge comme depuis le site officiel.
/// Seul ce protocole est accepté. Renvoie `true` si le lien a été pris en charge.
fn launch_edge_link<R: Runtime>(app: &AppHandle<R>, url: &Url) -> bool {
    if url.scheme() != "microsoft-edge" {
        return false;
    }
    use tauri_plugin_opener::OpenerExt;
    if let Err(err) = app.opener().open_url(url.as_str(), None::<&str>) {
        log::warn!("Ouverture du lien Edge impossible : {err}");
    }
    let _ = app.emit("rewards-site-navigated", url.as_str());
    true
}

/// Origine d'une fenêtre de recherche : demandée par le site (`window.open`), ou ouverte par
/// l'application sur le lien d'une tâche quand le site ne l'a pas fait.
enum SearchSource {
    Popup(tauri::webview::NewWindowFeatures),
    Direct(Url),
}

/// Titre que prend un instant la page Rewards juste après le clic automatique.
const CLICK_MARKER: &str = "__rewards-autoplay-clicked__";
/// Après le clic, délai laissé au site pour ouvrir sa fenêtre avant que l'application ouvre
/// elle-même le lien de la tâche.
const POPUP_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
/// Lien de la dernière tâche cliquée automatiquement, et nombre de fenêtres ouvertes par le
/// site au moment où le clic a été préparé.
static LAST_CLICK_TARGET: Mutex<Option<(String, usize)>> = Mutex::new(None);
/// Nombre de fenêtres ouvertes à la demande du site. On compare des compteurs plutôt que des
/// heures : le signal du clic peut arriver après la fenêtre qu'il a provoquée.
static POPUPS: AtomicUsize = AtomicUsize::new(0);

/// Le clic automatique a eu lieu : si le site n'ouvre pas de fenêtre (WebView2 peut bloquer
/// une fenêtre demandée après un clic simulé), l'application ouvre le lien de la tâche. Le
/// clic a déjà été enregistré par le site pour les points.
fn after_auto_click<R: Runtime>(app: &AppHandle<R>) {
    let Some((target, popups_before)) = LAST_CLICK_TARGET.lock().unwrap().take() else {
        return;
    };
    let Ok(url) = Url::parse(&target) else {
        return;
    };
    // Lien vers une autre page Rewards : il s'ouvre dans la même fenêtre, rien à faire.
    if url.host_str() == Some("rewards.bing.com") {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(POPUP_GRACE).await;
        let opened = POPUPS.load(Ordering::SeqCst) > popups_before;
        if opened || launch_edge_link(&app, &url) || url.scheme() != "https" {
            return;
        }
        log::info!("Le site n'a pas ouvert la tâche : ouverture directe de {url}");
        let _ = app.emit("rewards-site-navigated", url.as_str());
        if let Err(err) = open_search_window(&app, SearchSource::Direct(url)) {
            log::warn!("Fenêtre de recherche impossible à créer : {err}");
        }
    });
}

/// Dans les fenêtres de recherche, un lien prévu pour un nouvel onglet (`target="_blank"`,
/// comme les résultats Bing) s'ouvre dans la même fenêtre : l'ouverture d'un onglet est
/// empêchée et la page suit le lien. Les scripts de la page voient toujours le clic.
const SAME_WINDOW_SCRIPT: &str = r#"(() => {
  if (window.__rewardsAutoplaySameWindow) return;
  window.__rewardsAutoplaySameWindow = true;
  const retarget = (e) => {
    if (e.button > 1 || e.ctrlKey || e.shiftKey || e.metaKey) return;
    const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
    if (!a || !/^https?:/i.test(a.href)) return;
    const target = (a.getAttribute("target") || "").toLowerCase();
    if (!target || target === "_self") return;
    e.preventDefault();
    const href = a.href;
    // Après les scripts de la page, qui peuvent encore réécrire le lien (suivi des clics).
    setTimeout(() => { location.href = a.href || href; }, 0);
  };
  document.addEventListener("click", retarget, true);
  document.addEventListener("auxclick", retarget, true);
})();"#;

/// Fenêtre de recherche demandée par le site (recherche Bing, quiz…). L'application la crée
/// elle-même, dans la même session WebView2, pour pouvoir y remplir le champ de recherche.
/// Une seule à la fois : la précédente est fermée, pour ne pas les accumuler.
fn open_search_window<R: Runtime>(
    app: &AppHandle<R>,
    source: SearchSource,
) -> tauri::Result<tauri::WebviewWindow<R>> {
    let mut previous = Vec::new();
    for (label, window) in app.webview_windows() {
        if label.starts_with(SEARCH_LABEL) {
            // La nouvelle fenêtre prend la place exacte de celle qu'elle remplace.
            keep_live_geometry(&window, GEOMETRY_SEARCH, None);
            previous.push(window);
        }
    }
    let label = format!(
        "{SEARCH_LABEL}-{}",
        SEARCH_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let handle = app.clone();
    let start = match &source {
        SearchSource::Popup(_) => Url::parse("about:blank").unwrap(),
        SearchSource::Direct(url) => url.clone(),
    };
    let nav_handle = app.clone();
    let nav_label = label.clone();
    let popup_label = label.clone();
    let mut builder = WebviewWindowBuilder::new(app, label, WebviewUrl::External(start))
        .title("Recherche Bing")
        .inner_size(1100.0, 820.0);
    // Ouverte par l'application : cachée le temps d'être mise à sa place.
    let direct = matches!(source, SearchSource::Direct(_));
    builder = match source {
        SearchSource::Popup(features) => builder.window_features(features),
        SearchSource::Direct(_) => builder.center().visible(false),
    };
    builder
        .on_navigation(move |url| !handle_my_search_nav(&nav_handle, &nav_label, url))
        .on_document_title_changed(|window, title| {
            let _ = window.set_title(&title);
            crate::remote::note_windows();
        })
        .on_new_window({
            let handle = app.clone();
            let label = popup_label;
            move |url, _| {
                log::info!("Nouvelle fenêtre demandée par la page de recherche : {url}");
                // Les liens des résultats Bing s'ouvrent dans un nouvel onglet, que WebView2
                // bloque en silence : ils s'ouvrent dans cette même fenêtre.
                if url.scheme() == "https" || url.scheme() == "http" {
                    let (handle, label) = (handle.clone(), label.clone());
                    tauri::async_runtime::spawn(async move {
                        if let Some(window) = handle.get_webview_window(&label) {
                            let _ = window.navigate(url);
                        }
                    });
                } else {
                    launch_edge_link(&handle, &url);
                }
                NewWindowResponse::Deny
            }
        })
        .on_page_load(move |window, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            let _ = handle.emit("rewards-site-navigated", payload.url().as_str());
            let _ = window.eval(SAME_WINDOW_SCRIPT);
            note_search_page(&handle, payload.url());
            fill_pending_query(&window, payload.url());
            maybe_close_after_search(&handle, payload.url());
            show_my_search_bar(&window, payload.url());
        })
        .build()
        .inspect(|window| {
            remember_geometry(window, GEOMETRY_SEARCH);
            // Les anciennes fenêtres sont fermées une fois la nouvelle créée, hors du
            // gestionnaire en cours : en fermer une pendant que WebView2 traite une demande
            // de nouvelle fenêtre peut bloquer l'application.
            tauri::async_runtime::spawn(async move {
                for window in previous {
                    let _ = window.close();
                }
            });
            if direct {
                let _ = window.show();
                let _ = window.set_focus();
            }
        })
}

/// Une fenêtre Rewards, de recherche ou de connexion est ouverte : l'utilisateur est
/// probablement en train de s'en servir.
pub fn task_window_open<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.webview_windows().keys().any(|label| {
        label.starts_with(SEARCH_LABEL) || label == SITE_LABEL || label.contains("login")
    })
}

/// Fermeture de la fenêtre Rewards par l'application elle-même (tâche suivante).
static REOPENING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Ferme la fenêtre Rewards et les fenêtres de recherche avant d'ouvrir la tâche suivante
/// dans une fenêtre neuve : la première tâche d'une session marche toujours, les suivantes
/// partent donc du même état. Attend que la fenêtre soit détruite (une seconde au plus).
pub async fn close_site_for_next_task<R: Runtime>(app: &AppHandle<R>) {
    for (label, window) in app.webview_windows() {
        if label.starts_with(SEARCH_LABEL) {
            let _ = window.close();
        }
    }
    let Some(window) = app.get_webview_window(SITE_LABEL) else {
        return;
    };
    REOPENING.store(true, Ordering::SeqCst);
    let _ = window.destroy();
    for _ in 0..20 {
        if app.get_webview_window(SITE_LABEL).is_none() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    REOPENING.store(false, Ordering::SeqCst);
}

/// Ouvre une page du site Rewards dans une fenêtre de l'application, connectée au compte.
///
/// C'est le site qui valide une activité au moment du clic (le lien de destination seul ne
/// rapporte rien, il porte souvent `rnoreward=1`). Avec `click`, l'application clique
/// elle-même sur la tâche qui a ce lien une fois la page chargée ; sinon l'utilisateur clique
/// dans la fenêtre. Avec `query`, cette recherche est faite dans la page Bing ouverte
/// ensuite. Chaque page chargée et la fermeture de la fenêtre sont signalées à
/// l'interface, qui actualise les données.
pub fn open_site<R: Runtime>(
    app: &AppHandle<R>,
    url: Url,
    click: Option<String>,
    click_title: Option<String>,
    query: Option<String>,
    guide: Option<GuideStep>,
    auto_close: bool,
) -> tauri::Result<()> {
    TASK_NUMBER.fetch_add(1, Ordering::SeqCst);
    // Le bandeau « Mes recherches » ne sert qu'aux recherches libres : Bing ouvert
    // directement, ou l'activité « Rechercher pour gagner ». Toute autre tâche le retire.
    let free_search = is_bing(&url) || click_title.as_deref().is_some_and(is_search_to_earn);
    MY_SEARCH_MODE.store(free_search, Ordering::SeqCst);
    // Les recherches libres s'enchaînent : elles ne se ferment pas après la première.
    *AUTO_CLOSE.lock().unwrap() = auto_close && !free_search;
    // Une tâche ouverte hors session guidée met fin à la session.
    *GUIDE.lock().unwrap() = guide;
    *PENDING_CLICK.lock().unwrap() = click.map(|url| (url, click_title));
    *PENDING_QUERY.lock().unwrap() = query.filter(|q| !q.trim().is_empty());
    if let Some(window) = app.get_webview_window(SITE_LABEL) {
        window.navigate(url)?;
        window.unminimize()?;
        window.show()?;
        return window.set_focus();
    }
    let handle = app.clone();
    let window = WebviewWindowBuilder::new(app, SITE_LABEL, WebviewUrl::External(url))
        .title("Microsoft Rewards")
        .inner_size(1100.0, 820.0)
        .center()
        // Signal du clic automatique (voir CLICK_SCRIPT).
        .on_document_title_changed(|window, title| {
            if title == CLICK_MARKER {
                after_auto_click(window.app_handle());
            }
        })
        // Boutons du bandeau de la session guidée.
        .on_navigation({
            let handle = app.clone();
            move |url| {
                if launch_edge_link(&handle, url) || handle_my_search_nav(&handle, SITE_LABEL, url)
                {
                    return false;
                }
                let Some(action) = url.path().strip_prefix(GUIDE_PATH) else {
                    return true;
                };
                match action {
                    "next" => {
                        let _ = handle.emit("guided-next", ());
                    }
                    "finish" => {
                        // Hors du gestionnaire : y fermer la fenêtre bloquerait WebView2.
                        let handle = handle.clone();
                        tauri::async_runtime::spawn(async move {
                            finish_guide(&handle);
                            let _ = handle.emit("guided-end", ());
                        });
                    }
                    _ => {
                        stop_guide(&handle);
                        let _ = handle.emit("guided-end", ());
                    }
                }
                false
            }
        })
        // Le site ouvre la recherche Bing, le quiz… dans une nouvelle fenêtre après avoir
        // validé le clic. Sans ce gestionnaire, WebView2 bloque ces fenêtres en silence.
        .on_new_window({
            let handle = app.clone();
            move |url, features| {
                if url.scheme() != "https" {
                    launch_edge_link(&handle, &url);
                    return NewWindowResponse::Deny;
                }
                let _ = handle.emit("rewards-site-navigated", url.as_str());
                POPUPS.fetch_add(1, Ordering::SeqCst);
                match open_search_window(&handle, SearchSource::Popup(features)) {
                    Ok(window) => NewWindowResponse::Create { window },
                    Err(err) => {
                        log::warn!("Fenêtre de recherche impossible à créer : {err}");
                        NewWindowResponse::Allow
                    }
                }
            }
        })
        .on_page_load(move |window, payload| {
            if payload.event() != PageLoadEvent::Finished {
                return;
            }
            let _ = handle.emit("rewards-site-navigated", payload.url().as_str());
            if payload.url().host_str() == Some("rewards.bing.com") {
                if let Some((target, title)) = PENDING_CLICK.lock().unwrap().take() {
                    *LAST_CLICK_TARGET.lock().unwrap() =
                        Some((target.clone(), POPUPS.load(Ordering::SeqCst)));
                    let target = serde_json::to_string(&target).unwrap_or_default();
                    let title = serde_json::to_string(&title).unwrap_or_default();
                    let script = CLICK_SCRIPT
                        .replace("__TARGET__", &target)
                        .replace("__TITLE__", &title);
                    let _ = window.eval(script);
                }
            }
            if payload.url().host_str() == Some("rewards.bing.com") {
                if let Some(step) = GUIDE.lock().unwrap().clone() {
                    let step = serde_json::to_string(&step).unwrap_or_default();
                    let _ = window.eval(GUIDE_SCRIPT.replace("__STEP__", &step));
                }
            }
            note_search_page(window.app_handle(), payload.url());
            // Certains liens s'ouvrent dans la même fenêtre plutôt que dans une nouvelle.
            fill_pending_query(&window, payload.url());
            maybe_close_after_search(window.app_handle(), payload.url());
            show_my_search_bar(&window, payload.url());
        })
        .build()?;
    remember_geometry(&window, GEOMETRY_REWARDS);
    crate::remote::note_windows();
    let handle = app.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::Destroyed = event {
            // Fenêtre fermée par l'application pour passer à la tâche suivante : la session
            // guidée continue.
            if REOPENING.swap(false, Ordering::SeqCst) {
                return;
            }
            // Fermer la fenêtre Rewards arrête la session guidée.
            if GUIDE.lock().unwrap().take().is_some() {
                let _ = handle.emit("guided-end", ());
            }
            let _ = handle.emit("rewards-site-closed", ());
        }
    });
    Ok(())
}
