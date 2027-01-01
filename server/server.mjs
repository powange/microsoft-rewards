// Accès à distance de Rewards Autoplay : relais entre l'application Windows et le navigateur.
//
// L'application se connecte elle-même au serveur (aucun port à ouvrir sur le PC) : elle
// envoie son état et attend les ordres (« long polling »). Chaque utilisateur a son compte et
// son PC ; rien n'est partagé entre eux. Aucun mot de passe, cookie ni jeton Microsoft ne
// passe par ici.
import http from "node:http";
import { readFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { createHash, randomBytes, randomUUID, scrypt as scryptCb, timingSafeEqual } from "node:crypto";
import { promisify } from "node:util";
import { DatabaseSync } from "node:sqlite";
import { pathToFileURL } from "node:url";

const scrypt = promisify(scryptCb);
const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const SESSION_AGE = 30 * DAY;
const INVITE_AGE = 7 * DAY;
const PAIRING_AGE = 10 * MINUTE;
/** Un PC silencieux depuis plus longtemps est considéré hors ligne (il interroge toutes les 25 s). */
const ONLINE_AGE = 45_000;
/** Un ordre pas retiré à temps est abandonné : il ne doit pas partir des heures plus tard. */
const COMMAND_AGE = 30_000;
const MAX_WAIT = 25;
const MAX_BODY = 1_000_000;
/** Seuls ordres acceptés par le serveur. */
const XBOX_ACTIVITIES = ["pc", "jewel", "console", "gamePass", "mobileApp"];
/** Chaque ordre avec ses paramètres vérifiés (`null` : refusé). */
const COMMANDS = {
  refresh: () => ({}),
  // Lance une seule recherche : la suivante de la liste de l'utilisateur.
  search: () => ({}),
  task: ({ key }) => (typeof key === "string" && key.length > 2 && key.length <= 500 ? { key } : null),
  // Ferme une fenêtre de tâche du PC, ou toutes sans `window`.
  close: ({ window }) => (window === undefined ? {} : typeof window === "string" && /^[\w-]{1,60}$/.test(window) ? { window } : null),
  xbox: ({ activity, done }) => (XBOX_ACTIVITIES.includes(activity) && typeof done === "boolean" ? { activity, done } : null),
};

const sha = (text) => createHash("sha256").update(text).digest("hex");
const secret = (bytes = 32) => randomBytes(bytes).toString("base64url");
/** Code lisible à recopier, sans caractères ambigus (0/O, 1/I…) : 32 symboles, 50 bits. */
const readableCode = () => {
  const alphabet = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  const text = [...randomBytes(10)].map((b) => alphabet[b % 32]).join("");
  return `${text.slice(0, 5)}-${text.slice(5)}`;
};
const cleanCode = (text) => String(text ?? "").toUpperCase().replace(/[^A-Z0-9]/g, "");

const SCRYPT = { N: 32768, r: 8, p: 1, maxmem: 64 * 1024 * 1024 };
async function hashPassword(password) {
  const salt = randomBytes(16);
  const key = await scrypt(password, salt, 32, SCRYPT);
  return `${salt.toString("base64")}:${key.toString("base64")}`;
}
async function checkPassword(password, stored) {
  const [salt, key] = stored.split(":").map((p) => Buffer.from(p, "base64"));
  return timingSafeEqual(await scrypt(password, salt, 32, SCRYPT), key);
}

class HttpError extends Error {
  constructor(status, message, code) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

function openDatabase(path) {
  const db = new DatabaseSync(path);
  db.exec(`
    PRAGMA journal_mode = WAL;
    PRAGMA foreign_keys = ON;
    CREATE TABLE IF NOT EXISTS users (id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE COLLATE NOCASE,
      admin INTEGER NOT NULL DEFAULT 0, password TEXT NOT NULL, created INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS sessions (hash TEXT PRIMARY KEY,
      user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE, expires INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS invites (hash TEXT PRIMARY KEY,
      user_id TEXT REFERENCES users(id) ON DELETE CASCADE, expires INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS pairings (hash TEXT PRIMARY KEY,
      user_id TEXT NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE, expires INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS devices (user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
      hash TEXT NOT NULL UNIQUE, name TEXT NOT NULL, paired INTEGER NOT NULL, seen INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS states (user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
      received INTEGER NOT NULL, json TEXT NOT NULL);
  `);
  return db;
}

/** Version du serveur, suivie du commit de l'image (absent hors de l'image publiée). */
const VERSION = [JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8")).version,
  process.env.COMMIT ? `(${process.env.COMMIT.slice(0, 7)})` : ""].filter(Boolean).join(" ");

const PUBLIC = new URL("./public/", import.meta.url);
const FILES = Object.fromEntries([
  ["/", "index.html", "text/html; charset=utf-8"],
  ["/app.js", "app.js", "text/javascript; charset=utf-8"],
  ["/styles.css", "styles.css", "text/css; charset=utf-8"],
  ["/manifest.webmanifest", "manifest.webmanifest", "application/manifest+json"],
  ["/icon.png", "icon.png", "image/png"],
].map(([url, file, type]) => {
  let body = readFileSync(new URL(file, PUBLIC));
  // Un intermédiaire (Cloudflare, proxy) peut garder scripts et styles des heures malgré
  // « no-cache » : leur adresse change avec leur contenu, la page demande donc les bons.
  if (url === "/") {
    body = Buffer.from(body.toString("utf8").replace(/(src|href)="\/([\w.-]+\.(?:js|css))"/g, (_, attribute, name) =>
      `${attribute}="/${name}?v=${sha(readFileSync(new URL(name, PUBLIC))).slice(0, 12)}"`));
  }
  return [url, { body, type, etag: `"${sha(body).slice(0, 20)}"` }];
}));

const SECURITY_HEADERS = {
  "Content-Security-Policy": "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' https:; connect-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
  "X-Content-Type-Options": "nosniff",
  "Referrer-Policy": "no-referrer",
  "Strict-Transport-Security": "max-age=31536000",
};

/**
 * `insecure` : cookie utilisable en HTTP, pour les essais sur sa machine seulement.
 * `log` reçoit le code de première installation.
 */
export function createApp({ dataDir, insecure = false, log = console.log }) {
  mkdirSync(dataDir, { recursive: true });
  const db = openDatabase(join(dataDir, "rewards.db"));
  const statements = new Map();
  const sql = (text) => {
    if (!statements.has(text)) statements.set(text, db.prepare(text));
    return statements.get(text);
  };
  const COOKIE = insecure ? "session" : "__Host-session";
  const userCount = () => sql("SELECT count(*) AS n FROM users").get().n;

  // Première installation : seul qui lit les journaux du conteneur peut créer le compte.
  let setupCode = null;
  if (!userCount()) {
    setupCode = readableCode();
    log(`Première installation : ouvrez le site et entrez ce code : ${setupCode}`);
  }

  // ---------- Limite des essais (mots de passe et codes) ----------
  const attempts = new Map();
  const WINDOW = 15 * MINUTE;
  function guard(req, kind, max = 10) {
    const ip = req.headers["x-real-ip"] || req.socket.remoteAddress;
    const key = `${kind}#${ip}`;
    const now = Date.now();
    let entry = attempts.get(key);
    if (!entry || now - entry.start > WINDOW) attempts.set(key, entry = { start: now, count: 0 });
    if (entry.count >= max) throw new HttpError(429, "Trop d'essais. Réessayez dans un quart d'heure.");
    // Compté avant la vérification : des essais simultanés ne passent pas la limite.
    entry.count++;
    return () => attempts.delete(key);
  }

  // ---------- Ordres vers les PC ----------
  const waiting = new Map(); // utilisateur → fonction qui répond à l'attente en cours
  const queues = new Map();
  const seen = new Map();
  const isOnline = (userId) => waiting.has(userId) || Date.now() - (seen.get(userId) ?? 0) < ONLINE_AGE;
  const takeCommands = (userId) => {
    const list = (queues.get(userId) ?? []).filter((c) => Date.now() - c.at < COMMAND_AGE);
    queues.delete(userId);
    return list.map(({ id, type, args }) => ({ id, type, args }));
  };
  /** PC dissocié : son attente se termine et ses ordres sont oubliés. */
  function forgetDevice(userId) {
    queues.delete(userId);
    waiting.get(userId)?.();
    seen.delete(userId);
  }

  const cleanup = setInterval(() => {
    const now = Date.now();
    for (const table of ["sessions", "invites", "pairings"]) sql(`DELETE FROM ${table} WHERE expires < ?`).run(now);
    for (const [key, entry] of attempts) if (now - entry.start > WINDOW) attempts.delete(key);
  }, 10 * MINUTE);
  cleanup.unref();

  // ---------- Requêtes ----------
  function send(res, status, body, headers = {}) {
    if (res.writableEnded || res.destroyed) return;
    const text = JSON.stringify(body);
    res.writeHead(status, { "Content-Type": "application/json; charset=utf-8", "Cache-Control": "no-store", ...headers });
    res.end(text);
  }
  async function readBody(req) {
    if (!/^application\/json\b/.test(req.headers["content-type"] ?? "")) throw new HttpError(415, "JSON attendu.");
    const chunks = [];
    let size = 0;
    for await (const chunk of req) {
      if ((size += chunk.length) > MAX_BODY) throw new HttpError(413, "Envoi trop volumineux.");
      chunks.push(chunk);
    }
    try {
      const value = JSON.parse(Buffer.concat(chunks).toString("utf8"));
      if (value && typeof value === "object" && !Array.isArray(value)) return value;
    } catch { /* message commun ci-dessous */ }
    throw new HttpError(400, "Envoi illisible.");
  }
  function sessionToken(req) {
    for (const part of (req.headers.cookie ?? "").split(";")) {
      const [name, value] = part.trim().split("=");
      if (name === COOKIE && value) return value;
    }
    return null;
  }
  function currentUser(req) {
    const token = sessionToken(req);
    return token && sql(`SELECT u.id, u.name, u.admin FROM sessions s JOIN users u ON u.id = s.user_id
      WHERE s.hash = ? AND s.expires > ?`).get(sha(token), Date.now());
  }
  const cookie = (value, age) => ({
    "Set-Cookie": `${COOKIE}=${value}; Path=/; HttpOnly; SameSite=Strict; Max-Age=${Math.floor(age / 1000)}${insecure ? "" : "; Secure"}`,
  });
  function startSession(userId) {
    const token = secret();
    sql("INSERT INTO sessions VALUES (?, ?, ?)").run(sha(token), userId, Date.now() + SESSION_AGE);
    return cookie(token, SESSION_AGE);
  }
  function currentDevice(req) {
    const token = /^Bearer (\S+)$/.exec(req.headers.authorization ?? "")?.[1];
    const device = token && sql("SELECT user_id, name FROM devices WHERE hash = ?").get(sha(token));
    if (!device) throw new HttpError(401, "Ce PC n'est plus associé.", "device_unknown");
    return device;
  }
  /** Le PC vient de se manifester ; la base n'est mise à jour qu'une fois par minute. */
  function touch(userId) {
    const now = Date.now();
    seen.set(userId, now);
    sql("UPDATE devices SET seen = ? WHERE user_id = ? AND seen < ?").run(now, userId, now - MINUTE);
  }
  function validName(name) {
    const text = typeof name === "string" ? name.trim() : "";
    if (!/^[\p{L}\p{N}][\p{L}\p{N} ._-]{1,31}$/u.test(text)) throw new HttpError(400, "Nom : 2 à 32 lettres, chiffres, espaces, points ou tirets.");
    return text;
  }
  function validPassword(password) {
    if (typeof password !== "string" || password.length < 10 || password.length > 200) throw new HttpError(400, "Mot de passe : 10 caractères au moins.");
    return password;
  }
  function insertUser(name, admin, hash) {
    const id = randomUUID();
    try {
      sql("INSERT INTO users VALUES (?, ?, ?, ?, ?)").run(id, name, admin ? 1 : 0, hash, Date.now());
    } catch (err) {
      if (/UNIQUE/.test(err.message)) throw new HttpError(409, "Ce nom est déjà pris.");
      throw err;
    }
    return id;
  }

  const dummyHash = hashPassword(secret());

  /** Routes du site. `user` : déjà vérifié pour les routes qui l'exigent. */
  const open = {
    "GET /api/me": (req, res) => {
      const user = currentUser(req);
      send(res, 200, user ? { user: user.name, admin: Boolean(user.admin) } : { setup: setupCode !== null });
    },
    "POST /api/setup": async (req, res) => {
      const done = guard(req, "setup");
      const body = await readBody(req);
      if (!setupCode || cleanCode(body.code) !== cleanCode(setupCode)) throw new HttpError(403, "Code d'installation incorrect. Il est affiché dans les journaux du conteneur.");
      const name = validName(body.name);
      const hash = await hashPassword(validPassword(body.password));
      // Relu après l'attente : deux envois simultanés ne créent pas deux administrateurs.
      if (!setupCode) throw new HttpError(409, "L'installation est déjà faite.");
      const id = insertUser(name, true, hash);
      setupCode = null;
      done();
      send(res, 200, { ok: true }, startSession(id));
    },
    "POST /api/login": async (req, res) => {
      const done = guard(req, "login");
      const { name, password } = await readBody(req);
      const user = typeof name === "string" && sql("SELECT id, password FROM users WHERE name = ?").get(name.trim());
      // Un nom inconnu prend le même temps qu'un mauvais mot de passe.
      const ok = await checkPassword(String(password ?? "").slice(0, 200), user ? user.password : await dummyHash);
      if (!user || !ok) throw new HttpError(401, "Nom ou mot de passe incorrect.");
      done();
      send(res, 200, { ok: true }, startSession(user.id));
    },
    "POST /api/join": async (req, res) => {
      const done = guard(req, "join");
      const body = await readBody(req);
      const hash = sha(String(body.token ?? ""));
      const find = () => sql("SELECT user_id FROM invites WHERE hash = ? AND expires > ?").get(hash, Date.now());
      const invalid = () => new HttpError(403, "Ce lien a expiré ou a déjà servi. Demandez-en un nouveau.");
      const invite = find();
      if (!invite) throw invalid();
      const name = invite.user_id ? null : validName(body.name);
      const password = await hashPassword(validPassword(body.password));
      if (!find()) throw invalid();
      let id = invite.user_id;
      if (id) {
        sql("UPDATE users SET password = ? WHERE id = ?").run(password, id);
        sql("DELETE FROM sessions WHERE user_id = ?").run(id);
      } else {
        id = insertUser(name, false, password);
      }
      sql("DELETE FROM invites WHERE hash = ?").run(hash);
      done();
      send(res, 200, { ok: true }, startSession(id));
    },
    "POST /api/logout": (req, res) => {
      const token = sessionToken(req);
      if (token) sql("DELETE FROM sessions WHERE hash = ?").run(sha(token));
      send(res, 200, { ok: true }, cookie("", 0));
    },
  };

  const member = {
    "GET /api/state": (req, res, user, url) => {
      const device = sql("SELECT name, paired, seen FROM devices WHERE user_id = ?").get(user.id);
      const state = sql("SELECT received FROM states WHERE user_id = ?").get(user.id);
      const body = {
        device: device ? { name: device.name, paired: device.paired, seen: Math.max(device.seen, seen.get(user.id) ?? 0), online: isOnline(user.id) } : null,
        received: state?.received ?? null,
        server: VERSION,
      };
      // L'état n'est renvoyé que s'il a changé depuis la dernière lecture du navigateur.
      if (state && Number(url.searchParams.get("since")) !== state.received) {
        body.state = JSON.parse(sql("SELECT json FROM states WHERE user_id = ?").get(user.id).json);
      }
      send(res, 200, body);
    },
    "POST /api/command": async (req, res, user) => {
      const body = await readBody(req);
      const type = String(body.type);
      const args = Object.hasOwn(COMMANDS, type) ? COMMANDS[type](body) : null;
      if (!args) throw new HttpError(400, "Action inconnue.");
      if (!sql("SELECT 1 AS ok FROM devices WHERE user_id = ?").get(user.id) || !isOnline(user.id)) throw new HttpError(409, "Votre PC n'est pas connecté.");
      const queue = (queues.get(user.id) ?? []).filter((c) => Date.now() - c.at < COMMAND_AGE);
      // Le même ordre demandé deux fois avant d'être retiré ne part qu'une fois.
      const same = JSON.stringify(args);
      let command = queue.find((c) => c.type === type && JSON.stringify(c.args) === same);
      if (!command) {
        if (queue.length >= 20) throw new HttpError(429, "Trop d'actions à la fois.");
        queue.push(command = { id: randomUUID(), type, args, at: Date.now() });
      }
      queues.set(user.id, queue);
      waiting.get(user.id)?.();
      send(res, 200, { id: command.id });
    },
    "POST /api/pairing": (req, res, user) => {
      const code = readableCode();
      const expires = Date.now() + PAIRING_AGE;
      sql("INSERT OR REPLACE INTO pairings VALUES (?, ?, ?)").run(sha(cleanCode(code)), user.id, expires);
      send(res, 200, { code, expires });
    },
    "DELETE /api/device": (req, res, user) => {
      sql("DELETE FROM devices WHERE user_id = ?").run(user.id);
      sql("DELETE FROM states WHERE user_id = ?").run(user.id);
      forgetDevice(user.id);
      send(res, 200, { ok: true });
    },
    "POST /api/password": async (req, res, user) => {
      const done = guard(req, "password");
      const body = await readBody(req);
      const stored = sql("SELECT password FROM users WHERE id = ?").get(user.id).password;
      if (!await checkPassword(String(body.current ?? "").slice(0, 200), stored)) throw new HttpError(403, "Mot de passe actuel incorrect.");
      const hash = await hashPassword(validPassword(body.password));
      done();
      sql("UPDATE users SET password = ? WHERE id = ?").run(hash, user.id);
      sql("DELETE FROM sessions WHERE user_id = ?").run(user.id);
      send(res, 200, { ok: true }, startSession(user.id));
    },
  };

  const admin = {
    "GET /api/users": (req, res) => {
      const users = sql(`SELECT u.id, u.name, u.admin, d.name AS device FROM users u
        LEFT JOIN devices d ON d.user_id = u.id ORDER BY u.created`).all();
      send(res, 200, { users: users.map((u) => ({ ...u, admin: Boolean(u.admin), online: Boolean(u.device) && isOnline(u.id) })) });
    },
    // Sans `user` : invitation d'une nouvelle personne ; avec : nouveau mot de passe.
    "POST /api/invites": async (req, res) => {
      const { user } = await readBody(req);
      if (user !== undefined && !sql("SELECT 1 AS ok FROM users WHERE id = ?").get(String(user))) throw new HttpError(404, "Utilisateur introuvable.");
      const token = secret();
      sql("INSERT INTO invites VALUES (?, ?, ?)").run(sha(token), user ?? null, Date.now() + INVITE_AGE);
      send(res, 200, { token });
    },
    "DELETE /api/users": (req, res, user, url) => {
      const id = url.searchParams.get("id");
      if (id === user.id) throw new HttpError(400, "Vous ne pouvez pas supprimer votre propre compte.");
      if (!sql("DELETE FROM users WHERE id = ?").run(id ?? "").changes) throw new HttpError(404, "Utilisateur introuvable.");
      forgetDevice(id);
      send(res, 200, { ok: true });
    },
  };

  const agent = {
    "POST /api/agent/pair": async (req, res) => {
      const done = guard(req, "pair");
      const { code, device } = await readBody(req);
      const hash = sha(cleanCode(code));
      const pairing = sql(`SELECT p.user_id, u.name FROM pairings p JOIN users u ON u.id = p.user_id
        WHERE p.hash = ? AND p.expires > ?`).get(hash, Date.now());
      if (!pairing) throw new HttpError(403, "Code incorrect ou expiré. Demandez-en un nouveau sur le site.");
      done();
      const token = secret();
      const name = String(device ?? "").trim().slice(0, 60) || "PC";
      const now = Date.now();
      sql("DELETE FROM pairings WHERE hash = ?").run(hash);
      // Un PC par utilisateur : le nouveau remplace l'ancien.
      sql("INSERT OR REPLACE INTO devices VALUES (?, ?, ?, ?, ?)").run(pairing.user_id, sha(token), name, now, now);
      forgetDevice(pairing.user_id);
      send(res, 200, { token, user: pairing.name });
    },
    "POST /api/agent/state": async (req, res) => {
      const { user_id: id } = currentDevice(req);
      const body = await readBody(req);
      currentDevice(req); // peut avoir été dissocié pendant l'envoi
      // Rewards illisible pour le moment : les dernières données connues sont gardées.
      if (!("summary" in body)) {
        const last = sql("SELECT json FROM states WHERE user_id = ?").get(id);
        body.summary = last ? JSON.parse(last.json).summary ?? null : null;
      }
      const previous = sql("SELECT received FROM states WHERE user_id = ?").get(id)?.received ?? 0;
      sql("INSERT OR REPLACE INTO states VALUES (?, ?, ?)").run(id, Math.max(Date.now(), previous + 1), JSON.stringify(body));
      touch(id);
      send(res, 200, { ok: true });
    },
    "GET /api/agent/commands": (req, res, _user, url) => {
      const { user_id: id } = currentDevice(req);
      touch(id);
      waiting.get(id)?.(); // une seule attente par PC
      const now = takeCommands(id);
      if (now.length) return send(res, 200, { commands: now });
      const wait = Math.min(Math.max(Number(url.searchParams.get("wait")) || 0, 0), MAX_WAIT);
      const finish = () => {
        if (waiting.get(id) !== finish) return;
        waiting.delete(id);
        clearTimeout(timer);
        if (res.destroyed) return;
        seen.set(id, Date.now());
        send(res, 200, { commands: takeCommands(id) });
      };
      const timer = setTimeout(finish, wait * 1000);
      waiting.set(id, finish);
      res.on("close", finish);
    },
    "POST /api/agent/unpair": (req, res) => {
      const { user_id: id } = currentDevice(req);
      sql("DELETE FROM devices WHERE user_id = ?").run(id);
      sql("DELETE FROM states WHERE user_id = ?").run(id);
      forgetDevice(id);
      send(res, 200, { ok: true });
    },
  };

  async function handle(req, res) {
    for (const [name, value] of Object.entries(SECURITY_HEADERS)) res.setHeader(name, value);
    const url = new URL(req.url, "http://localhost");
    const route = `${req.method} ${url.pathname}`;
    if (route === "GET /healthz") return send(res, 200, { ok: true });
    if (!url.pathname.startsWith("/api/")) {
      const file = Object.hasOwn(FILES, url.pathname) ? FILES[url.pathname] : null;
      if (!file || !["GET", "HEAD"].includes(req.method)) throw new HttpError(404, "Page introuvable.");
      const headers = { "Content-Type": file.type, ETag: file.etag, "Cache-Control": "no-cache" };
      if (req.headers["if-none-match"] === file.etag) return res.writeHead(304, headers).end();
      return res.writeHead(200, headers).end(req.method === "HEAD" ? undefined : file.body);
    }
    if (Object.hasOwn(agent, route)) return agent[route](req, res, null, url);
    // En-tête qu'un autre site ne peut pas ajouter : protège des envois faits à l'insu de
    // l'utilisateur, en plus du cookie SameSite.
    if (req.method !== "GET" && req.headers["x-rewards-autoplay"] !== "1") throw new HttpError(403, "Requête refusée.");
    if (Object.hasOwn(open, route)) return open[route](req, res);
    const handler = Object.hasOwn(member, route) ? member[route] : Object.hasOwn(admin, route) ? admin[route] : null;
    if (!handler) throw new HttpError(404, "Adresse inconnue.");
    const user = currentUser(req);
    if (!user) throw new HttpError(401, "Connectez-vous.", "login_required");
    if (handler === admin[route] && !user.admin) throw new HttpError(403, "Réservé à l'administrateur.");
    return handler(req, res, user, url);
  }

  const server = http.createServer((req, res) => {
    Promise.resolve().then(() => handle(req, res)).catch((err) => {
      if (!(err instanceof HttpError)) console.error(err);
      if (res.headersSent) return res.destroy();
      const known = err instanceof HttpError;
      send(res, known ? err.status : 500, { error: known ? err.message : "Erreur interne du serveur.", code: known ? err.code : undefined },
        known && err.status === 413 ? { Connection: "close" } : {});
    });
  });
  server.on("close", () => { clearInterval(cleanup); db.close(); });
  return { server, stop: () => { for (const finish of [...waiting.values()]) finish(); server.close(); server.closeAllConnections(); } };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  const port = Number(process.env.PORT) || 8080;
  const app = createApp({ dataDir: process.env.DATA_DIR || "/data", insecure: process.env.INSECURE_HTTP === "1" });
  app.server.listen(port, () => console.log(`Rewards Autoplay : serveur ${VERSION} prêt sur le port ${port}`));
  for (const signal of ["SIGTERM", "SIGINT"]) process.on(signal, app.stop);
}
