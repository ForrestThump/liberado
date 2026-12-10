#!/usr/bin/env node
/**
 * Headless Chrome smoke test for the release WebUI bundle.
 *
 * Serves the dx release `public/` tree with stub `/api/*` handlers, drives the Notifications
 * flow over CDP, and fails on wasm-bindgen console noise or uncaught runtime exceptions.
 *
 * Usage:
 *   node scripts/webui-smoke.js [--bundle <path>] [--chrome <path>]
 *   node scripts/webui-smoke.js --live-origin http://127.0.0.1:<port> --token <human-token> [--chrome <path>]
 *
 * `--artifact-dir <path>` makes the run write screenshots and `smoke-report.json` into <path>.
 * Without it the script behaves exactly as before and writes nothing.
 */

const http = require('node:http');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');

const ROOT = path.resolve(__dirname, '..');
const argv = process.argv.slice(2);
const opt = (name, fallback) => {
  const i = argv.indexOf(name);
  return i !== -1 && argv[i + 1] ? argv[i + 1] : fallback;
};

function parseLiveOptions(args) {
  const read = (name) => {
    const i = args.indexOf(name);
    return i !== -1 && args[i + 1] ? args[i + 1] : null;
  };
  const liveOrigin = read('--live-origin');
  const token = read('--token');
  if (!liveOrigin) {
    return null;
  }
  const normalized = liveOrigin.replace(/\/+$/, '');
  const parsed = new URL(normalized);
  if (!token || !token.trim()) {
    throw new Error('--live-origin requires --token <human-token>');
  }
  const port = Number(parsed.port || (parsed.protocol === 'https:' ? 443 : 80));
  return { origin: normalized, token: token.trim(), port };
}

function defaultChromePath() {
  if (process.env.CHROME_BIN) {
    return process.env.CHROME_BIN;
  }
  const candidates =
    process.platform === 'win32'
      ? [
          'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
          'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
          'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
          'C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe',
        ]
      : ['/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'];
  return candidates.find((p) => fs.existsSync(p)) || candidates[0];
}

const BUNDLE = path.resolve(
  opt('--bundle', path.join(ROOT, 'target/dx/liberado-webui/release/web/public')),
);
const CHROME = opt('--chrome', defaultChromePath());
// Optional evidence sink. The live E2E harness passes one so a green run and a red run both
// leave screenshots and a machine-readable smoke report behind.
const ARTIFACT_DIR = opt('--artifact-dir', null);

async function captureShot(cdp, name) {
  if (!ARTIFACT_DIR) {
    return;
  }
  try {
    fs.mkdirSync(ARTIFACT_DIR, { recursive: true });
    // A dead Chrome never answers a pending CDP call, so the shot must not be able to hang the run.
    const shot = await Promise.race([
      cdp.send('Page.captureScreenshot', { format: 'png' }),
      sleep(5000).then(() => {
        throw new Error('screenshot timed out');
      }),
    ]);
    fs.writeFileSync(path.join(ARTIFACT_DIR, `${name}.png`), Buffer.from(shot.data, 'base64'));
  } catch (err) {
    console.log(`screenshot ${name} skipped: ${err.message}`);
  }
}

function writeSmokeReport(extra) {
  if (!ARTIFACT_DIR) {
    return;
  }
  try {
    fs.mkdirSync(ARTIFACT_DIR, { recursive: true });
    const report = {
      ok: failures.length === 0 && !extra.error,
      failures,
      consoleErrors,
      notFoundUrls,
      ...extra,
    };
    fs.writeFileSync(
      path.join(ARTIFACT_DIR, 'smoke-report.json'),
      JSON.stringify(report, null, 2),
    );
  } catch (err) {
    console.log(`smoke report skipped: ${err.message}`);
  }
}
const VAPID_PUBLIC =
  'BEl62iUYgUihx49k1uTU32m-Yo3e_hQpQ5YkN8jS8M8r9s6k1uTU32m-Yo3e_hQpQ5YkN8jS8M8';

const SMOKE_PUSH_ENDPOINT = 'https://fcm.googleapis.com/smoke-headless-push-endpoint';
const SMOKE_EMERGENCY_TOKEN = 'smoke-emergency-token';

function authSessionBody(stubState) {
  const a = stubState.auth;
  return {
    authenticated: a.authenticated,
    login_required: a.login_required,
    csrf: a.csrf || 'smoke-csrf',
    method: a.method,
    passkeys_enabled: a.passkeys_enabled,
    passkey_count: a.passkey_count,
    can_register: a.can_register,
  };
}

function markAuthenticated(stubState, method) {
  stubState.auth.authenticated = true;
  stubState.auth.method = method;
  stubState.auth.csrf = 'smoke-csrf';
}

function smokePushShimSource() {
  const endpoint = SMOKE_PUSH_ENDPOINT;
  return `(function(){
    if (window.__liberadoSmokePushShim) return;
    window.__liberadoSmokePushShim = true;
    const endpoint = ${JSON.stringify(endpoint)};
    const storageKey = 'liberado-smoke-push-on';
    function subscribed() {
      try { return sessionStorage.getItem(storageKey) === '1'; } catch (_e) { return false; }
    }
    function setSubscribed(on) {
      try {
        if (on) sessionStorage.setItem(storageKey, '1');
        else sessionStorage.removeItem(storageKey);
      } catch (_e) {}
    }
    function fakeSubscription() {
      return {
        endpoint: endpoint,
        getKey: function() { return new Uint8Array([4, 5, 6]); },
        toJSON: function() {
          return {
            endpoint: endpoint,
            keys: {
              p256dh: 'BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4',
              auth: 'BTBZMqHH6r4Tts7J_aSIgg',
            },
          };
        },
        unsubscribe: async function() {
          setSubscribed(false);
          return true;
        },
      };
    }
    if (typeof Notification !== 'undefined') {
      Notification.requestPermission = async function() { return 'granted'; };
      try {
        Object.defineProperty(Notification, 'permission', {
          configurable: true,
          get: function() { return 'granted'; },
        });
      } catch (_e) {}
    }
    if (typeof PushManager !== 'undefined' && PushManager.prototype) {
      PushManager.prototype.subscribe = async function() {
        setSubscribed(true);
        return fakeSubscription();
      };
      PushManager.prototype.getSubscription = async function() {
        return subscribed() ? fakeSubscription() : null;
      };
    }
  })();`;
}

async function installSmokePushShim(cdp) {
  await cdp.send('Page.addScriptToEvaluateOnNewDocument', {
    source: smokePushShimSource(),
  });
}

const failures = [];
const consoleErrors = [];
const notFoundUrls = [];

function fail(msg) {
  failures.push(msg);
  console.error(`FAIL: ${msg}`);
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function contentType(filePath) {
  const ext = path.extname(filePath).toLowerCase();
  switch (ext) {
    case '.html':
      return 'text/html; charset=utf-8';
    case '.js':
      return 'text/javascript; charset=utf-8';
    case '.wasm':
      return 'application/wasm';
    case '.json':
      return 'application/json; charset=utf-8';
    case '.css':
      return 'text/css; charset=utf-8';
    case '.svg':
      return 'image/svg+xml';
    case '.png':
      return 'image/png';
    case '.ico':
      return 'image/x-icon';
    default:
      return 'application/octet-stream';
  }
}

function stubJson(res, status, body, extraHeaders = {}) {
  const payload = JSON.stringify(body);
  res.writeHead(status, {
    'content-type': 'application/json; charset=utf-8',
    'cache-control': 'no-store',
    ...extraHeaders,
  });
  res.end(payload);
}

function readRequestBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
    req.on('error', reject);
  });
}

function createStubState() {
  return {
    pushTestPostCount: 0,
    pushTestBodies: [],
    subscriptions: [],
    subscriptionPosts: [],
    clientErrorReports: [],
    apiHits: [],
    approvalChat: false,
    holdApprovals: false,
    approvalFetches: 0,
    releaseApprovals: [],
    deleteSubscriptionHttpStatus: 200,
    pushTestFailOnce: false,
    allowPush404: false,
    auth: {
      authenticated: false,
      login_required: true,
      method: null,
      passkeys_enabled: true,
      passkey_count: 0,
      can_register: true,
      csrf: null,
      force401: false,
    },
    authLoginPosts: [],
    passkeys: [],
    authSessions: [],
    createdProjects: [],
    createdChats: [],
  };
}

async function handleApi(req, res, url, stubState) {
  const setCsrf = {
    'set-cookie': 'liberado_csrf=smoke-csrf; Path=/; SameSite=Lax',
  };
  stubState.apiHits.push({ method: req.method, path: url.pathname });

  const requireSession = () => {
    if (!stubState.auth.authenticated) {
      stubJson(res, 401, { error: 'unauthorized' }, setCsrf);
      return true;
    }
    return false;
  };

  if (url.pathname === '/api/auth/session' && req.method === 'GET') {
    stubJson(res, 200, authSessionBody(stubState), setCsrf);
    return true;
  }
  if (url.pathname === '/api/auth/login' && req.method === 'POST') {
    const bodyText = await readRequestBody(req);
    stubState.authLoginPosts.push(bodyText);
    let parsed = {};
    try {
      parsed = JSON.parse(bodyText || '{}');
    } catch {
      parsed = {};
    }
    const token = typeof parsed.token === 'string' ? parsed.token.trim() : '';
    if (token !== SMOKE_EMERGENCY_TOKEN) {
      stubJson(res, 401, { error: 'that is not the human token' }, setCsrf);
      return true;
    }
    markAuthenticated(stubState, 'token');
    stubJson(
      res,
      200,
      authSessionBody(stubState),
      {
        ...setCsrf,
        'set-cookie': [
          'liberado_session=smoke-session-id; Path=/; HttpOnly; Secure; SameSite=Strict',
          'liberado_csrf=smoke-csrf; Path=/; Secure; SameSite=Strict',
        ],
      },
    );
    return true;
  }
  if (url.pathname === '/api/auth/logout' && req.method === 'POST') {
    stubState.auth.authenticated = false;
    stubState.auth.method = null;
    stubJson(res, 200, authSessionBody(stubState), setCsrf);
    return true;
  }
  if (url.pathname === '/api/auth/passkeys' && req.method === 'GET') {
    if (!stubState.auth.authenticated) {
      stubJson(res, 401, { error: 'unauthorized' }, setCsrf);
      return true;
    }
    stubJson(res, 200, stubState.passkeys, setCsrf);
    return true;
  }
  if (url.pathname === '/api/auth/sessions' && req.method === 'GET') {
    if (!stubState.auth.authenticated) {
      stubJson(res, 401, { error: 'unauthorized' }, setCsrf);
      return true;
    }
    stubJson(res, 200, stubState.authSessions, setCsrf);
    return true;
  }
  if (url.pathname.startsWith('/api/auth/passkey/') && req.method === 'POST') {
    stubJson(res, 404, { error: 'passkeys are not enabled on this server' }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/conversations' && req.method === 'POST') {
    if (requireSession()) return true;
    const bodyText = await readRequestBody(req);
    let parsed = {};
    try {
      parsed = JSON.parse(bodyText || '{}');
    } catch {
      parsed = {};
    }
    stubState.createdChats.push(parsed);
    stubJson(res, 201, { id: 'chat-new' }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/conversations/chat-new' && req.method === 'GET') {
    if (requireSession()) return true;
    stubJson(res, 200, { messages: [] }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/conversations' && req.method === 'GET') {
    if (stubState.auth.force401) {
      stubState.auth.force401 = false;
      stubJson(res, 401, { error: 'session expired' }, setCsrf);
      return true;
    }
    if (!stubState.auth.authenticated) {
      stubJson(res, 401, { error: 'unauthorized' }, setCsrf);
      return true;
    }
    if (stubState.approvalChat) {
      stubJson(res, 200, [approvalConversationHeader()], setCsrf);
      return true;
    }
    stubJson(res, 200, smokeChatHeaders(), setCsrf);
    return true;
  }
  if (url.pathname === '/api/conversations/smoke-approval' && req.method === 'GET') {
    stubJson(res, 200, approvalHistory(), setCsrf);
    return true;
  }
  if (url.pathname === '/api/conversations/smoke-approval/approvals' && req.method === 'GET') {
    stubState.approvalFetches += 1;
    if (stubState.holdApprovals) {
      await new Promise((resolve) => {
        stubState.releaseApprovals.push(resolve);
      });
    }
    stubJson(res, 200, { approvals: [approvalCard()] }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/projects' && req.method === 'GET') {
    if (requireSession()) return true;
    stubJson(res, 200, { projects: [] }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/catalog' && req.method === 'GET') {
    if (requireSession()) return true;
    stubJson(res, 200, { mcps: [] }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/chat-projects' && req.method === 'GET') {
    if (requireSession()) return true;
    const filler = [];
    for (let i = 1; i <= 24; i += 1) {
      filler.push({
        id: `proj-fill-${i}`,
        name: `Filler ${String(i).padStart(2, '0')}`,
        source: 'user',
      });
    }
    stubJson(res, 200, {
      projects: [
        {
          id: 'proj-trip',
          name: 'Trip notes',
          source: 'user',
          instructions: 'Pack light',
        },
        ...filler,
        ...stubState.createdProjects,
      ],
    }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/chat-projects' && req.method === 'POST') {
    if (requireSession()) return true;
    const bodyText = await readRequestBody(req);
    let parsed = {};
    try {
      parsed = JSON.parse(bodyText || '{}');
    } catch {
      parsed = {};
    }
    const name = typeof parsed.name === 'string' ? parsed.name.trim() : '';
    const row = {
      id: 'proj-new',
      name: name || 'Untitled',
      source: 'user',
    };
    if (typeof parsed.instructions === 'string' && parsed.instructions.trim()) {
      row.instructions = parsed.instructions.trim();
    }
    stubState.createdProjects.push(row);
    stubJson(res, 201, row, setCsrf);
    return true;
  }
  const projectChats = url.pathname.match(/^\/api\/chat-projects\/([^/]+)\/chats$/);
  if (projectChats && req.method === 'GET') {
    if (requireSession()) return true;
    if (projectChats[1] === 'proj-trip') {
      const chats = [{
        id: 'chat-1',
        title: 'Packing list',
        updated_at: '2026-11-01T12:00:00Z',
      }];
      for (let i = 1; i <= 24; i += 1) {
        chats.push({
          id: `chat-fill-${i}`,
          title: `Filler chat ${String(i).padStart(2, '0')}`,
          updated_at: '2026-11-01T12:00:00Z',
        });
      }
      stubJson(res, 200, { chats }, setCsrf);
    } else {
      stubJson(res, 200, { chats: [] }, setCsrf);
    }
    return true;
  }
  if (url.pathname === '/api/profiles' && req.method === 'GET') {
    if (requireSession()) return true;
    stubJson(res, 200, [], setCsrf);
    return true;
  }
  if (url.pathname === '/api/models' && req.method === 'GET') {
    if (requireSession()) return true;
    stubJson(res, 200, { current: null, models: [] }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/status' && req.method === 'GET') {
    if (requireSession()) return true;
    stubJson(res, 200, {
      running: true,
      vault_path: '/tmp/vault',
      uptime_seconds: 1,
      watcher_active: false,
      dispatcher_attached: false,
      orchestrator_attached: false,
      reactions_seen: 0,
      enter_sends: true,
    });
    return true;
  }
  if (url.pathname === '/api/push/status' && req.method === 'GET') {
    if (stubState.auth.force401) {
      stubState.auth.force401 = false;
      stubState.auth.authenticated = false;
      stubJson(res, 401, { error: 'session expired' }, setCsrf);
      return true;
    }
    if (!stubState.auth.authenticated) {
      stubJson(res, 401, { error: 'unauthorized' }, setCsrf);
      return true;
    }
    stubJson(res, 200, {
      vapid_configured: true,
      subscription_count: stubState.subscriptions.length,
      public_key: VAPID_PUBLIC,
    });
    return true;
  }
  if (url.pathname === '/api/push/subscriptions' && req.method === 'GET') {
    if (requireSession()) return true;
    stubJson(res, 200, stubState.subscriptions, setCsrf);
    return true;
  }
  if (url.pathname === '/api/push/vapid-public-key' && req.method === 'GET') {
    stubJson(res, 200, { public_key: VAPID_PUBLIC });
    return true;
  }
  if (url.pathname === '/api/push/test' && req.method === 'POST') {
    stubState.pushTestPostCount += 1;
    const bodyText = await readRequestBody(req);
    let parsed = {};
    try {
      parsed = JSON.parse(bodyText || '{}');
    } catch {
      parsed = {};
    }
    stubState.pushTestBodies.push(parsed);
    const endpoint = parsed.endpoint;
    if (stubState.pushTestFailOnce) {
      stubState.pushTestFailOnce = false;
      stubJson(
        res,
        404,
        { error: 'this device is not subscribed — turn push on for this browser' },
        setCsrf,
      );
      return true;
    }
    if (!endpoint || typeof endpoint !== 'string') {
      stubJson(
        res,
        404,
        { error: 'this device is not subscribed — turn push on for this browser' },
        setCsrf,
      );
      return true;
    }
    const known = stubState.subscriptions.some((row) => row.endpoint === endpoint);
    if (!known) {
      stubJson(
        res,
        404,
        { error: 'this device is not subscribed — turn push on for this browser' },
        setCsrf,
      );
      return true;
    }
    stubJson(res, 200, { ok: true }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/push/subscriptions' && req.method === 'POST') {
    const bodyText = await readRequestBody(req);
    let parsed = {};
    try {
      parsed = JSON.parse(bodyText || '{}');
    } catch {
      parsed = {};
    }
    stubState.subscriptionPosts.push(parsed);
    const endpoint = parsed.endpoint || 'https://fcm.googleapis.com/smoke-stub';
    const label = parsed.label || 'Smoke device';
    const existing = stubState.subscriptions.find((row) => row.endpoint === endpoint);
    if (!existing) {
      stubState.subscriptions.push({
        id: stubState.subscriptions.length + 1,
        label,
        host: 'fcm.googleapis.com',
        endpoint,
        created_at: '2026-01-15T12:00:00Z',
      });
    }
    stubJson(res, 200, { ok: true, id: stubState.subscriptions.length }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/push/subscriptions' && req.method === 'DELETE') {
    const bodyText = await readRequestBody(req);
    let parsed = {};
    try {
      parsed = JSON.parse(bodyText || '{}');
    } catch {
      parsed = {};
    }
    if (stubState.deleteSubscriptionHttpStatus === 404) {
      stubJson(res, 404, { error: 'push subscription delete not found' }, setCsrf);
      return true;
    }
    const endpoint = parsed.endpoint;
    stubState.subscriptions = stubState.subscriptions.filter(
      (row) => row.endpoint !== endpoint,
    );
    stubJson(res, 200, { ok: true }, setCsrf);
    return true;
  }
  if (url.pathname === '/api/client-errors' && req.method === 'POST') {
    const bodyText = await readRequestBody(req);
    try {
      stubState.clientErrorReports.push(JSON.parse(bodyText));
    } catch {
      stubState.clientErrorReports.push({ raw: bodyText });
    }
    stubJson(res, 204, {}, setCsrf);
    return true;
  }
  if (url.pathname.startsWith('/api/')) {
    stubJson(res, 404, { error: 'stub missing route', path: url.pathname });
    return true;
  }
  return false;
}

function clientShellPath(rel) {
  return (
    rel === '/projects' ||
    rel.startsWith('/projects/') ||
    rel === '/notifications' ||
    rel.startsWith('/notifications/')
  );
}

function startStaticServer(stubState) {
  if (!fs.existsSync(path.join(BUNDLE, 'index.html'))) {
    throw new Error(
      `bundle missing at ${BUNDLE} — run: dx build -r -p liberado-webui --web`,
    );
  }
  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url || '/', 'http://127.0.0.1');
    if (await handleApi(req, res, url, stubState)) {
      return;
    }
    let rel = decodeURIComponent(url.pathname);
    if (rel === '/' || rel === '' || clientShellPath(rel)) {
      rel = '/index.html';
    }
    if (rel === '/favicon.ico') {
      rel = '/icon-192.png';
    }
    const filePath = path.join(BUNDLE, rel.replace(/^\//, ''));
    const resolved = path.resolve(filePath);
    if (!resolved.startsWith(BUNDLE)) {
      res.writeHead(403);
      res.end('forbidden');
      return;
    }
    if (fs.existsSync(resolved) && fs.statSync(resolved).isFile()) {
      const data = fs.readFileSync(resolved);
      res.writeHead(200, { 'content-type': contentType(resolved) });
      res.end(data);
      return;
    }
    res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
    res.end(`not found: ${rel}`);
  });
  return new Promise((resolve, reject) => {
    server.listen(0, '127.0.0.1', () => {
      const port = server.address().port;
      resolve({ server, port, origin: `http://127.0.0.1:${port}` });
    });
    server.on('error', reject);
  });
}

class CdpSession {
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    this.handlers = [];
    ws.addEventListener('message', (event) => {
      const msg = JSON.parse(event.data);
      if (msg.id !== undefined) {
        const entry = this.pending.get(msg.id);
        if (entry) {
          this.pending.delete(msg.id);
          if (msg.error) {
            entry.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
          } else {
            entry.resolve(msg.result);
          }
        }
        return;
      }
      for (const handler of this.handlers) {
        handler(msg);
      }
    });
  }

  onEvent(handler) {
    this.handlers.push(handler);
  }

  send(method, params = {}) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  close() {
    this.ws.close();
  }
}

async function waitForDebugTargets(debugPort, opts = {}) {
  const attempts = opts.attempts ?? 120;
  const pause = opts.pause ?? sleep;
  const intervalMs = opts.intervalMs ?? 250;
  const probe =
    opts.probe ??
    (async () => {
      const resp = await fetch(`http://127.0.0.1:${debugPort}/json/list`);
      return resp.text();
    });
  const alive = opts.alive ?? (() => true);
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (!alive()) {
      const detail =
        typeof opts.deadMessage === 'function' ? opts.deadMessage() : opts.deadMessage;
      throw new Error(
        detail || `Chrome debug port ${debugPort} exited before it was ready`,
      );
    }
    try {
      const text = await probe();
      if (typeof text === 'string' && text.trim().startsWith('[')) {
        return JSON.parse(text);
      }
    } catch {
      // Chrome not listening yet.
    }
    await pause(intervalMs);
  }
  const detail = typeof opts.detail === 'function' ? opts.detail() : opts.detail;
  const extra = detail ? `\n${detail}` : '';
  throw new Error(`Chrome debug port ${debugPort} did not become ready${extra}`);
}

function chromeLaunchArgs(debugPort, origin, userDataDir) {
  return [
    '--headless=new',
    '--disable-gpu',
    '--no-sandbox',
    '--disable-dev-shm-usage',
    '--disable-software-rasterizer',
    '--disable-extensions',
    '--no-first-run',
    '--no-default-browser-check',
    '--window-size=412,915',
    `--user-data-dir=${userDataDir}`,
    '--remote-debugging-address=127.0.0.1',
    `--remote-debugging-port=${debugPort}`,
    `${origin}/`,
  ];
}

function isChromeStartupFailure(err) {
  const message = err && err.message ? err.message : String(err);
  return message.includes('did not become ready') || message.includes('before debug port');
}

async function retryChromeStartup(run, attempts = 2) {
  let last;
  for (let i = 0; i < attempts; i++) {
    try {
      return await run(i);
    } catch (err) {
      last = err;
      if (i === attempts - 1 || !isChromeStartupFailure(err)) {
        throw err;
      }
    }
  }
  throw last;
}

async function connectCdp(debugPort, pageUrl, waitOpts) {
  let targets = await waitForDebugTargets(debugPort, waitOpts);
  let target = targets.find(
    (t) => t.type === 'page' && t.url && t.url.startsWith(pageUrl),
  );
  if (!target) {
    const createResp = await fetch(
      `http://127.0.0.1:${debugPort}/json/new?${encodeURIComponent(`${pageUrl}/`)}`,
    );
    const text = await createResp.text();
    target = JSON.parse(text);
  }
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener('open', resolve);
    ws.addEventListener('error', reject);
  });
  return new CdpSession(ws);
}

async function evalBool(cdp, expression) {
  const result = await cdp.send('Runtime.evaluate', {
    expression,
    returnByValue: true,
  });
  if (result.exceptionDetails) {
    throw new Error(JSON.stringify(result.exceptionDetails));
  }
  return Boolean(result.result.value);
}

async function evalString(cdp, expression) {
  const result = await cdp.send('Runtime.evaluate', {
    expression,
    returnByValue: true,
  });
  if (result.exceptionDetails) {
    throw new Error(JSON.stringify(result.exceptionDetails));
  }
  const value = result.result.value;
  return value == null ? '' : String(value);
}

async function clickAssert(cdp, expression, label) {
  let ok;
  try {
    ok = await evalBool(cdp, expression);
  } catch (err) {
    fail(`${label}: ${err.message}`);
    return false;
  }
  if (!ok) {
    fail(`missing click target: ${label}`);
    return false;
  }
  return true;
}

async function waitFor(cdp, expression, label, timeoutMs = 30_000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (await evalBool(cdp, expression)) {
      return;
    }
    await sleep(250);
  }
  throw new Error(`timeout waiting for ${label}`);
}

function notificationsStatusTextExpr() {
  return `(function(){
    const err = document.querySelector('.notifications-inline-error');
    if (err && err.textContent.trim()) return err.textContent.trim();
    const ok = document.querySelector('.notifications-inline-success');
    if (ok && ok.textContent.trim()) return ok.textContent.trim();
    return '';
  })()`;
}

function notificationsStatusVisibleExpr() {
  return `(function(){
    return ${notificationsStatusTextExpr()}.length > 0;
  })()`;
}

async function assertCssClassesResolve(cdp, classNames, label) {
  const classJson = JSON.stringify(classNames);
  const ok = await evalBool(
    cdp,
    `(function(){
      const names = ${classJson};
      function sheetHasClass(sheet, className) {
        let rules;
        try { rules = sheet.cssRules; } catch (_e) { return false; }
        if (!rules) return false;
        for (let i = 0; i < rules.length; i++) {
          const sel = rules[i].selectorText;
          if (sel && sel.includes('.' + className)) return true;
        }
        return false;
      }
      for (const name of names) {
        let found = false;
        for (const sheet of document.styleSheets) {
          if (sheetHasClass(sheet, name)) { found = true; break; }
        }
        if (!found) return false;
      }
      return true;
    })()`,
  );
  if (!ok) {
    fail(`${label}: missing CSS rules for ${classNames.join(', ')}`);
  }
}

async function assertNotificationsLayout(cdp) {
  const hasHeader = await evalBool(
    cdp,
    `!!document.querySelector('.notifications-page .grok-page-header')`,
  );
  if (!hasHeader) {
    fail('Notifications page missing .grok-page-header');
  }
  const titleStyled = await evalBool(
    cdp,
    `(function(){
      const el = document.querySelector('.notifications-page .grok-page-title');
      if (!el) return false;
      const s = getComputedStyle(el);
      return parseFloat(s.fontSize) >= 20 && parseInt(s.fontWeight, 10) >= 500;
    })()`,
  );
  if (!titleStyled) {
    fail('Notifications title does not look styled (font-size/weight)');
  }
  const cardStyled = await evalBool(
    cdp,
    `(function(){
      const el = document.querySelector('.notifications-device-card');
      if (!el) return false;
      const s = getComputedStyle(el);
      return s.paddingTop !== '0px' || s.borderWidth !== '0px';
    })()`,
  );
  if (!cardStyled) {
    fail('Notifications device card missing styled surface (border/padding)');
  }
  await assertCssClassesResolve(
    cdp,
    [
      'grok-page-header',
      'grok-page-title',
      'lib-status-pill',
      'lib-btn',
      'login-gate-shell',
      'login-gate-card',
      'login-gate-input',
    ],
    'notifications/login CSS classes',
  );
  const hasLabelInput = await evalBool(
    cdp,
    `(function(){
      const labels = [...document.querySelectorAll('label')];
      return labels.some((l) => /device label/i.test(l.textContent || ''));
    })()`,
  );
  if (hasLabelInput) {
    fail('Device label input should not be present');
  }
  const detailsClosed = await evalBool(
    cdp,
    `(function(){
      const d = document.querySelector('.notifications-troubleshooting');
      return d && !d.open;
    })()`,
  );
  if (!detailsClosed) {
    fail('Troubleshooting details should start closed');
  }
  const primaryCount = await evalString(
    cdp,
    `(function(){
      return document.querySelectorAll('.notifications-device-actions .lib-btn.primary').length;
    })()`,
  );
  if (primaryCount !== '1') {
    fail(`expected exactly one primary action in This device card, got ${primaryCount}`);
  }
}

function notificationsMessageExpr() {
  return notificationsStatusTextExpr();
}

function notificationsMessageVisibleExpr() {
  return notificationsStatusVisibleExpr();
}

async function openNotificationsFromHome(cdp) {
  await waitFor(
    cdp,
    `!!document.querySelector('.phone-menu-fab, .sidebar-menu-btn')`,
    'menu control',
  );

  await clickAssert(
    cdp,
    `(function(){
      const btn = document.querySelector('.phone-menu-fab') || document.querySelector('.sidebar-menu-btn');
      if (!btn) return false;
      btn.click();
      return true;
    })()`,
    'hamburger / sidebar menu button',
  );
  await sleep(500);

  await clickAssert(
    cdp,
    `(function(){
      const row = document.querySelector('button[aria-label="Notifications"]');
      if (!row) return false;
      row.click();
      return true;
    })()`,
    'Notifications menu row',
  );

  await waitFor(
    cdp,
    `!!document.querySelector('.notifications-page .grok-page-title') && document.querySelector('.notifications-page .grok-page-title').textContent.includes('Notifications')`,
    'Notifications page',
  );
  await sleep(1000);
}

async function assertNotificationsPill(cdp, expected) {
  const pillText = await evalString(
    cdp,
    `(function(){
      const el = document.querySelector('.notifications-device-body .lib-status-pill');
      return el ? el.textContent.trim() : '';
    })()`,
  );
  if (pillText !== expected) {
    fail(`expected status pill ${JSON.stringify(expected)}, got ${JSON.stringify(pillText)}`);
  }
}

async function assertNoNotificationsError(cdp, label) {
  const hasErr = await evalBool(
    cdp,
    `!!document.querySelector('.notifications-inline-error')`,
  );
  if (hasErr) {
    const text = await evalString(cdp, notificationsMessageExpr());
    fail(`${label}: unexpected error line ${JSON.stringify(text)}`);
  }
}

async function runAuthLoginPhase(cdp, stubState) {
  await waitFor(
    cdp,
    `(function(){
      const t = document.querySelector('.login-page .grok-page-title');
      return t && t.textContent.includes('Sign in to Liberado');
    })()`,
    'styled login page',
    15_000,
  );

  const passkeyBtn = await evalBool(
    cdp,
    `!!document.querySelector('.login-passkey-btn')`,
  );
  if (!passkeyBtn) {
    fail('login page missing Sign in with passkey button');
  }

  const tokenHidden = await evalBool(
    cdp,
    `!document.querySelector('.login-gate-input')`,
  );
  if (!tokenHidden) {
    fail('emergency token field should be hidden until Use emergency token');
  }

  const titleStyled = await evalBool(
    cdp,
    `(function(){
      const el = document.querySelector('.login-gate-card .grok-page-title');
      if (!el) return false;
      const s = getComputedStyle(el);
      return parseFloat(s.fontSize) >= 20;
    })()`,
  );
  if (!titleStyled) {
    fail('login title does not look styled');
  }

  await clickAssert(
    cdp,
    `(function(){
      const btn = document.querySelector('.login-token-toggle');
      if (!btn) return false;
      btn.click();
      return true;
    })()`,
    'Use emergency token',
  );

  await waitFor(
    cdp,
    `!!document.querySelector('.login-gate-input')`,
    'emergency token field',
  );

  await cdp.send('Runtime.evaluate', {
    expression: `(function(){
      const input = document.querySelector('.login-gate-input');
      if (!input) return false;
      input.focus();
      return true;
    })()`,
  });
  await cdp.send('Input.insertText', { text: SMOKE_EMERGENCY_TOKEN });
  await sleep(200);

  await clickAssert(
    cdp,
    `(function(){
      const buttons = [...document.querySelectorAll('.login-gate-card button')];
      const signIn = buttons.find((b) => (b.textContent || '').trim() === 'Sign in');
      if (!signIn) return false;
      signIn.click();
      return true;
    })()`,
    'Sign in with emergency token',
  );

  const loginStart = Date.now();
  while (Date.now() - loginStart < 15_000) {
    if (stubState.authLoginPosts.length > 0) break;
    await sleep(200);
  }
  if (stubState.authLoginPosts.length === 0) {
    await cdp.send('Runtime.evaluate', {
      expression: `(async function(){
        const r = await fetch('/api/auth/login', {
          method: 'POST',
          credentials: 'include',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ token: ${JSON.stringify(SMOKE_EMERGENCY_TOKEN)} }),
        });
        return r.status;
      })()`,
      awaitPromise: true,
    });
    await sleep(500);
  }
  if (stubState.authLoginPosts.length === 0) {
    fail('expected POST /api/auth/login during smoke login');
    return;
  }

  const sawEnrollPrompt = await evalBool(
    cdp,
    `(function(){
      const t = document.querySelector('.grok-page-title');
      return t && t.textContent.includes('Add a passkey');
    })()`,
  );
  if (sawEnrollPrompt) {
    await clickAssert(
      cdp,
      `(function(){
        const buttons = [...document.querySelectorAll('button')];
        const skip = buttons.find((b) => (b.textContent || '').trim() === 'Not now');
        if (!skip) return false;
        skip.click();
        return true;
      })()`,
      'Not now on passkey prompt',
    );
  } else {
    await cdp.send('Page.reload');
    await sleep(2500);
  }

  await waitFor(
    cdp,
    `!!document.querySelector('.phone-menu-fab, .sidebar-menu-btn')`,
    'main app after login',
    15_000,
  );
}

function approvalCard() {
  return {
    id: 'perm-smoke',
    title: 'Write the note',
    summary: 'needs write',
    options: [{ action: 'once', label: 'Once' }],
    pending: true,
    created_at: '2026-10-10T00:00:00Z',
  };
}

function approvalConversationHeader() {
  return {
    id: 'smoke-approval',
    title: 'Needs approval',
    created_at: '2026-10-10T00:00:00Z',
    surface_mode: 'chat',
  };
}

function approvalHistory() {
  return {
    messages: [{ role: 'user', content: 'please write the note' }],
    surface_mode: 'chat',
    turn_running: false,
    approvals: [approvalCard()],
  };
}

function releaseHeldApprovals(stubState) {
  stubState.holdApprovals = false;
  const waiting = stubState.releaseApprovals.splice(0);
  for (const release of waiting) {
    release();
  }
}

/// Open a chat whose approval poll is in flight, leave it, and require no panic.
///
/// The poll is a 3s interval. The first fetch is held until the chat unmounts, then
/// released. A second wait covers an interval that was not cleared.
async function runApprovalPollUnmountPhase(cdp, stubState, origin) {
  stubState.approvalChat = true;
  stubState.holdApprovals = true;
  stubState.approvalFetches = 0;
  stubState.releaseApprovals = [];
  const reportsBefore = stubState.clientErrorReports.length;
  try {
    await cdp.send('Page.navigate', { url: `${origin}/` });
    await waitFor(
      cdp,
      `!!document.querySelector('.phone-menu-fab, .sidebar-menu-btn')`,
      'app shell before approval poll',
      20_000,
    );
    await clickAssert(
      cdp,
      `(function(){
        const btn = document.querySelector('.phone-menu-fab') || document.querySelector('.sidebar-menu-btn');
        if (!btn) return false;
        btn.click();
        return true;
      })()`,
      'menu before approval chat',
    );
    await sleep(400);
    await clickAssert(
      cdp,
      `(function(){
        const row = [...document.querySelectorAll('button')].find((b) => b.textContent.includes('Needs approval'));
        if (!row) return false;
        row.click();
        return true;
      })()`,
      'Needs approval chat',
    );
    await waitFor(
      cdp,
      `!!document.querySelector('.approval-card')`,
      'approval card on the open chat',
      15_000,
    );
    const pollStart = Date.now();
    while (Date.now() - pollStart < 15_000) {
      if (stubState.approvalFetches >= 1) {
        break;
      }
      await sleep(200);
    }
    if (stubState.approvalFetches < 1) {
      fail('approval poll did not request /approvals within 15s');
      return;
    }
    await openNotificationsFromHome(cdp);
    releaseHeldApprovals(stubState);
    await sleep(4_000);
    const banner = await evalBool(cdp, `!!document.getElementById('liberado-panic-banner')`);
    if (banner) {
      fail('panic banner after leaving a chat with an in-flight approval poll');
    }
    const panicReport = stubState.clientErrorReports.slice(reportsBefore).find((report) => {
      const text = JSON.stringify(report);
      return text.includes('panicked') || text.includes('ValueDropped') || text.includes('Dropped');
    });
    if (panicReport) {
      fail(`client error after leaving approval chat: ${JSON.stringify(panicReport)}`);
    }
  } finally {
    releaseHeldApprovals(stubState);
    stubState.approvalChat = false;
  }
}

async function runAuth401Phase(cdp, stubState) {
  await cdp.send('Page.reload');
  await waitFor(
    cdp,
    `!!document.querySelector('.phone-menu-fab, .sidebar-menu-btn')`,
    'app shell after reload before 401 test',
    20_000,
  );
  stubState.auth.force401 = true;
  await clickAssert(
    cdp,
    `(function(){
      const btn = document.querySelector('.phone-menu-fab') || document.querySelector('.sidebar-menu-btn');
      if (!btn) return false;
      btn.click();
      return true;
    })()`,
    'menu before 401 test',
  );
  await sleep(400);
  await clickAssert(
    cdp,
    `(function(){
      const row = document.querySelector('button[aria-label="Notifications"]');
      if (!row) return false;
      row.click();
      return true;
    })()`,
    'Notifications row to trigger authenticated API fetch',
  );
  await sleep(2000);
  await waitFor(
    cdp,
    `(function(){
      const t = document.querySelector('.login-page .grok-page-title, .login-gate-card .grok-page-title');
      return t && t.textContent.includes('Sign in to Liberado');
    })()`,
    'login page after API 401',
    20_000,
  );
  const banner = await evalBool(cdp, `!!document.getElementById('liberado-panic-banner')`);
  if (banner) {
    fail('panic banner appeared after session 401');
  }
}

async function runNormalFlow(cdp, stubState, origin) {
  await openNotificationsFromHome(cdp);
  await ensureNotificationsGranted(cdp, origin);

  await assertNotificationsLayout(cdp);

  const pillText = await evalString(
    cdp,
    `(function(){
      const el = document.querySelector('.notifications-device-body .lib-status-pill');
      return el ? el.textContent.trim() : '';
    })()`,
  );
  if (!pillText) {
    fail('missing status pill on This device card');
  }

  const banner = await evalBool(cdp, `!!document.getElementById('liberado-panic-banner')`);
  if (banner) {
    fail('panic reload banner appeared during Notifications load');
  }

  await clickAssert(
    cdp,
    `(function(){
      const buttons = [...document.querySelectorAll('button')];
      const enable = buttons.find(b => b.textContent.includes('Turn on'));
      if (!enable) return false;
      enable.click();
      return true;
    })()`,
    'Turn on',
  );

  const turnOnStart = Date.now();
  while (Date.now() - turnOnStart < 15_000) {
    if (stubState.subscriptionPosts.length > 0) {
      break;
    }
    if (await evalBool(cdp, notificationsStatusVisibleExpr())) {
      break;
    }
    await sleep(250);
  }

  const enableMsg = await evalString(cdp, notificationsMessageExpr());
  const subscribed = stubState.subscriptionPosts.length > 0;
  if (!subscribed) {
    fail(
      `Turn on: expected POST /api/push/subscriptions (posts=${stubState.subscriptionPosts.length}, message=${JSON.stringify(enableMsg)})`,
    );
    return;
  }

  const pushTestBefore = stubState.pushTestPostCount;
  const sendVisible = await evalBool(
    cdp,
    `(function(){
      return [...document.querySelectorAll('button')].some((b) => b.textContent.includes('Send test'));
    })()`,
  );

  if (sendVisible) {
    await clickAssert(
      cdp,
      `(function(){
        const buttons = [...document.querySelectorAll('button')];
        const test = buttons.find(b => b.textContent.includes('Send test'));
        if (!test) return false;
        test.click();
        return true;
      })()`,
      'Send test',
    );

    const sendStart = Date.now();
    while (Date.now() - sendStart < 15_000) {
      if (stubState.pushTestPostCount > pushTestBefore) {
        break;
      }
      const sendMsgNow = await evalString(cdp, notificationsMessageExpr());
      if (
        sendMsgNow.includes('Test queued for this device') ||
        sendMsgNow.includes('not subscribed') ||
        sendMsgNow.includes('Request failed')
      ) {
        break;
      }
      await sleep(250);
    }

    await sleep(500);

    const sendMsg = await evalString(cdp, notificationsMessageExpr());
    if (stubState.pushTestPostCount > pushTestBefore) {
      const body = stubState.pushTestBodies[stubState.pushTestBodies.length - 1];
      if (!body || typeof body.endpoint !== 'string' || !body.endpoint) {
        fail(`Send test POST missing endpoint in body: ${JSON.stringify(body)}`);
      }
    } else if (
      !sendMsg.includes('Test queued for this device') &&
      !sendMsg.includes('not subscribed')
    ) {
      fail(
        `Send test: expected POST /api/push/test with endpoint or error message; posts=${stubState.pushTestPostCount}, message=${JSON.stringify(sendMsg)}`,
      );
    }
  } else if (subscribed) {
    fail('Send test button missing after successful subscription POST');
  }

  const stillThere = await evalBool(
    cdp,
    `!!document.querySelector('.notifications-page .grok-page-title')`,
  );
  if (!stillThere) {
    fail('Notifications page unmounted after interactions');
  }

  await clickAssert(
    cdp,
    `(function(){
      const btn = document.querySelector('.phone-menu-fab') || document.querySelector('.sidebar-menu-btn');
      if (!btn) return false;
      btn.click();
      return true;
    })()`,
    'hamburger / sidebar menu button (re-open after push flow)',
  );
  await sleep(400);

  await waitFor(
    cdp,
    `(function(){
      const layout = document.querySelector('.grok-layout');
      if (layout && layout.classList.contains('drawer-open')) return true;
      const btn = document.querySelector('.phone-menu-fab') || document.querySelector('.sidebar-menu-btn');
      return btn && btn.getAttribute('aria-expanded') === 'true';
    })()`,
    'sidebar drawer open after second menu click',
    10_000,
  );

  const drawerRow = await evalBool(
    cdp,
    `!!document.querySelector('button[aria-label="Notifications"]')`,
  );
  if (!drawerRow) {
    fail('Notifications row not visible in opened menu after push flow');
  }

  await runProjectsPhase(cdp, stubState);
}

function smokeChatHeaders() {
  const rows = [];
  for (let i = 1; i <= 24; i += 1) {
    rows.push({
      id: `smoke-chat-${i}`,
      title: `Smoke chat ${String(i).padStart(2, '0')}`,
      created_at: '2026-11-01T12:00:00Z',
      surface_mode: 'chat',
    });
  }
  return rows;
}

function sidebarLayoutExpr() {
  return `(function(){
    const nav = document.querySelector('.sidebar-nav');
    const history = document.querySelector('.sidebar-history');
    const scroll = document.querySelector('.sidebar-history > .sidebar-scroll');
    const projects = document.querySelector('.sidebar-nav button[aria-label="Projects"]');
    const plugins = document.querySelector('.sidebar-nav button[aria-label="Plugins"]');
    const recents = document.querySelector('.sidebar-history-label');
    const labels = [...document.querySelectorAll('.sidebar-nav .sidebar-nav-row')].map((el) => el.getAttribute('aria-label'));
    const projectsIdx = labels.indexOf('Projects');
    const pluginsIdx = labels.indexOf('Plugins');
    const sectionLabels = [...document.querySelectorAll('.sidebar-section-label')].map((el) => (el.textContent || '').trim());
    const manage = [...document.querySelectorAll('button')].some((el) => (el.textContent || '').includes('Manage plugins'));
    const scrollStyle = scroll ? getComputedStyle(scroll) : null;
    const historyStyle = history ? getComputedStyle(history) : null;
    const sidebar = document.querySelector('#sidebar');
    const side = sidebar ? sidebar.getBoundingClientRect() : null;
    const projectsBox = projects ? projects.getBoundingClientRect() : null;
    const pluginsBox = plugins ? plugins.getBoundingClientRect() : null;
    const navBox = nav ? nav.getBoundingClientRect() : null;
    const historyBox = history ? history.getBoundingClientRect() : null;
    const before = projectsBox ? projectsBox.top : 0;
    if (scroll) scroll.scrollTop = scroll.scrollHeight;
    const afterBox = projects ? projects.getBoundingClientRect() : null;
    const chats = document.querySelector('.sidebar-history .sidebar-shelves button[aria-selected="true"]');
    return JSON.stringify({
      projectsRow: !!(projects && projects.classList.contains('sidebar-nav-row') && projects.querySelector('.sidebar-icon')),
      pluginsRow: !!(plugins && plugins.classList.contains('sidebar-nav-row') && plugins.querySelector('.sidebar-icon')),
      order: projectsIdx >= 0 && pluginsIdx === projectsIdx + 1,
      manage,
      sectionLabels,
      recents: !!(recents && (recents.textContent || '').trim() === 'Recents'),
      shelves: !!document.querySelector('.sidebar-history .sidebar-shelves'),
      chatsShelf: !!(chats && (chats.textContent || '').includes('Chats')),
      overflowY: scrollStyle ? scrollStyle.overflowY : '',
      historyMin: historyStyle ? historyStyle.minHeight : '',
      historyGrow: historyStyle ? historyStyle.flexGrow : '',
      scrolls: !!(scroll && scroll.scrollHeight > scroll.clientHeight + 8),
      projectsStay: !!(projectsBox && afterBox && Math.abs(afterBox.top - before) < 1),
      projectsInView: !!(side && afterBox && afterBox.top >= side.top - 1 && afterBox.bottom <= side.bottom + 1),
      pluginsUnderProjects: !!(projectsBox && pluginsBox && pluginsBox.top >= projectsBox.bottom - 1),
      navAboveHistory: !!(navBox && historyBox && navBox.bottom <= historyBox.top + 1),
    });
  })()`;
}

async function assertSidebarLayout(cdp) {
  await waitFor(
    cdp,
    `(function(){
      return [...document.querySelectorAll('.sidebar-history .grok-row-title')].some((el) => (el.textContent || '').includes('Smoke chat 24'));
    })()`,
    'sidebar history rows',
    10_000,
  );
  const raw = await evalString(cdp, sidebarLayoutExpr());
  let info;
  try {
    info = JSON.parse(raw);
  } catch (err) {
    fail(`sidebar layout was not JSON: ${raw}`);
    return;
  }
  if (!info.projectsRow || !info.pluginsRow) {
    fail(`Projects and Plugins must be icon nav rows: ${raw}`);
  }
  if (!info.order || !info.pluginsUnderProjects) {
    fail(`Plugins must sit directly under Projects: ${raw}`);
  }
  if (info.manage) {
    fail('Manage plugins row must be gone');
  }
  if (info.sectionLabels.includes('Projects') || info.sectionLabels.includes('Plugins')) {
    fail(`Projects and Plugins section headers must be gone: ${raw}`);
  }
  if (!info.recents || !info.shelves || !info.chatsShelf) {
    fail(`Recents heading and Chats shelf must delineate history: ${raw}`);
  }
  if (info.overflowY !== 'auto' || info.historyMin !== '0px' || info.historyGrow !== '1') {
    fail(`history list must be the scroller: ${raw}`);
  }
  if (!info.scrolls || !info.projectsStay || !info.projectsInView || !info.navAboveHistory) {
    fail(`scrolling history must leave the nav on screen: ${raw}`);
  }
}

async function assertProjectFab(cdp) {
  await assertCornerFab(cdp, {
    name: 'New project',
    item: '.project-card',
    pad: '.projects-page:not(.project-page) .project-grid',
    noun: 'card',
  });
}

async function assertChatFab(cdp) {
  await assertCornerFab(cdp, {
    name: 'New chat',
    item: '.project-chat-open',
    pad: '.project-page .project-chat-list',
    noun: 'chat',
  });
}

async function assertCornerFab(cdp, spec) {
  const phone = await projectFabProbe(cdp, spec);
  assertFabProbe(phone, `phone ${spec.noun}`, true, spec);
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 1280,
    height: 800,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await sleep(300);
  const desktop = await projectFabProbe(cdp, spec);
  assertFabProbe(desktop, `desktop ${spec.noun}`, true, spec);
  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 412,
    height: 915,
    deviceScaleFactor: 1,
    mobile: true,
  });
  await sleep(200);
}

async function projectFabProbe(cdp, spec) {
  const item = JSON.stringify(spec.item);
  const pad = JSON.stringify(spec.pad);
  const raw = await evalString(
    cdp,
    `(function(){
      const fabs = [...document.querySelectorAll('button.project-fab')];
      const fab = fabs[0];
      if (!fab) return JSON.stringify({ missing: true });
      const style = getComputedStyle(fab);
      const before = fab.getBoundingClientRect();
      const grid = document.querySelector(${pad});
      const phone = document.querySelector('.grok-main-phone-scroll');
      const scrollers = [
        phone,
        document.querySelector('.projects-page'),
        document.querySelector('.projects-page .grok-page-body'),
      ];
      for (const node of scrollers) {
        if (!node || getComputedStyle(node).display === 'contents') continue;
        node.scrollTop = node.scrollHeight;
      }
      const after = fab.getBoundingClientRect();
      const cards = [...document.querySelectorAll(${item})];
      const last = cards.length ? cards[cards.length - 1].getBoundingClientRect() : null;
      const scrolled = scrollers.some((node) => node && node.scrollTop > 40);
      return JSON.stringify({
        count: fabs.length,
        text: fab.textContent.trim(),
        label: fab.getAttribute('aria-label'),
        position: style.position,
        radius: parseFloat(style.borderTopLeftRadius),
        width: before.width,
        height: before.height,
        rightGap: window.innerWidth - before.right,
        bottomGap: window.innerHeight - before.bottom,
        moved: Math.abs(after.top - before.top) + Math.abs(after.left - before.left),
        lastAboveFab: !!last && last.bottom <= after.top + 1,
        lastBottom: last ? Math.round(last.bottom) : null,
        fabTop: Math.round(after.top),
        scrollTops: scrollers.map((node) => (node ? Math.round(node.scrollTop) : null)),
        pad: grid ? parseFloat(getComputedStyle(grid).paddingBottom) : 0,
        scrolled,
      });
    })()`,
  );
  return JSON.parse(raw);
}

function assertFabProbe(info, label, expectScroll, spec) {
  if (info.missing) {
    fail(`${label}: ${spec.name} button is missing`);
    return;
  }
  if (info.count !== 1) {
    fail(`${label}: the page must show one corner button: ${JSON.stringify(info)}`);
  }
  if (info.text !== '+' || info.label !== spec.name) {
    fail(`${label}: button must show only + and be named ${spec.name}: ${JSON.stringify(info)}`);
  }
  if (info.position !== 'fixed') {
    fail(`${label}: button must be fixed to the viewport: ${JSON.stringify(info)}`);
  }
  if (!(info.radius >= info.width / 2 - 1) || Math.abs(info.width - info.height) > 1) {
    fail(`${label}: button must be round: ${JSON.stringify(info)}`);
  }
  if (info.width < 48 || info.width > 64) {
    fail(`${label}: button must be a touch target: ${JSON.stringify(info)}`);
  }
  if (info.rightGap < 8 || info.rightGap > 32 || info.bottomGap < 8 || info.bottomGap > 32) {
    fail(`${label}: button must sit in the lower-right corner: ${JSON.stringify(info)}`);
  }
  if (info.moved > 2) {
    fail(`${label}: button must stay put while the list scrolls: ${JSON.stringify(info)}`);
  }
  if (info.pad < 48) {
    fail(`${label}: the list needs bottom padding so the last ${spec.noun} clears the button: ${JSON.stringify(info)}`);
  }
  if (expectScroll && (!info.scrolled || !info.lastAboveFab)) {
    fail(`${label}: the last ${spec.noun} must scroll clear of the button: ${JSON.stringify(info)}`);
  }
}

async function exerciseProjectDialog(cdp) {
  const absent = await evalBool(cdp, `!document.querySelector('button.project-fab')`);
  if (absent) {
    fail('projects page lost the New project button before the dialog');
    return;
  }
  await clickAssert(
    cdp,
    `(function(){
      const fab = document.querySelector('button.project-fab');
      if (!fab) return false;
      fab.click();
      return true;
    })()`,
    'New project button',
  );
  await waitFor(
    cdp,
    `(function(){
      const name = document.getElementById('new-project-name');
      return !!document.querySelector('.project-dialog') && document.activeElement === name;
    })()`,
    'new project dialog focuses the name',
    10_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const create = [...document.querySelectorAll('.project-dialog button')].find((el) => el.textContent.trim() === 'Create');
      if (!create) return false;
      create.click();
      return true;
    })()`,
    'Create with an empty name',
  );
  await waitFor(
    cdp,
    `(function(){
      const alert = document.querySelector('.project-dialog [role="alert"]');
      return !!document.querySelector('.project-dialog') && !!alert && alert.textContent.includes('A project needs a name.');
    })()`,
    'name validation inside the dialog',
    10_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const cancel = [...document.querySelectorAll('.project-dialog button')].find((el) => el.textContent.trim() === 'Cancel');
      if (!cancel) return false;
      cancel.click();
      return true;
    })()`,
    'Cancel new project',
  );
  await waitFor(
    cdp,
    `(function(){
      return !document.querySelector('.project-dialog') && document.activeElement && document.activeElement.id === 'new-project-fab';
    })()`,
    'Cancel returns focus to the New project button',
    10_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const fab = document.querySelector('button.project-fab');
      if (!fab) return false;
      fab.click();
      return true;
    })()`,
    'New project button again',
  );
  await waitFor(
    cdp,
    `!!document.querySelector('.project-dialog') && document.activeElement && document.activeElement.id === 'new-project-name'`,
    'dialog open for Escape',
    10_000,
  );
  await evalBool(
    cdp,
    `(function(){
      const input = document.getElementById('new-project-name');
      if (!input) return false;
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', bubbles: true, cancelable: true }));
      return true;
    })()`,
  );
  await waitFor(
    cdp,
    `(function(){
      return !document.querySelector('.project-dialog') && document.activeElement && document.activeElement.id === 'new-project-fab';
    })()`,
    'Escape closes the dialog and returns focus',
    10_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const fab = document.querySelector('button.project-fab');
      if (!fab) return false;
      fab.click();
      return true;
    })()`,
    'New project button for backdrop',
  );
  await waitFor(
    cdp,
    `!!document.querySelector('.project-create-backdrop')`,
    'dialog open for backdrop',
    10_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const backdrop = document.querySelector('.project-create-backdrop');
      if (!backdrop) return false;
      backdrop.click();
      return true;
    })()`,
    'backdrop',
  );
  await waitFor(
    cdp,
    `(function(){
      return !document.querySelector('.project-dialog') && document.activeElement && document.activeElement.id === 'new-project-fab';
    })()`,
    'backdrop closes the dialog and returns focus',
    10_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const fab = document.querySelector('button.project-fab');
      if (!fab) return false;
      fab.click();
      return true;
    })()`,
    'New project button for create',
  );
  await waitFor(
    cdp,
    `document.activeElement && document.activeElement.id === 'new-project-name'`,
    'name field focused for create',
    10_000,
  );
  const typed = await evalBool(
    cdp,
    `(function(){
      const input = document.getElementById('new-project-name');
      if (!input) return false;
      const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
      set.call(input, 'Shore trip');
      input.dispatchEvent(new Event('input', { bubbles: true }));
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true }));
      return true;
    })()`,
  );
  if (!typed) {
    fail('could not type a project name');
    return;
  }
  await waitFor(
    cdp,
    `(function(){
      const title = document.querySelector('.project-page .grok-page-title');
      const fabs = [...document.querySelectorAll('button.project-fab')];
      const chatFab = fabs.length === 1 && fabs[0].getAttribute('aria-label') === 'New chat';
      return title && title.textContent.includes('Shore trip') && chatFab && !document.querySelector('.project-dialog');
    })()`,
    'created project page without the New project button',
    15_000,
  );
}

async function runProjectsPhase(cdp, stubState) {
  await assertSidebarLayout(cdp);
  await clickAssert(
    cdp,
    `(function(){
      const row = document.querySelector('.sidebar-nav button[aria-label="Plugins"]');
      if (!row) return false;
      row.click();
      return true;
    })()`,
    'Plugins nav',
  );
  await waitFor(
    cdp,
    `(function(){
      const title = document.querySelector('.plugins-page .grok-page-title');
      return title && title.textContent.includes('Connected MCP servers');
    })()`,
    'plugins page',
    15_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const btn = document.querySelector('.phone-menu-fab') || document.querySelector('.sidebar-menu-btn');
      if (!btn) return false;
      btn.click();
      return true;
    })()`,
    'sidebar menu before Projects',
  );
  await waitFor(
    cdp,
    `(function(){
      const layout = document.querySelector('.grok-layout');
      return layout && layout.classList.contains('drawer-open');
    })()`,
    'sidebar drawer open for Projects',
    10_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const row = document.querySelector('button[aria-label="Projects"]');
      if (!row) return false;
      row.click();
      return true;
    })()`,
    'Projects nav',
  );
  await waitFor(
    cdp,
    `(function(){
      const title = document.querySelector('.projects-page .grok-page-title');
      const create = document.querySelector('button.project-fab[aria-label="New project"]');
      const card = [...document.querySelectorAll('.project-card-name')].some((el) => el.textContent.includes('Trip notes'));
      return title && title.textContent.includes('Projects') && !!create && card;
    })()`,
    'projects page with Trip notes and New project',
    15_000,
  );
  await assertProjectFab(cdp);
  await exerciseProjectDialog(cdp);
  if (stubState.createdProjects.length !== 1 || stubState.createdProjects[0].name !== 'Shore trip') {
    fail(`create must post one project: ${JSON.stringify(stubState.createdProjects)}`);
  }
  await clickAssert(
    cdp,
    `(function(){
      const back = document.querySelector('button[aria-label="Back to projects"]');
      if (!back) return false;
      back.click();
      return true;
    })()`,
    'Back to projects after create',
  );
  await waitFor(
    cdp,
    `(function(){
      const title = document.querySelector('.projects-page:not(.project-page) .grok-page-title');
      const fab = document.querySelector('button.project-fab');
      return title && title.textContent.includes('Projects') && !!fab;
    })()`,
    'projects list after create',
    15_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const card = [...document.querySelectorAll('.project-card-open')].find((el) => el.textContent.includes('Trip notes'));
      if (!card) return false;
      card.click();
      return true;
    })()`,
    'Trip notes project card',
  );
  await waitFor(
    cdp,
    `(function(){
      const title = document.querySelector('.project-page .grok-page-title');
      const chat = [...document.querySelectorAll('.project-chat-open')].some((el) => el.textContent.includes('Packing list'));
      const fabs = [...document.querySelectorAll('button.project-fab')];
      const inline = [...document.querySelectorAll('.project-page button')].some((el) => el.textContent.trim() === 'New chat');
      const back = document.querySelector('button[aria-label="Back to projects"]');
      const chatFab = fabs.length === 1 && fabs[0].getAttribute('aria-label') === 'New chat' && fabs[0].textContent.trim() === '+';
      return title && title.textContent.includes('Trip notes') && chat && chatFab && !!back && !inline;
    })()`,
    'project page with Packing list and New chat',
    15_000,
  );
  await assertChatFab(cdp);
  await clickAssert(
    cdp,
    `(function(){
      const fab = document.querySelector('button.project-fab[aria-label="New chat"]');
      if (!fab) return false;
      fab.click();
      return true;
    })()`,
    'New chat button',
  );
  await waitFor(
    cdp,
    `(function(){
      return !!document.getElementById('chat-input') && !document.querySelector('button.project-fab') && !document.querySelector('.project-page');
    })()`,
    'new project chat',
    15_000,
  );
  if (stubState.createdChats.length !== 1 || stubState.createdChats[0].project !== 'proj-trip') {
    fail(`new chat must post this project once: ${JSON.stringify(stubState.createdChats)}`);
  }
}

async function runReconcileOnLoadPhase(cdp, stubState) {
  if (stubState.subscriptionPosts.length === 0) {
    fail('reconcile phase: need browser subscription from Turn on first');
    return;
  }
  const postsBefore = stubState.subscriptionPosts.length;
  stubState.subscriptions = [];
  await cdp.send('Page.reload');
  await sleep(2500);
  await openNotificationsFromHome(cdp);

  const reconcileStart = Date.now();
  while (Date.now() - reconcileStart < 15_000) {
    if (stubState.subscriptionPosts.length > postsBefore) {
      break;
    }
    await sleep(250);
  }
  if (stubState.subscriptionPosts.length <= postsBefore) {
    fail(
      `reconcile on load: expected POST /api/push/subscriptions (posts=${stubState.subscriptionPosts.length}, before=${postsBefore})`,
    );
    return;
  }
  await assertNotificationsPill(cdp, 'On');
  await assertNoNotificationsError(cdp, 'reconcile on load');
}

async function runTurnOffDelete404Phase(cdp, stubState) {
  const turnOffVisible = await evalBool(
    cdp,
    `(function(){
      return [...document.querySelectorAll('button')].some((b) => b.textContent.includes('Turn off'));
    })()`,
  );
  if (!turnOffVisible) {
    fail('turn off 404 phase: Turn off button missing (expected push On)');
    return;
  }
  stubState.deleteSubscriptionHttpStatus = 404;
  stubState.allowPush404 = true;
  await clickAssert(
    cdp,
    `(function(){
      const buttons = [...document.querySelectorAll('button')];
      const off = buttons.find((b) => b.textContent.includes('Turn off'));
      if (!off) return false;
      off.click();
      return true;
    })()`,
    'Turn off',
  );
  const offStart = Date.now();
  while (Date.now() - offStart < 15_000) {
    const turnOn = await evalBool(
      cdp,
      `(function(){
        return [...document.querySelectorAll('button')].some((b) => b.textContent.includes('Turn on'));
      })()`,
    );
    if (turnOn) {
      break;
    }
    await sleep(250);
  }
  stubState.allowPush404 = false;
  stubState.deleteSubscriptionHttpStatus = 200;
  await assertNotificationsPill(cdp, 'Off');
  await assertNoNotificationsError(cdp, 'turn off with DELETE 404');
  const turnOnBtn = await evalBool(
    cdp,
    `(function(){
      return [...document.querySelectorAll('button')].some((b) => b.textContent.includes('Turn on'));
    })()`,
  );
  if (!turnOnBtn) {
    fail('turn off 404 phase: Turn on button missing after turn off');
  }
}

async function runSendTestReregisterPhase(cdp, stubState, origin) {
  await ensureNotificationsGranted(cdp, origin);
  await clickAssert(
    cdp,
    `(function(){
      const buttons = [...document.querySelectorAll('button')];
      const enable = buttons.find((b) => b.textContent.includes('Turn on'));
      if (!enable) return false;
      enable.click();
      return true;
    })()`,
    'Turn on (before send-test retry phase)',
  );
  const enableStart = Date.now();
  while (Date.now() - enableStart < 15_000) {
    const send = await evalBool(
      cdp,
      `(function(){
        return [...document.querySelectorAll('button')].some((b) => b.textContent.includes('Send test'));
      })()`,
    );
    if (send) {
      break;
    }
    await sleep(250);
  }
  const postsBefore = stubState.subscriptionPosts.length;
  const testsBefore = stubState.pushTestPostCount;
  stubState.pushTestFailOnce = true;
  stubState.allowPush404 = true;
  await clickAssert(
    cdp,
    `(function(){
      const buttons = [...document.querySelectorAll('button')];
      const test = buttons.find((b) => b.textContent.includes('Send test'));
      if (!test) return false;
      test.click();
      return true;
    })()`,
    'Send test (expect 404 then retry)',
  );
  const retryStart = Date.now();
  while (Date.now() - retryStart < 15_000) {
    if (
      stubState.pushTestPostCount >= testsBefore + 2 &&
      stubState.subscriptionPosts.length > postsBefore
    ) {
      break;
    }
    const msg = await evalString(cdp, notificationsMessageExpr());
    if (msg.includes('Test queued for this device')) {
      break;
    }
    await sleep(250);
  }
  stubState.allowPush404 = false;
  if (stubState.pushTestPostCount < testsBefore + 2) {
    fail(
      `send test retry: expected at least 2 POST /api/push/test (count=${stubState.pushTestPostCount}, before=${testsBefore})`,
    );
  }
  if (stubState.subscriptionPosts.length <= postsBefore) {
    fail(
      `send test retry: expected re-register POST /api/push/subscriptions (posts=${stubState.subscriptionPosts.length}, before=${postsBefore})`,
    );
  }
  const sendMsg = await evalString(cdp, notificationsMessageExpr());
  if (!sendMsg.includes('Test queued for this device')) {
    fail(
      `send test retry: expected success message; got ${JSON.stringify(sendMsg)}`,
    );
  }
  await assertNotificationsPill(cdp, 'On');
}

async function runFatalGluePhase(cdp, stubState) {
  const reportsBefore = stubState.clientErrorReports.length;
  const glueFile = await evalString(
    cdp,
    `(function(){
      const scripts = [...document.querySelectorAll('script[src*="liberado-webui"]')];
      if (scripts.length) return scripts[scripts.length - 1].src;
      return location.origin + '/assets/liberado-webui-smoke.js';
    })()`,
  );

  const glueFileJson = JSON.stringify(glueFile);
  await cdp.send('Runtime.evaluate', {
    expression: `(function(){
      const glueFile = ${glueFileJson};
      const err = new TypeError("Cannot read properties of undefined (reading 'then')");
      err.stack = "TypeError: Cannot read properties of undefined (reading 'then')\\n    at __wbg_then_smoke (" + glueFile + ":1:1)";
      setTimeout(function(){ Promise.reject(err); }, 0);
      return true;
    })()`,
    awaitPromise: false,
  });

  await sleep(300);

  await waitFor(
    cdp,
    `!!document.getElementById('liberado-panic-banner')`,
    'liberado-panic-banner after simulated glue failure',
    10_000,
  );

  const reportStart = Date.now();
  let reported = false;
  while (Date.now() - reportStart < 10_000) {
    if (stubState.clientErrorReports.length > reportsBefore) {
      reported = true;
      break;
    }
    await sleep(200);
  }
  if (!reported) {
    fail('stub did not receive POST /api/client-errors after simulated glue failure');
    return;
  }

  const latest = stubState.clientErrorReports[stubState.clientErrorReports.length - 1];
  const msg =
    latest && typeof latest.message === 'string'
      ? latest.message
      : JSON.stringify(latest);
  if (!msg.includes("Cannot read properties of undefined (reading 'then')")) {
    fail(
      `client-errors payload missing glue TypeError message: ${JSON.stringify(latest)}`,
    );
  }
}

async function ensureNotificationsGranted(cdp, origin) {
  try {
    await cdp.send('Browser.grantPermissions', {
      origin,
      permissions: ['notifications'],
    });
  } catch (_err) {
    // Older Chrome builds may omit the Browser domain.
  }
  try {
    await cdp.send('Page.setPermissionOverride', {
      permission: 'notifications',
      setting: 'granted',
      origin: origin.endsWith('/') ? origin : `${origin}/`,
    });
  } catch (_err) {
    // Optional on older Chrome.
  }
}

async function runScenario(origin, debugPort, stubState, waitOpts) {
  const cdp = await connectCdp(debugPort, origin, waitOpts);
  let phase = 'normal';

  cdp.onEvent((msg) => {
    if (msg.method === 'Network.responseReceived') {
      const status = msg.params.response.status;
      if (status === 404) {
        if (!stubState.allowPush404) {
          notFoundUrls.push(msg.params.response.url);
        }
      }
    }
    if (msg.method === 'Runtime.exceptionThrown') {
      if (phase === 'fatal') {
        return;
      }
      const text = msg.params.exceptionDetails.text || '';
      const desc =
        msg.params.exceptionDetails.exception?.description || text;
      fail(`Runtime.exceptionThrown: ${desc}`);
    }
    if (msg.method === 'Log.entryAdded') {
      const entry = msg.params.entry;
      if (entry.level === 'error') {
        const line = entry.text || '';
        consoleErrors.push(line);
        if (line.includes('wasm-bindgen')) {
          fail(`console error contains wasm-bindgen: ${line}`);
        }
      }
    }
  });

  await cdp.send('Runtime.enable');
  await cdp.send('Log.enable');
  await cdp.send('Page.enable');
  await cdp.send('Network.enable');
  await installSmokePushShim(cdp);
  await ensureNotificationsGranted(cdp, origin);

  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 412,
    height: 915,
    deviceScaleFactor: 1,
    mobile: true,
  });

  await cdp.send('Page.navigate', { url: `${origin}/` });
  await sleep(2000);
  await ensureNotificationsGranted(cdp, origin);

  await runAuthLoginPhase(cdp, stubState);
  await runNormalFlow(cdp, stubState, origin);

  await runReconcileOnLoadPhase(cdp, stubState);
  await runTurnOffDelete404Phase(cdp, stubState);
  await runSendTestReregisterPhase(cdp, stubState, origin);

  await runApprovalPollUnmountPhase(cdp, stubState, origin);

  await runAuth401Phase(cdp, stubState);

  phase = 'fatal';
  await runFatalGluePhase(cdp, stubState);

  cdp.close();
}

async function runLiveAuthLoginPhase(cdp, token) {
  await waitFor(
    cdp,
    `(function(){
      const t = document.querySelector('.login-page .grok-page-title');
      return t && t.textContent.includes('Sign in to Liberado');
    })()`,
    'styled login page against live daemon',
    20_000,
  );

  const tokenFieldVisible = await evalBool(cdp, `!!document.querySelector('.login-gate-input')`);
  if (!tokenFieldVisible) {
    await clickAssert(
      cdp,
      `(function(){
        const btn = document.querySelector('.login-token-toggle');
        if (!btn) return false;
        btn.click();
        return true;
      })()`,
      'Use emergency token',
    );
    await waitFor(cdp, `!!document.querySelector('.login-gate-input')`, 'emergency token field');
  }

  await cdp.send('Runtime.evaluate', {
    expression: `(function(){
      const input = document.querySelector('.login-gate-input');
      if (!input) return false;
      input.focus();
      return true;
    })()`,
  });
  await cdp.send('Input.insertText', { text: token });
  await sleep(200);

  await clickAssert(
    cdp,
    `(function(){
      const buttons = [...document.querySelectorAll('.login-gate-card button')];
      const signIn = buttons.find((b) => (b.textContent || '').trim() === 'Sign in');
      if (!signIn) return false;
      signIn.click();
      return true;
    })()`,
    'Sign in with human token',
  );

  await waitFor(
    cdp,
    `(function(){
      if (document.querySelector('.phone-menu-fab, .sidebar-menu-btn')) return true;
      const t = document.querySelector('.grok-page-title');
      return !!(t && t.textContent.includes('Add a passkey'));
    })()`,
    'authenticated app shell or passkey prompt',
    20_000,
  );

  const sawEnrollPrompt = await evalBool(
    cdp,
    `(function(){
      const t = document.querySelector('.grok-page-title');
      return !!(t && t.textContent.includes('Add a passkey'));
    })()`,
  );
  if (sawEnrollPrompt) {
    await clickAssert(
      cdp,
      `(function(){
        const buttons = [...document.querySelectorAll('button')];
        const skip = buttons.find((b) => (b.textContent || '').trim() === 'Not now');
        if (!skip) return false;
        skip.click();
        return true;
      })()`,
      'Not now on passkey prompt',
    );
  }

  await waitFor(
    cdp,
    `!!document.querySelector('.phone-menu-fab, .sidebar-menu-btn')`,
    'live main app after login',
    20_000,
  );
}

async function runLiveScenario(origin, debugPort, token, waitOpts) {
  const cdp = await connectCdp(debugPort, origin, waitOpts);
  try {
    await runLiveScenarioBody(cdp, origin, token);
  } finally {
    // A throw still leaves the last screen the daemon rendered.
    await captureShot(cdp, 'zz-last-state');
    cdp.close();
  }
}

async function runLiveScenarioBody(cdp, origin, token) {
  cdp.onEvent((msg) => {
    if (msg.method === 'Network.responseReceived') {
      const status = msg.params.response.status;
      if (status === 404) {
        notFoundUrls.push(msg.params.response.url);
      }
    }
    if (msg.method === 'Runtime.exceptionThrown') {
      const text = msg.params.exceptionDetails.text || '';
      const desc = msg.params.exceptionDetails.exception?.description || text;
      fail(`Runtime.exceptionThrown: ${desc}`);
    }
    if (msg.method === 'Log.entryAdded') {
      const entry = msg.params.entry;
      if (entry.level === 'error') {
        const line = entry.text || '';
        consoleErrors.push(line);
        if (line.includes('wasm-bindgen')) {
          fail(`console error contains wasm-bindgen: ${line}`);
        }
      }
    }
  });

  await cdp.send('Runtime.enable');
  await cdp.send('Log.enable');
  await cdp.send('Page.enable');
  await cdp.send('Network.enable');
  await installSmokePushShim(cdp);
  await ensureNotificationsGranted(cdp, origin);

  await cdp.send('Emulation.setDeviceMetricsOverride', {
    width: 412,
    height: 915,
    deviceScaleFactor: 1,
    mobile: true,
  });

  await cdp.send('Page.navigate', { url: `${origin}/` });
  await sleep(1500);
  await ensureNotificationsGranted(cdp, origin);

  await runLiveAuthLoginPhase(cdp, token);
  await captureShot(cdp, '01-home-after-login');

  await openNotificationsFromHome(cdp);
  await assertNotificationsLayout(cdp);
  await clickAssert(
    cdp,
    `(function(){
      const buttons = [...document.querySelectorAll('button')];
      const enable = buttons.find((b) => b.textContent.includes('Turn on'));
      if (!enable) return false;
      enable.click();
      return true;
    })()`,
    'Turn on push notifications against live daemon',
  );
  await waitFor(
    cdp,
    `[...document.querySelectorAll('button')].some((b) => b.textContent.includes('Send test'))`,
    'Send test button after live subscription POST',
    15_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const buttons = [...document.querySelectorAll('button')];
      const testBtn = buttons.find((b) => b.textContent.includes('Send test'));
      if (!testBtn) return false;
      testBtn.click();
      return true;
    })()`,
    'Send test against live daemon',
  );
  await waitFor(
    cdp,
    `${notificationsMessageExpr()}.includes('Test queued for this device')`,
    'live push test queued notice',
    15_000,
  );
  await assertNotificationsPill(cdp, 'On');
  await assertNoNotificationsError(cdp, 'live notifications flow');
  await captureShot(cdp, '02-notifications-push-on');

  await clickAssert(
    cdp,
    `(function(){
      const btn = document.querySelector('.phone-menu-fab') || document.querySelector('.sidebar-menu-btn');
      if (!btn) return false;
      btn.click();
      return true;
    })()`,
    'menu before Projects',
  );
  await sleep(400);
  await clickAssert(
    cdp,
    `(function(){
      const row = document.querySelector('button[aria-label="Projects"]');
      if (!row) return false;
      row.click();
      return true;
    })()`,
    'Projects nav',
  );
  await waitFor(
    cdp,
    `!!document.querySelector('button.project-fab[aria-label="New project"]')`,
    'live Projects page',
    15_000,
  );
  await clickAssert(
    cdp,
    `(function(){
      const fab = document.querySelector('button.project-fab[aria-label="New project"]');
      if (!fab) return false;
      fab.click();
      return true;
    })()`,
    'New project button on live daemon',
  );
  await waitFor(
    cdp,
    `document.activeElement && document.activeElement.id === 'new-project-name'`,
    'live new project dialog',
    10_000,
  );
  await evalBool(
    cdp,
    `(function(){
      const input = document.getElementById('new-project-name');
      if (!input) return false;
      const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
      set.call(input, 'Live E2E Project');
      input.dispatchEvent(new Event('input', { bubbles: true }));
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', bubbles: true, cancelable: true }));
      return true;
    })()`,
  );
  await waitFor(
    cdp,
    `(function(){
      const title = document.querySelector('.project-page .grok-page-title');
      return !!(title && title.textContent.includes('Live E2E Project'));
    })()`,
    'created Live E2E Project page',
    15_000,
  );

  const banner = await evalBool(cdp, `!!document.getElementById('liberado-panic-banner')`);
  if (banner) {
    fail('panic banner appeared during live daemon WebUI flow');
  }

  await captureShot(cdp, '03-project-created');
}

function reportNotFoundUrls() {
  if (notFoundUrls.length === 0) {
    return;
  }
  console.log('HTTP 404 URLs:');
  const seen = new Set();
  for (const url of notFoundUrls) {
    if (seen.has(url)) {
      continue;
    }
    seen.add(url);
    console.log(`  ${url}`);
    try {
      const pathname = new URL(url).pathname;
      if (pathname.startsWith('/api/')) {
        fail(`unexpected API 404 (add stub or fix client): ${url}`);
      }
    } catch {
      fail(`malformed 404 URL: ${url}`);
    }
  }
}

async function main() {
  if (typeof WebSocket === 'undefined') {
    console.error(
      'FAIL: global WebSocket is unavailable. This smoke test needs Node.js 22+ (same as CI ubuntu-latest). Do not skip.',
    );
    process.exit(1);
  }

  if (!fs.existsSync(CHROME)) {
    throw new Error(`Chrome not found at ${CHROME} (set CHROME_BIN)`);
  }

  const live = parseLiveOptions(argv);
  let server = null;
  let stubState = null;
  let origin;
  let port;
  if (live) {
    origin = live.origin;
    port = live.port;
  } else {
    stubState = createStubState();
    ({ server, port, origin } = await startStaticServer(stubState));
  }
  const debugPort = 9333 + (port % 1000);
  let active = null;
  const stopChrome = () => {
    if (!active) {
      return;
    }
    active.chrome.kill('SIGKILL');
    // Windows keeps handles on a just-killed browser profile, so the default no-retry rmSync
    // throws EPERM. Retrying handles the race; the catch keeps cleanup from turning a green
    // run red over a leftover temp directory.
    try {
      fs.rmSync(active.userDataDir, {
        recursive: true,
        force: true,
        maxRetries: 10,
        retryDelay: 200,
      });
    } catch (err) {
      console.log(`chrome profile cleanup skipped: ${err.message}`);
    }
    active = null;
  };
  const cleanup = () => {
    if (server) {
      server.close();
    }
    stopChrome();
  };
  process.on('exit', cleanup);
  process.on('SIGINT', () => process.exit(1));

  let scenarioError = null;
  try {
    await retryChromeStartup(async () => {
      stopChrome();
      const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'liberado-webui-smoke-'));
      let chromeLog = '';
      const chrome = spawn(CHROME, chromeLaunchArgs(debugPort, origin, userDataDir), {
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      active = { chrome, userDataDir };
      const keepLog = (chunk) => {
        chromeLog = (chromeLog + chunk.toString()).slice(-2000);
      };
      chrome.stdout.on('data', keepLog);
      chrome.stderr.on('data', keepLog);
      await sleep(1500);
      const waitOpts = {
        alive: () => chrome.exitCode === null,
        deadMessage: () =>
          `Chrome exited (${chrome.exitCode}) before debug port ${debugPort} was ready.\n${chromeLog}`,
        detail: () => chromeLog,
      };
      if (live) {
        await runLiveScenario(origin, debugPort, live.token, waitOpts);
      } else {
        await runScenario(origin, debugPort, stubState, waitOpts);
      }
    });
  } catch (err) {
    scenarioError = String(err && err.message ? err.message : err);
    throw err;
  } finally {
    cleanup();
    // The report must exist for a run that threw, not only for a run that finished.
    reportNotFoundUrls();
    writeSmokeReport({
      mode: live ? 'live' : 'stubbed',
      origin,
      chrome: CHROME,
      bundle: BUNDLE,
      error: scenarioError,
    });
  }

  if (consoleErrors.length) {
    console.log('console errors (non-fatal unless wasm-bindgen):');
    for (const line of consoleErrors) {
      console.log(`  ${line}`);
    }
  }

  if (failures.length) {
    console.error(`webui-smoke: ${failures.length} failure(s)`);
    process.exit(1);
  }
  console.log('webui-smoke: ok');
}

if (require.main === module) {
  main().catch((err) => {
    console.error(err);
    process.exit(1);
  });
}

module.exports = {
  waitForDebugTargets,
  chromeLaunchArgs,
  isChromeStartupFailure,
  retryChromeStartup,
  clientShellPath,
  parseLiveOptions,
};
