// Interface web de Rewards Autoplay. Les textes reçus passent par textContent, jamais innerHTML.
const $ = (id) => document.getElementById(id);
const number = new Intl.NumberFormat("fr-FR");
const clock = new Intl.DateTimeFormat("fr-FR", { hour: "2-digit", minute: "2-digit" });
const dayAndClock = new Intl.DateTimeFormat("fr-FR", { day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" });
const shortDay = new Intl.DateTimeFormat("fr-FR", { day: "numeric", month: "short" });

function h(tag, props = {}, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") el.className = value;
    else if (key.startsWith("on")) el.addEventListener(key.slice(2), value);
    else el.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) if (child !== null && child !== undefined && child !== false) el.append(child);
  return el;
}

let toastTimer;
function toast(text) {
  $("toast").textContent = text;
  $("toast").hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { $("toast").hidden = true; }, 5000);
}

async function api(method, path, body) {
  let res;
  try {
    res = await fetch(path, {
      method,
      headers: { "X-Rewards-Autoplay": "1", ...(body ? { "Content-Type": "application/json" } : {}) },
      body: body && JSON.stringify(body),
    });
  } catch {
    throw new Error("Serveur injoignable.");
  }
  const data = await res.json().catch(() => ({}));
  if (res.ok) return data;
  if (data.code === "login_required" && me) showGate("login");
  throw new Error(data.error ?? `Erreur ${res.status}`);
}
/** Lance une action de bouton ; l'erreur éventuelle est affichée. */
const run = (action) => async (event) => {
  const button = event?.currentTarget;
  if (button) button.disabled = true;
  try { await action(event); } catch (err) { toast(err.message); } finally { if (button) button.disabled = false; renderStatus(); }
};

// ---------- Connexion ----------
let me = null;
let gate = null;
const inviteToken = () => /^#(invite|reset)=([\w-]+)$/.exec(location.hash);

const GATES = {
  setup: ["Première installation", "Créez le compte administrateur. Le code est affiché dans les journaux du conteneur (Portainer › Logs).", "Créer le compte", "/api/setup"],
  login: ["Rewards Autoplay", "Connectez-vous pour suivre votre PC à distance.", "Se connecter", "/api/login"],
  invite: ["Bienvenue", "Choisissez votre nom et votre mot de passe (10 caractères au moins).", "Créer mon compte", "/api/join"],
  reset: ["Nouveau mot de passe", "Choisissez votre nouveau mot de passe (10 caractères au moins).", "Enregistrer", "/api/join"],
};

function showGate(kind) {
  me = null;
  gate = kind;
  last = {};
  clearTimeout(pollTimer);
  const [title, text, submit] = GATES[kind];
  $("gate-title").textContent = title;
  $("gate-text").textContent = text;
  $("gate-submit").textContent = submit;
  $("gate-code-row").hidden = kind !== "setup";
  $("gate-name-row").hidden = kind === "reset";
  $("gate-password").autocomplete = kind === "login" ? "current-password" : "new-password";
  $("gate-password").value = "";
  $("gate-error").hidden = true;
  $("gate").hidden = false;
  $("app").hidden = true;
}

$("gate-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  $("gate-submit").disabled = true;
  $("gate-error").hidden = true;
  try {
    await api("POST", GATES[gate][3], {
      name: $("gate-name").value, password: $("gate-password").value, code: $("gate-code").value, token: inviteToken()?.[2],
    });
    history.replaceState(null, "", "/");
    await start();
  } catch (err) {
    $("gate-error").textContent = err.message;
    $("gate-error").hidden = false;
  } finally {
    $("gate-submit").disabled = false;
  }
});

// ---------- État du PC ----------
let last = {};
let pollTimer;
let polling = false;
/** Actualisation demandée : état affiché à ce moment-là, et fin de l'attente. */
let pending = null;

async function poll() {
  clearTimeout(pollTimer);
  if (!me || polling) return;
  polling = true;
  try {
    const user = me.user;
    const data = await api("GET", `/api/state?since=${last.received ?? 0}`);
    if (me?.user !== user) return;
    const changed = "state" in data || !data.received;
    last = { ...data, state: data.state ?? (data.received ? last.state : null), offline: false };
    if (pending && (data.received !== pending.received || Date.now() > pending.until)) {
      if (data.received === pending.received) toast("Le PC n'a pas encore répondu.");
      pending = null;
    }
    if (changed) renderState();
  } catch (err) {
    last.offline = err.message;
  } finally {
    polling = false;
    if (me) {
      renderStatus();
      clearTimeout(pollTimer);
      if (!document.hidden) pollTimer = setTimeout(poll, pending ? 1500 : 5000);
    }
  }
}
document.addEventListener("visibilitychange", () => { if (!document.hidden) poll(); });

const when = (ms) => (new Date(ms).toDateString() === new Date().toDateString() ? `à ${clock.format(ms)}` : `le ${dayAndClock.format(ms)}`);

function renderStatus() {
  const { device, state } = last;
  const online = Boolean(device?.online) && !last.offline;
  $("pc-status").classList.toggle("on", online);
  const fetched = state?.summary?.fetchedAt;
  $("pc-status").textContent = last.offline ? last.offline
    : device === undefined ? "Chargement…"
      : !device ? "Aucun PC associé"
        : `${device.name} · ${online ? "connecté" : `hors ligne, vu ${when(device.seen)}`}${fetched ? ` · points lus ${when(new Date(fetched))}` : ""}`;
  $("refresh").disabled = !online || Boolean(pending);
  $("refresh").textContent = pending ? "Actualisation…" : "↻ Actualiser";
  $("device").replaceChildren(h("p", {}, device ? `« ${device.name} », associé ${when(device.paired)}.` : "Aucun PC n'est associé à votre compte."));
  $("pair").textContent = device ? "Associer un autre PC" : "Associer mon PC";
  $("unpair").hidden = !device;
  if (device && device.paired > pairingSince) $("pairing").hidden = true;
}

const item = ({ title, description, points, complete, locked, note }) =>
  h("li", { class: complete ? "done" : locked ? "locked" : "" },
    h("span", { class: "mark", role: "img", "aria-label": complete ? "Fait" : locked ? "Verrouillé" : "À faire" }, complete ? "✓" : locked ? "🔒" : "○"),
    h("div", {}, h("div", { class: "title" }, title), description || note ? h("div", { class: "muted small" }, [description, note].filter(Boolean).join(" · ")) : null),
    h("span", { class: "pts" }, points ? `+${number.format(points)}` : ""));
const fill = (id, rows, empty) => $(id).replaceChildren(...(rows.length ? rows : [h("li", { class: "empty" }, empty)]));
const todoFirst = (list) => [...list].sort((a, b) => (a.complete ? 2 : a.locked ? 1 : 0) - (b.complete ? 2 : b.locked ? 1 : 0) || b.points - a.points);
const gauge = (label, value, max, unit = "pts") => [
  h("div", { class: "row" }, h("span", {}, label), h("b", {}, `${number.format(value)} / ${number.format(max)} ${unit}`)),
  h("progress", { max: Math.max(max, 1), value: Math.min(value, max), "aria-label": label })];

const XBOX = [
  ["pc", "xboxPc", "Jouer à un jeu PC"], ["jewel", "xboxMobile", "Jouer à Jewel"], ["mobileApp", "xboxMobile", "Ouvrir l'application Xbox"],
  ["console", "xboxConsole", "Jouer sur la console"], ["gamePass", "gamePass", "Jouer à un jeu Game Pass"],
];

function renderState() {
  const state = last.state;
  const summary = state?.summary;
  $("points").textContent = summary ? number.format(summary.availablePoints) : "—";
  const level = summary?.levelStatus;
  $("level").textContent = [level?.name ?? summary?.level, level ? `${number.format(level.monthPoints)} pts ce mois-ci` : null].filter(Boolean).join(" · ");
  const notices = [
    state?.error ? `Dernière lecture ratée sur le PC : ${state.error}` : null,
    summary?.claimablePoints > 0 ? `${number.format(summary.claimablePoints)} points à réclamer sur le site Rewards.` : null,
    summary?.warnings?.length ? `Lecture incomplète du site : ${summary.warnings.join(", ")}.` : null].filter(Boolean);
  $("notice").hidden = !notices.length;
  $("notice").textContent = notices.join(" ");
  $("today-body").hidden = !summary;
  $("today-empty").hidden = Boolean(summary);
  $("today-empty").textContent = !last.device ? "Associez votre PC dans l'onglet Compte pour voir vos points."
    : state ? "Connectez-vous à Microsoft Rewards dans l'application, sur votre PC." : "En attente des premières données de votre PC…";
  renderXbox(state);
  renderQuests(summary);
  renderHistory(state?.history ?? []);
  if (!summary) return;

  $("searches").replaceChildren(...(summary.searches.length ? summary.searches.flatMap((c) => gauge(c.label, c.progress, c.max)) : [h("p", { class: "muted" }, "Aucun compteur renvoyé par Microsoft.")]));
  const goal = state.goal;
  $("goal-panel").hidden = !goal;
  if (goal) $("goal").replaceChildren(...gauge(goal.title, Math.min(summary.availablePoints, goal.price), goal.price));
  fill("daily", todoFirst(summary.dailySet).map(item), "Pas d'activités du jour pour le moment.");
  const explore = summary.more.filter((a) => /exploreonbing/i.test(a.id));
  $("explore-panel").hidden = !explore.length;
  fill("explore", todoFirst(explore).map(item), "");
  fill("more", todoFirst(summary.more.filter((a) => !explore.includes(a))).map(item), "Aucune activité pour le moment.");
  const streaks = summary.streaks?.streaks ?? [];
  $("streaks-panel").hidden = !streaks.length;
  $("streaks").replaceChildren(...streaks.flatMap((s) => [
    ...gauge(s.title, s.completedDays, s.totalDays, "jours"),
    h("p", { class: s.todayDone ? "small muted" : "small warn" }, s.todayDone ? `✓ ${s.todayLabel}` : `À faire : ${s.todayLabel}`)]));
}

function renderXbox(state) {
  const xbox = state?.xbox;
  $("xbox-panel").hidden = !xbox;
  if (!xbox) return;
  fill("xbox", XBOX.filter(([, device]) => state.devices?.[device]).map(([key, , title]) => item({ title, complete: xbox.today[key] })), "Aucun appareil Xbox choisi dans l'application.");
  $("xbox-week").textContent = `Cette semaine : ${xbox.pcDays}/5 jours sur PC${state.devices?.xboxConsole ? `, ${xbox.consoleDays}/5 sur console` : ""}.`;
}

function renderQuests(summary) {
  const cards = [...(summary?.punchCards ?? [])].sort((a, b) => a.complete - b.complete);
  const opened = new Set([...document.querySelectorAll("#quests details[open]")].map((d) => d.dataset.id));
  $("quests").replaceChildren(...(cards.length ? cards.map((card) => h("details", { class: "quest", "data-id": card.id, open: opened.has(card.id) },
    h("summary", { class: card.complete ? "done" : "" }, h("span", { class: "title" }, `${card.complete ? "✓ " : ""}${card.title}`),
      h("div", { class: "muted small" }, [card.total ? `${card.done}/${card.total} tâches` : null, card.points ? `${number.format(card.points)} pts` : null,
        card.expiresAt ? `jusqu'au ${shortDay.format(new Date(card.expiresAt))}` : null].filter(Boolean).join(" · "))),
    h("ul", { class: "list" }, card.steps.map(item)))) : [h("p", { class: "muted" }, "Aucune quête en cours.")]));
}

const noon = (iso) => new Date(`${iso}T12:00:00`);
function renderHistory(history) {
  const gains = history.slice(1).map((d, i) => ({ date: d.date, gain: Math.max(0, d.balance - history[i].balance) }));
  const now = new Date();
  const today = gains.find((d) => noon(d.date).toDateString() === now.toDateString());
  const week = gains.filter((d) => now - noon(d.date) < 7 * 86400e3);
  const sum = (list) => list.reduce((total, d) => total + d.gain, 0);
  const month = gains.slice(-30);
  const tile = (value, label) => h("div", {}, h("b", {}, value), h("span", {}, label));
  $("tiles").replaceChildren(
    tile(today ? `+${number.format(today.gain)}` : "—", "aujourd'hui"),
    tile(week.length ? `+${number.format(sum(week))}` : "—", "sur 7 jours"),
    tile(month.length ? number.format(Math.round(sum(month) / month.length)) : "—", "par jour (30 j)"));
  if (!month.length) return $("chart").replaceChildren(h("p", { class: "muted" }, "L'historique se remplit jour après jour."));
  const max = Math.max(10, ...month.map((d) => d.gain));
  const width = 360 / month.length;
  const svg = (tag, attrs, text) => {
    const el = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [key, value] of Object.entries(attrs)) el.setAttribute(key, value);
    if (text) el.textContent = text;
    return el;
  };
  const chart = svg("svg", { viewBox: "0 0 360 170", role: "img", "aria-label": `Points gagnés par jour, maximum ${max}` });
  chart.append(svg("text", { x: 0, y: 12 }, `${number.format(max)} pts max`), svg("line", { x1: 0, x2: 360, y1: 148, y2: 148 }));
  month.forEach((d, i) => {
    const height = (d.gain / max) * 124;
    const bar = svg("rect", { x: i * width + width * 0.15, y: 148 - height, width: Math.min(width * 0.7, 24), height, rx: 2 });
    bar.append(svg("title", {}, `${shortDay.format(noon(d.date))} : +${d.gain} pts`));
    chart.append(bar);
  });
  chart.append(svg("text", { x: 0, y: 165 }, shortDay.format(noon(month[0].date))), svg("text", { x: 360, y: 165, "text-anchor": "end" }, shortDay.format(noon(month.at(-1).date))));
  $("chart").replaceChildren(chart);
}

$("refresh").addEventListener("click", run(async () => {
  await api("POST", "/api/command", { type: "refresh" });
  pending = { received: last.received, until: Date.now() + 90_000 };
  poll();
}));

// ---------- Compte ----------
let pairingSince = Infinity;
$("pair").addEventListener("click", run(async () => {
  const { code, expires } = await api("POST", "/api/pairing", {});
  pairingSince = expires - 10 * 60_000;
  $("pairing-url").textContent = location.origin;
  $("pairing-code").textContent = code;
  $("pairing").hidden = false;
}));
$("unpair").addEventListener("click", run(async () => {
  if (!confirm("Dissocier ce PC ? Ses données seront effacées du serveur.")) return;
  await api("DELETE", "/api/device");
  last = {};
  await poll();
}));

async function loadUsers() {
  const { users } = await api("GET", "/api/users");
  $("users").replaceChildren(...users.map((u) => h("li", {},
    h("span", { class: "mark" }, u.online ? "●" : "○"),
    h("div", {}, h("div", { class: "title" }, u.name, u.admin ? " (administrateur)" : ""), h("div", { class: "muted small" }, u.device ? `${u.device} · ${u.online ? "connecté" : "hors ligne"}` : "Aucun PC associé")),
    u.name === me.user ? null : h("div", { class: "btnrow" },
      h("button", { class: "btn", type: "button", onclick: run(() => makeLink(u)) }, "Mot de passe"),
      h("button", { class: "btn danger", type: "button", onclick: run(async () => {
        if (!confirm(`Supprimer le compte de ${u.name} et ses données ?`)) return;
        await api("DELETE", `/api/users?id=${encodeURIComponent(u.id)}`);
        await loadUsers();
      }) }, "Supprimer")))));
}
async function makeLink(user) {
  const { token } = await api("POST", "/api/invites", user ? { user: user.id } : {});
  $("link").value = `${location.origin}/#${user ? "reset" : "invite"}=${token}`;
  $("link-text").textContent = `${user ? `Lien pour que ${user.name} choisisse un nouveau mot de passe` : "Lien d'invitation pour une personne"}, valable 7 jours, à usage unique :`;
  $("link-box").hidden = false;
}
$("invite").addEventListener("click", run(() => makeLink(null)));
$("copy").addEventListener("click", run(async () => {
  $("link").select();
  await navigator.clipboard.writeText($("link").value);
  toast("Lien copié.");
}));
$("password-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  try {
    await api("POST", "/api/password", { current: $("password-current").value, password: $("password-new").value });
    event.target.reset();
    toast("Mot de passe changé. Vos autres appareils sont déconnectés.");
  } catch (err) {
    toast(err.message);
  }
});
$("logout").addEventListener("click", run(async () => { await api("POST", "/api/logout", {}); showGate("login"); }));

for (const tab of document.querySelectorAll(".tabs button")) {
  tab.addEventListener("click", () => {
    for (const other of document.querySelectorAll(".tabs button")) {
      if (other === tab) other.setAttribute("aria-current", "page"); else other.removeAttribute("aria-current");
      $(`view-${other.dataset.view}`).hidden = other !== tab;
    }
    scrollTo(0, 0);
    if (tab.dataset.view === "account" && me.admin) loadUsers().catch((err) => toast(err.message));
  });
}

// ---------- Démarrage ----------
async function start() {
  const link = inviteToken();
  if (link) return showGate(link[1]);
  const info = await api("GET", "/api/me");
  if (!info.user) return showGate(info.setup ? "setup" : "login");
  me = info;
  last = {};
  pending = null;
  $("who").textContent = me.user;
  $("users-panel").hidden = !me.admin;
  $("link-box").hidden = true;
  $("pairing").hidden = true;
  $("gate").hidden = true;
  $("app").hidden = false;
  document.querySelector('.tabs [data-view="today"]').click();
  renderState();
  await poll();
}
window.addEventListener("hashchange", () => start().catch((err) => toast(err.message)));
start().catch((err) => { showGate("login"); $("gate-error").textContent = err.message; $("gate-error").hidden = false; });
