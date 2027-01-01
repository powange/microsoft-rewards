import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createApp } from "../server.mjs";

async function start(t) {
  const dataDir = mkdtempSync(join(tmpdir(), "rewards-server-"));
  let code;
  const app = createApp({ dataDir, insecure: true, log: (line) => { code = line.split(" : ").pop(); } });
  await new Promise((resolve) => app.server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${app.server.address().port}`;
  t.after(() => { app.stop(); rmSync(dataDir, { recursive: true, force: true }); });
  /** Navigateur : garde son cookie d'une requête à l'autre. */
  const browser = (ip = "10.0.0.1") => {
    let cookie = "";
    return async (method, path, body, headers = {}) => {
      const res = await fetch(base + path, {
        method, body: body && JSON.stringify(body),
        headers: { "X-Real-IP": ip, "X-Rewards-Autoplay": "1", "Content-Type": "application/json", cookie, ...headers },
      });
      const set = res.headers.get("set-cookie");
      if (set) cookie = set.split(";")[0];
      return { status: res.status, body: await res.json().catch(() => null), set };
    };
  };
  const agent = (token) => async (method, path, body) => {
    const res = await fetch(base + path, { method, body: body && JSON.stringify(body), headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" } });
    return { status: res.status, body: await res.json() };
  };
  const admin = browser();
  assert.equal((await admin("POST", "/api/setup", { code, name: "Alice", password: "motdepasse-alice" })).status, 200);
  const join_ = async (name, ip) => {
    const { body } = await admin("POST", "/api/invites", {});
    const b = browser(ip);
    assert.equal((await b("POST", "/api/join", { token: body.token, name, password: `motdepasse-${name}` })).status, 200);
    return { b, token: body.token };
  };
  const pair = async (b, device = "PC") => {
    const { body } = await b("POST", "/api/pairing", {});
    const res = await browser("10.9.9.9")("POST", "/api/agent/pair", { code: body.code.toLowerCase(), device });
    assert.equal(res.status, 200);
    return { agent: agent(res.body.token), code: body.code };
  };
  return { base, browser, agent, admin, join: join_, pair, code };
}

test("installation : code exigé, une seule fois", async (t) => {
  const { browser, code } = await start(t);
  const b = browser("10.0.0.2");
  assert.deepEqual((await b("GET", "/api/me")).body, { setup: false });
  assert.equal((await b("POST", "/api/setup", { code, name: "Intrus", password: "motdepasse-intrus" })).status, 403);
});

test("la page demande les scripts et styles de sa version", async (t) => {
  const { base } = await start(t);
  const page = await (await fetch(base)).text();
  const links = [...page.matchAll(/"(\/[\w.]+\.(?:js|css)\?v=[0-9a-f]{12})"/g)].map((m) => m[1]);
  assert.equal(links.length, 2);
  for (const link of links) assert.equal((await fetch(base + link)).status, 200);
});

test("chaque utilisateur ne voit que son PC", async (t) => {
  const { admin, join, pair } = await start(t);
  const { b: bob } = await join("Bob", "10.0.0.3");
  const alicePc = await pair(admin, "PC Alice");
  const bobPc = await pair(bob, "PC Bob");
  await alicePc.agent("POST", "/api/agent/state", { summary: { availablePoints: 111 } });
  await bobPc.agent("POST", "/api/agent/state", { summary: { availablePoints: 222 } });
  const a = (await admin("GET", "/api/state")).body;
  const b = (await bob("GET", "/api/state")).body;
  assert.equal(a.state.summary.availablePoints, 111);
  assert.equal(b.state.summary.availablePoints, 222);
  assert.equal(b.device.name, "PC Bob");
  assert.match(b.server, /^\d+\.\d+\.\d+/);
  // Un ordre de Bob n'arrive que sur le PC de Bob.
  const aliceWait = alicePc.agent("GET", "/api/agent/commands?wait=1");
  const bobWait = bobPc.agent("GET", "/api/agent/commands?wait=5");
  await new Promise((r) => setTimeout(r, 100));
  assert.equal((await bob("POST", "/api/command", { type: "refresh" })).status, 200);
  assert.deepEqual((await bobWait).body.commands.map((c) => c.type), ["refresh"]);
  assert.deepEqual((await aliceWait).body.commands, []);
  // Les données inchangées ne sont pas renvoyées.
  assert.equal("state" in (await bob("GET", `/api/state?since=${b.received}`)).body, false);
});

test("ordres : paramètres vérifiés, doublons ignorés", async (t) => {
  const { admin, pair } = await start(t);
  const pc = await pair(admin);
  await pc.agent("GET", "/api/agent/commands?wait=0"); // le PC se manifeste
  const order = (body) => admin("POST", "/api/command", body);
  for (const bad of [{ type: "task" }, { type: "task", key: 3 }, { type: "xbox", activity: "autre", done: true }, { type: "xbox", activity: "pc", done: "oui" }, { type: "constructor" }, { type: "close", window: "a b" }, { type: "close", window: null }, {}]) {
    assert.equal((await order(bad)).status, 400, JSON.stringify(bad));
  }
  const first = await order({ type: "task", key: "a#1", intrus: "x" });
  assert.equal(first.status, 200);
  assert.equal((await order({ type: "task", key: "a#1" })).body.id, first.body.id);
  await order({ type: "task", key: "a#2" });
  await order({ type: "xbox", activity: "jewel", done: true });
  await order({ type: "close", window: "bing-search-3" });
  await order({ type: "close" });
  const { commands } = (await pc.agent("GET", "/api/agent/commands?wait=0")).body;
  assert.deepEqual(commands.map((c) => [c.type, c.args]), [["task", { key: "a#1" }], ["task", { key: "a#2" }], ["xbox", { activity: "jewel", done: true }], ["close", { window: "bing-search-3" }], ["close", {}]]);
  assert.equal(commands[0].id, first.body.id);
  assert.deepEqual((await pc.agent("GET", "/api/agent/commands?wait=0")).body.commands, []);
});

test("une lecture ratée garde les dernières données", async (t) => {
  const { admin, pair } = await start(t);
  const pc = await pair(admin);
  await pc.agent("POST", "/api/agent/state", { summary: { availablePoints: 5 } });
  await pc.agent("POST", "/api/agent/state", { error: "réseau" });
  const { state } = (await admin("GET", "/api/state")).body;
  assert.equal(state.summary.availablePoints, 5);
  assert.equal(state.error, "réseau");
  await pc.agent("POST", "/api/agent/state", { summary: null });
  assert.equal((await admin("GET", "/api/state")).body.state.summary, null);
});

test("codes et liens à usage unique, PC dissocié refusé", async (t) => {
  const { admin, browser, join, pair } = await start(t);
  const { token } = await join("Bob", "10.0.0.3");
  assert.equal((await browser("10.0.0.4")("POST", "/api/join", { token, name: "Carl", password: "motdepasse-carl" })).status, 403);
  const first = await pair(admin, "Ancien");
  assert.equal((await browser("10.0.0.5")("POST", "/api/agent/pair", { code: first.code })).status, 403);
  const second = await pair(admin, "Nouveau");
  const refused = await first.agent("GET", "/api/agent/commands?wait=0");
  assert.equal(refused.status, 401);
  assert.equal(refused.body.code, "device_unknown");
  // Dissocier pendant l'attente la termine aussitôt.
  const wait = second.agent("GET", "/api/agent/commands?wait=20");
  await new Promise((r) => setTimeout(r, 100));
  await admin("DELETE", "/api/device");
  assert.deepEqual((await wait).body.commands, []);
  assert.equal((await second.agent("POST", "/api/agent/state", {})).status, 401);
});

test("droits, envois d'un autre site et ordres inconnus refusés", async (t) => {
  const { admin, browser, join, pair } = await start(t);
  const { b: bob } = await join("Bob", "10.0.0.3");
  assert.equal((await bob("GET", "/api/users")).status, 403);
  assert.equal((await bob("POST", "/api/invites", {})).status, 403);
  assert.equal((await browser("10.0.0.6")("GET", "/api/state")).status, 401);
  assert.equal((await admin("POST", "/api/command", { type: "refresh" }, { "X-Rewards-Autoplay": "" })).status, 403);
  assert.equal((await admin("POST", "/api/command", { type: "refresh" })).status, 409);
  await pair(admin);
  assert.equal((await admin("POST", "/api/command", { type: "format" })).status, 400);
  assert.equal((await admin("GET", "/../server.mjs")).status, 404);
  assert.equal((await admin("GET", "/api/constructor")).status, 404);
});

test("mots de passe : essais limités, réinitialisation", async (t) => {
  const { admin, browser, join } = await start(t);
  const { b: bob } = await join("Bob", "10.0.0.3");
  const attacker = browser("10.6.6.6");
  const tries = await Promise.all(Array.from({ length: 12 }, () => attacker("POST", "/api/login", { name: "Bob", password: "faux" })));
  assert.equal(tries.filter((r) => r.status === 401).length, 10);
  assert.equal(tries.filter((r) => r.status === 429).length, 2);
  // Un autre visiteur n'est pas bloqué.
  assert.equal((await browser("10.0.0.7")("POST", "/api/login", { name: "bob", password: "motdepasse-Bob" })).status, 200);
  const { users } = (await admin("GET", "/api/users")).body;
  const { token } = (await admin("POST", "/api/invites", { user: users.find((u) => u.name === "Bob").id })).body;
  assert.equal((await browser("10.0.0.8")("POST", "/api/join", { token, password: "nouveau-mot-de-passe" })).status, 200);
  assert.equal((await bob("GET", "/api/state")).status, 401, "les anciennes sessions sont fermées");
});

test("supprimer un utilisateur coupe son accès et son PC", async (t) => {
  const { admin, join, pair } = await start(t);
  const { b: bob } = await join("Bob", "10.0.0.3");
  const pc = await pair(bob);
  const { users } = (await admin("GET", "/api/users")).body;
  const id = (name) => users.find((u) => u.name === name).id;
  assert.equal((await admin("DELETE", `/api/users?id=${id("Alice")}`)).status, 400);
  assert.equal((await admin("DELETE", `/api/users?id=${id("Bob")}`)).status, 200);
  assert.equal((await bob("GET", "/api/state")).status, 401);
  assert.equal((await pc.agent("GET", "/api/agent/commands?wait=0")).status, 401);
});
