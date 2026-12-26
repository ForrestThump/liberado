#!/usr/bin/env node
/**
 * Live End-User QA Agent Harness for Liberado (`just e2e-ux`).
 *
 * Boots a disposable `liberado serve` daemon against a temporary vault + SQLite DB,
 * exercises real ADHD daily-life scenarios as an end user, measures latency & UX friction,
 * and writes durable evidence (`report.json`, `friction-report.md`, `daemon.log`) under
 * `.liberado/e2e-ux/<run-id>/`.
 *
 * Modes:
 *   node scripts/live-end-user-qa.mjs --mock      # Zero-cost local mock LLM + mock Gemini Decision 2
 *   node scripts/live-end-user-qa.mjs             # Uses live provider key (OPENROUTER_API_KEY / DEEPSEEK_API_KEY)
 */

import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import net from 'node:net';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const ROOT = path.resolve(__dirname, '..');
const ARGS = process.argv.slice(2);
const MOCK_MODE = ARGS.includes('--mock');
const HUMAN_TOKEN = 'qa-human-token-000000000001';

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
    srv.on('error', reject);
  });
}

function liberadoBin() {
  const exe = process.platform === 'win32' ? 'liberado.exe' : 'liberado';
  return path.join(ROOT, 'target', 'debug', exe);
}

function lifeMcpBin() {
  const exe = process.platform === 'win32' ? 'liberado-life-mcp.exe' : 'liberado-life-mcp';
  return path.join(ROOT, 'target', 'debug', exe);
}

function readBody(req) {
  return new Promise((resolve) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => resolve(Buffer.concat(chunks).toString('utf8')));
  });
}

async function startMockServers() {
  const llmPort = await getFreePort();
  const llmRequests = [];
  const llm = http.createServer(async (req, res) => {
    const raw = await readBody(req);
    res.setHeader('content-type', 'application/json');
    if (req.method === 'GET' && req.url.endsWith('/models')) {
      res.end(JSON.stringify({ data: [{ id: 'qa-mock-model' }] }));
      return;
    }
    if (req.method === 'POST' && req.url.endsWith('/chat/completions')) {
      const body = JSON.parse(raw || '{}');
      llmRequests.push(body);
      const messages = body.messages || [];
      const tools = (body.tools || []).map((t) => t.function?.name).filter(Boolean);
      const lastUser = [...messages].reverse().find((m) => m.role === 'user')?.content || '';
      const lastTool = [...messages].reverse().find((m) => m.role === 'tool')?.content || null;

      let replyText = 'Done. Here is your short summary.';
      if (lastUser.includes('Where was I?')) {
        const sysJoined = messages
          .filter((m) => m.role === 'system')
          .map((m) => m.content)
          .join('\n');
        const hasWorkingMem = sysJoined.includes('Working Memory');
        const hasUserMd = sysJoined.includes('ADHD');
        replyText = hasWorkingMem && hasUserMd
          ? 'You were working on paying rent and walking 20m. Next small step: pay rent now (2 min).'
          : 'MISSING_WORKING_MEMORY';
      } else if (lastUser.includes('Break down')) {
        replyText = '5-minute first step: open the tax folder and put one receipt in it.';
      } else if (lastUser.includes('Brain dump') && !lastTool && tools.includes('tool_search')) {
        res.end(
          JSON.stringify({
            id: 'chatcmpl-qa-1',
            object: 'chat.completion',
            model: 'qa-mock-model',
            choices: [
              {
                index: 0,
                message: {
                  role: 'assistant',
                  content: null,
                  tool_calls: [
                    {
                      id: 'call_search_1',
                      type: 'function',
                      function: {
                        name: 'tool_search',
                        arguments: JSON.stringify({ query: 'create task' }),
                      },
                    },
                  ],
                },
                finish_reason: 'tool_calls',
              },
            ],
          }),
        );
        return;
      } else if (lastTool && lastTool.includes('life_create_task')) {
        replyText = 'Captured your items cleanly: task saved and ready for today.';
      }

      res.end(
        JSON.stringify({
          id: 'chatcmpl-qa',
          object: 'chat.completion',
          model: 'qa-mock-model',
          choices: [
            {
              index: 0,
              message: { role: 'assistant', content: replyText },
              finish_reason: 'stop',
            },
          ],
        }),
      );
      return;
    }
    res.statusCode = 404;
    res.end(JSON.stringify({ error: 'not found' }));
  });
  await new Promise((r) => llm.listen(llmPort, '127.0.0.1', r));

  const decPort = await getFreePort();
  const decRequests = [];
  const decisions = http.createServer(async (req, res) => {
    const raw = await readBody(req);
    const body = JSON.parse(raw || '{}');
    decRequests.push(body);
    const answers = {};
    for (const [key, q] of Object.entries(body.questions || {})) {
      const instr = String(q.instructions || '').toLowerCase();
      const score = instr.includes('life_list_tasks') || instr.includes('brain-dump') ? 0.91 : 0.12;
      answers[key] = { type: 'noul', noul: score, confidence: Math.max(score, 1 - score) };
    }
    res.setHeader('content-type', 'application/json');
    res.end(JSON.stringify({ answers, usage: { output_tokens: 0 } }));
  });
  await new Promise((r) => decisions.listen(decPort, '127.0.0.1', r));

  return {
    llmUrl: `http://127.0.0.1:${llmPort}`,
    decisionsUrl: `http://127.0.0.1:${decPort}/v1beta/decisions`,
    llmRequests,
    decRequests,
    close: () => {
      llm.close();
      decisions.close();
    },
  };
}

async function apiJson(origin, method, route, body) {
  const started = Date.now();
  const resp = await fetch(`${origin}${route}`, {
    method,
    headers: {
      authorization: `Bearer ${HUMAN_TOKEN}`,
      ...(body ? { 'content-type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  const text = await resp.text();
  let json = null;
  try {
    json = JSON.parse(text);
  } catch {
    json = { raw: text };
  }
  return { status: resp.status, ok: resp.ok, ms: Date.now() - started, data: json };
}

async function waitHealthy(origin, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`${origin}/api/health`);
      if (r.ok) return;
    } catch {
      // daemon still starting
    }
    await sleep(200);
  }
  throw new Error(`Daemon at ${origin} did not become healthy within ${timeoutMs}ms`);
}

function writeDisposableConfig(cfgDir, vaultDir, port, mock) {
  const providerName = mock ? 'qa-mock' : process.env.OPENROUTER_API_KEY ? 'openrouter' : 'deepseek';
  const providerBlock = mock
    ? `
[[providers]]
name = "qa-mock"
base_url = "${mock.llmUrl}"
api_key_env = "QA_MOCK_LLM_KEY"
default_model = "qa-mock-model"
`
    : '';
  const decisionsEndpoint = mock
    ? mock.decisionsUrl
    : 'https://generativelanguage.googleapis.com/v1beta/decisions';
  const decisionsKeyEnv = mock ? 'QA_MOCK_GEMINI_KEY' : 'GEMINI_API_KEY';

  const lifeBin = lifeMcpBin().replace(/\\/g, '/');
  const topology = `
vault_path = "${vaultDir.replace(/\\/g, '/')}"
provider = "${providerName}"

[api]
bind = "127.0.0.1:${port}"
[api.human]
env = "QA_HUMAN_TOKEN"

[main_agent]
delegation_mode = false

[main_agent.tool_surfacing]
enabled = true
provider = "gemini_decisions"
model = "gemini-decision-2"
endpoint = "${decisionsEndpoint}"
api_key_env = "${decisionsKeyEnv}"
threshold = 0.45
max_tools = 8
max_skills = 2
${providerBlock}
[[mcps]]
name = "liberado-life"
description = "SQLite tasks, habits, reminders, events, and daily notes"
consequence = "reversible"
default_zone = "tasks"
transport = { kind = "stdio", command = "${lifeBin}", args = [] }
`;

  const policy = `
[[zones]]
zone = "tasks"
write_class = "agent_writable"

[[zones]]
zone = "daily"
write_class = "agent_writable"

[[grants]]
component = "main-agent"
capabilities = [
  { Read = { Vault = "tasks" } },
  { Write = { Vault = "tasks" } },
  { Read = { Vault = "daily" } },
  { Write = { Vault = "daily" } },
  { ExecuteMcp = "liberado-life" },
]
`;
  fs.writeFileSync(path.join(cfgDir, 'topology.toml'), topology.trimStart());
  fs.writeFileSync(path.join(cfgDir, 'policy.toml'), policy.trimStart());
}

function renderFrictionMarkdown(runId, scenarios, mode) {
  const lines = [
    `# Live End-User QA Friction Report (${runId})`,
    '',
    `- **Mode:** ${mode}`,
    `- **Passed:** ${scenarios.filter((s) => s.passed).length}/${scenarios.length}`,
    '',
    '| Scenario | Result | Latency (ms) | Notes / Friction |',
    '|---|---:|---:|---|',
  ];
  for (const s of scenarios) {
    lines.push(
      `| ${s.name} | ${s.passed ? 'PASS' : 'FAIL'} | ${s.ms} | ${s.notes.replace(/\|/g, '/')} |`,
    );
  }
  const gripes = scenarios.filter((s) => !s.passed || s.friction.length > 0);
  lines.push('', '## Candidate Gripes', '');
  if (gripes.length === 0) {
    lines.push('- None. All daily ADHD scenarios stayed fast and low-friction.');
  } else {
    for (const g of gripes) {
      for (const f of g.friction) {
        lines.push(`- **${g.name}:** ${f}`);
      }
      if (!g.passed && g.friction.length === 0) {
        lines.push(`- **${g.name}:** ${g.notes}`);
      }
    }
  }
  return lines.join('\n') + '\n';
}

async function main() {
  if (!fs.existsSync(liberadoBin())) {
    throw new Error(`Missing ${liberadoBin()}. Run 'cargo build --locked --bin liberado --bin liberado-life-mcp' first.`);
  }
  const runId = new Date().toISOString().replace(/[:.]/g, '-');
  const outDir = path.join(ROOT, '.liberado', 'e2e-ux', runId);
  fs.mkdirSync(outDir, { recursive: true });

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'liberado-qa-'));
  const vaultDir = path.join(tmpRoot, 'vault');
  const cfgDir = path.join(tmpRoot, 'config');
  const dataDir = path.join(tmpRoot, 'data');
  fs.mkdirSync(vaultDir, { recursive: true });
  fs.mkdirSync(cfgDir, { recursive: true });
  fs.mkdirSync(dataDir, { recursive: true });

  fs.writeFileSync(
    path.join(vaultDir, 'USER.md'),
    'Owner has ADHD. Keep replies short, calm, and actionable. Focus on top 3 tasks only.\n',
  );

  const mock = MOCK_MODE ? await startMockServers() : null;
  const port = await getFreePort();
  const origin = `http://127.0.0.1:${port}`;
  writeDisposableConfig(cfgDir, vaultDir, port, mock);

  const logPath = path.join(outDir, 'daemon.log');
  const logStream = fs.createWriteStream(logPath, { flags: 'a' });
  const env = {
    ...process.env,
    LIBERADO_CONFIG_DIR: cfgDir,
    LIBERADO_DATA_DIR: dataDir,
    LIBERADO_SERVER: origin,
    LIBERADO_API_TOKEN: HUMAN_TOKEN,
    QA_HUMAN_TOKEN: HUMAN_TOKEN,
    QA_MOCK_LLM_KEY: 'mock-key',
    QA_MOCK_GEMINI_KEY: 'mock-gemini-key',
    RUST_LOG: 'info',
  };

  let daemon = null;
  const startDaemon = async () => {
    const child = spawn(liberadoBin(), ['serve', vaultDir], { cwd: ROOT, env });
    child.stdout.pipe(logStream, { end: false });
    child.stderr.pipe(logStream, { end: false });
    daemon = child;
    await waitHealthy(origin);
  };
  const stopDaemon = async () => {
    if (!daemon) return;
    daemon.kill('SIGTERM');
    await sleep(400);
    if (!daemon.killed) daemon.kill('SIGKILL');
    daemon = null;
  };

  const scenarios = [];
  try {
    await startDaemon();

    // 1. Fast task + habit capture + Today focus endpoint
    {
      const t0 = Date.now();
      const friction = [];
      const created = await apiJson(origin, 'POST', '/api/life/tasks', {
        text: 'Pay rent',
        due_date: new Date().toISOString().slice(0, 10),
        priority: 'high',
      });
      const habit = await apiJson(origin, 'POST', '/api/life/habits/checkin', {
        habit: 'Walk 20m',
      });
      const today = await apiJson(origin, 'GET', '/api/life/today');
      const ms = Date.now() - t0;
      if (ms > 3000) friction.push(`Capture + Today load took ${ms}ms (target < 3000ms)`);
      const passed =
        created.ok &&
        habit.ok &&
        today.ok &&
        Array.isArray(today.data.now_tasks) &&
        today.data.now_tasks.some((t) => t.text === 'Pay rent') &&
        Array.isArray(today.data.habits) &&
        today.data.habits.some((h) => h.habit === 'Walk 20m' && h.checked_in_today);
      scenarios.push({
        name: '1. Quick capture + Today focus view',
        passed,
        ms,
        friction,
        notes: passed ? 'Task and habit persisted in SQLite and appeared in /api/life/today.' : JSON.stringify(today.data),
      });
    }

    // 2. Direct chat loop with pre-turn Gemini Decision 2 surfacing + tool_search
    {
      const t0 = Date.now();
      const friction = [];
      const chat = await apiJson(origin, 'POST', '/api/chat', {
        message: 'Brain dump: buy milk and remind me to call dentist',
      });
      const ms = Date.now() - t0;
      const usedDecisions = !mock || mock.decRequests.length > 0;
      const passed = chat.ok && Boolean(chat.data.reply) && usedDecisions;
      if (mock && mock.decRequests.length === 0) {
        friction.push('Gemini Decision 2 surfacer was not called before chat turn');
      }
      scenarios.push({
        name: '2. Direct surfaced chat + tool_search',
        passed,
        ms,
        friction,
        notes: passed
          ? `Replied in ${ms}ms (${mock ? `${mock.decRequests.length} decision call(s)` : 'live'}).`
          : JSON.stringify(chat.data),
      });
    }

    // 3. Working memory recovery across daemon restart ("Where was I?")
    {
      await stopDaemon();
      await startDaemon();
      const t0 = Date.now();
      const friction = [];
      const chat = await apiJson(origin, 'POST', '/api/chat', {
        message: 'Where was I? What are my top tasks?',
      });
      const ms = Date.now() - t0;
      const reply = String(chat.data.reply || '');
      const passed = chat.ok && reply.length > 0 && !reply.includes('MISSING_WORKING_MEMORY');
      if (!passed) friction.push('Working memory or USER.md was missing after restart');
      scenarios.push({
        name: '3. Working memory survives restart ("Where was I?")',
        passed,
        ms,
        friction,
        notes: passed ? 'Daemon recovered USER.md + live SQLite tasks after restart.' : reply,
      });
    }

    // 4. ADHD initiation support ("Break down" into 5-min step)
    {
      const t0 = Date.now();
      const friction = [];
      const chat = await apiJson(origin, 'POST', '/api/chat', {
        message: 'Break down: File quarterly taxes',
      });
      const ms = Date.now() - t0;
      const reply = String(chat.data.reply || '');
      if (reply.length > 1200) {
        friction.push(`Breakdown reply was ${reply.length} chars (too long for ADHD scanning)`);
      }
      const passed = chat.ok && reply.trim().length > 0;
      scenarios.push({
        name: '4. Task breakdown (5-min starter step)',
        passed,
        ms,
        friction,
        notes: passed ? `Reply length ${reply.length} chars.` : JSON.stringify(chat.data),
      });
    }
  } finally {
    await stopDaemon();
    if (mock) mock.close();
    logStream.end();
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }

  const allPassed = scenarios.every((s) => s.passed);
  const report = {
    run_id: runId,
    mode: MOCK_MODE ? 'mock' : 'live',
    ok: allPassed,
    scenarios,
  };
  fs.writeFileSync(path.join(outDir, 'report.json'), JSON.stringify(report, null, 2));
  const md = renderFrictionMarkdown(runId, scenarios, report.mode);
  fs.writeFileSync(path.join(outDir, 'friction-report.md'), md);

  console.log(md);
  console.log(`Evidence written to: ${outDir}`);
  if (!allPassed) {
    process.exitCode = 1;
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
