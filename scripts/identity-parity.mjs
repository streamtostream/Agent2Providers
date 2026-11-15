#!/usr/bin/env node
/**
 * WorkBuddy 身份对表脚本：本仓常量 ↔ 官方更新源 ↔ 参考实现（magpie 插件）。
 *
 * ── 为什么要有它 ────────────────────────────────────────────
 * WorkBuddy 的身份值（app 版本 / 内置 CLI 版本 / UA 形态 / 平台参数）跟着官方
 * 客户端发版走，官方一个月能发好几版，本仓靠人手对表必然落后 —— 2026-11-16
 * 那次对表就把国内版从 5.5.x 追到 5.11.3、国际版从 5.8.4 追到 5.9.4。这个脚本
 * 把「落后」变成一次非零退出，而不是下一次人工考古。
 *
 * ── 三个数据源 ──────────────────────────────────────────────
 *   1. 本仓常量    crates/providers/src/workbuddy_shared/endpoints.rs（两版身份）
 *                  crates/providers/src/providers/workbuddy/growth/*（上报指纹）
 *   2. 官方更新源  GET <host>/v2/update?platform=workbuddy-win32-x64-user
 *                  —— 只有 app 版本，CLI 版本要解安装包（见 endpoints.rs 注释）
 *   3. 参考实现    npm @magpie-community/opencode-workbuddy-auth 的 SITES
 *                  —— unpkg 直取源码，不落盘
 *
 * ── 判定口径 ────────────────────────────────────────────────
 *   ERROR（退出码 1）＝本仓与官方更新源不一致，或本仓内部自相矛盾
 *                      （对话链路 / 上报链路 / UA 形态三处对不上同一个账号）
 *   INFO             ＝本仓与参考实现不同步 —— 参考实现自己也会落后于更新源
 *                      （2026-11-16 实测它还停在 5.9.3），不算错，只提示
 *   WARN             ＝某个源没取到（离线跑用 --offline，--strict 把 WARN 也算失败）
 *
 * ── 用法 ────────────────────────────────────────────────────
 *   node scripts/identity-parity.mjs [--offline] [--strict]
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const OFFLINE = process.argv.includes("--offline");
const STRICT = process.argv.includes("--strict");
const TIMEOUT_MS = 15_000;

const errors = [];
const infos = [];
const warns = [];
const rows = [];

const read = (p) => fs.readFileSync(path.join(ROOT, p), "utf8");

// ── 1. 本仓常量 ────────────────────────────────────────────────
const endpointsSrc = read("crates/providers/src/workbuddy_shared/endpoints.rs");
const growthSrc = read("crates/providers/src/providers/workbuddy/growth/mod.rs");
const eventsSrc = read("crates/providers/src/providers/workbuddy/growth/events.rs");

function constStr(src, name) {
  const m = src.match(new RegExp(`pub const ${name}: &str = "([^"]*)"`));
  if (!m) throw new Error(`常量 ${name} 没找到`);
  return m[1];
}

function edition(name) {
  const m = endpointsSrc.match(
    new RegExp(`const EDITION_${name}: EditionInfo = EditionInfo \\{([\\s\\S]*?)\\n\\};`),
  );
  if (!m) throw new Error(`EDITION_${name} 没找到`);
  const body = m[1];
  const raw = (f) => body.match(new RegExp(`\\b${f}:\\s*([^,\\n]+)`))?.[1]?.trim().replace(/^"|"$/g, "");
  // 字段可能是常量引用（client_version: WORKBUDDY_CLIENT_VERSION），要解一层
  const resolve = (v) => (v && /^[A-Z][A-Z0-9_]*$/.test(v) ? constStr(endpointsSrc, v) : v);
  return {
    id: name.toLowerCase(),
    platform: raw("platform"),
    ua_platform: raw("ua_platform"),
    product_name: raw("product_name"),
    client_version: resolve(raw("client_version")),
    cli_version: resolve(raw("cli_version")),
    chat_ide_version: resolve(raw("chat_ide_version")),
    chat_ua: raw("chat_ua"),
  };
}

const cn = edition("CN");
const intl = edition("INTL");
const desktopUa = constStr(growthSrc, "DESKTOP_UA");
const fingerprint = eventsSrc.match(/fn desktop_fingerprint[\s\S]*?\n\}/)?.[0] ?? "";
const fpIdeVersion = fingerprint.match(/"ideVersion":\s*"([^"]+)"/)?.[1];
const fpExtVersion = fingerprint.match(/"extVersion":\s*"([^"]+)"/)?.[1];
const platformDoc = endpointsSrc.match(/"query":\s*\{\s*"platform":\s*"([^"]+)"/)?.[1];

// ── 2. 官方更新源 / 3. 参考实现（联网部分）────────────────────
async function feedVersion(host) {
  const url = `https://${host}/v2/update?platform=workbuddy-win32-x64-user`;
  const res = await fetch(url, { signal: AbortSignal.timeout(TIMEOUT_MS) });
  if (!res.ok) throw new Error(`${host} HTTP ${res.status}`);
  const json = await res.json();
  const full = json.version ?? "";
  return { full, short: full.split(".").slice(0, 3).join(".") };
}

async function magpieSites() {
  const url = "https://unpkg.com/@magpie-community/opencode-workbuddy-auth@latest/index.mjs";
  const res = await fetch(url, { signal: AbortSignal.timeout(TIMEOUT_MS) });
  if (!res.ok) throw new Error(`unpkg HTTP ${res.status}`);
  const text = await res.text();
  const block = (key) => text.match(new RegExp(`${key}:\\s*\\{[\\s\\S]*?\\n  \\},`))?.[0] ?? "";
  const pick = (b, f) => b.match(new RegExp(`\\b${f}:\\s*"([^"]+)"`))?.[1];
  const cnBlock = block("workbuddy");
  const intlBlock = block('"workbuddy-ai"');
  return {
    cn: { app: pick(cnBlock, "app"), cli: pick(cnBlock, "cli"), runtime: pick(cnBlock, "runtime") },
    intl: { app: pick(intlBlock, "app"), cli: pick(intlBlock, "cli"), runtime: pick(intlBlock, "runtime") },
  };
}

let feeds = {};
let magpie = null;
if (!OFFLINE) {
  for (const [key, host] of [["cn", "copilot.tencent.com"], ["intl", "www.workbuddy.ai"]]) {
    try {
      feeds[key] = await feedVersion(host);
    } catch (err) {
      warns.push(`更新源 ${host} 取不到：${err.message}`);
    }
  }
  try {
    magpie = await magpieSites();
  } catch (err) {
    warns.push(`参考实现取不到（unpkg）：${err.message}`);
  }
}

// ── 对表 ───────────────────────────────────────────────────────
function row(name, ours, official, ref) {
  let status;
  if (official) {
    status = ours === official ? "OK" : "STALE（落后更新源）";
    if (ours !== official) errors.push(`${name}：本仓 ${ours} ≠ 更新源 ${official}`);
  } else if (ref) {
    status = ours === ref ? "OK" : "≠ 参考实现";
  } else {
    status = "—";
  }
  // 参考实现自己也会落后于更新源，所以它只出 INFO，不参与判定
  if (ref && ours !== ref) infos.push(`${name}：本仓 ${ours}，参考实现 ${ref}（参考可能落后）`);
  rows.push({ name, ours, official: official ?? "—", ref: ref ?? "—", status });
}

row("国内 app 版本", cn.client_version, feeds.cn?.short, magpie?.cn?.app);
row("国内 CLI 版本", cn.cli_version, null, magpie?.cn?.cli);
row("国际 app 版本", intl.client_version, feeds.intl?.short, magpie?.intl?.app);
row("国际 CLI 版本", intl.cli_version, null, magpie?.intl?.cli);

// 内部自相矛盾比落后更致命：同一个账号在不同链路报不同的版本
const expectCnUa = `WorkBuddy/${cn.client_version} WorkBuddy/${cn.client_version} CLI/${cn.cli_version}`;
const expectIntlUa = `WorkBuddy/${intl.client_version} workbuddy-ai/${intl.client_version} CLI/${intl.cli_version}`;
if (cn.chat_ua !== expectCnUa) errors.push(`国内 chat_ua 形态不对：${cn.chat_ua}（期望 ${expectCnUa}）`);
if (intl.chat_ua !== expectIntlUa) errors.push(`国际 chat_ua 形态不对：${intl.chat_ua}（期望 ${expectIntlUa}）`);
if (desktopUa !== cn.chat_ua) errors.push(`上报链路 DESKTOP_UA 与对话链路不一致：${desktopUa} ≠ ${cn.chat_ua}`);
if (fpIdeVersion !== cn.client_version) errors.push(`桌面指纹 ideVersion=${fpIdeVersion} ≠ 国内 ${cn.client_version}`);
if (fpExtVersion !== cn.client_version) errors.push(`桌面指纹 extVersion=${fpExtVersion} ≠ 国内 ${cn.client_version}`);
if (platformDoc !== "workbuddy-win32-x64-user") {
  errors.push(`/v2/update 端点表 platform=${platformDoc}（旧值 workbuddy-win32-x64 上游 400）`);
}

// ── 输出 ───────────────────────────────────────────────────────
const cols = ["项", "本仓", "更新源", "参考实现", "判定"];
const table = [
  cols,
  ...rows.map((r) => [r.name, r.ours, r.official, r.ref, r.status]),
].map((cells) => cells.map((c) => String(c)).join("  |  "));
console.log(table.join("\n"));

for (const msg of infos) console.log(`INFO  ${msg}`);
for (const msg of warns) console.log(`WARN  ${msg}`);
for (const msg of errors) console.log(`ERROR ${msg}`);

if (errors.length) {
  console.log(`\n对表失败：${errors.length} 项需要跟进。`);
  process.exit(1);
}
if (STRICT && warns.length) {
  console.log(`\n--strict：${warns.length} 个源没取到，按失败处理。`);
  process.exit(1);
}
console.log(`\n对表通过${warns.length ? `（${warns.length} 个源没取到，已跳过）` : ""}。`);
