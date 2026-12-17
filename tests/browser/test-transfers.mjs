// Optional browser integration test. Node 22+, Playwright and local Chromium.
// node tests/browser/test-transfers.mjs [bin-directory-or-rust-executable]
// Set CHROME_PATH for an existing browser and NODE_PATH for a shared Playwright install.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { once } from "node:events";
import { mkdir, mkdtemp, readFile, rm, stat, utimes, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { createServer } from "node:net";
import os from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const { chromium } = createRequire(import.meta.url)("playwright");
const base = path.resolve(process.argv[2] || fileURLToPath(new URL("../../target/release", import.meta.url)));
const binary = (await stat(base)).isDirectory()
  ? path.join(base, process.platform === "win32" ? "onesvd-rust.exe" : "onesvd-rust")
  : base;
const chunk = 8 * 1024 * 1024;
const tmp = await mkdtemp(path.join(os.tmpdir(), "onesvd-test-transfers-"));
const vault = path.join(tmp, "vault");
const token = randomUUID();

async function until(check, what) {
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    if (await check()) return;
    await delay(30);
  }
  throw new Error("Timed out waiting for " + what);
}

async function selectAgain(page, row, file) {
  const [picker] = await Promise.all([
    page.waitForEvent("filechooser"),
    row.getByRole("button", {name: "Choose file"}).click(),
  ]);
  await picker.setFiles(file);
}

async function exercise(page, origin, manual) {
  // A small three-chunk file leaves visible progress even if Chromium reports
  // every byte of the intercepted second request as sent before releasing it.
  const name = manual ? "manual.bin" : "auto resume.bin";
  const folder = path.join(tmp, "collection");
  const source = manual ? path.join(folder, "nested", name) : path.join(tmp, name);
  const dest = manual ? path.join(vault, "collection", "nested", name) : path.join(vault, name);
  const data = Buffer.alloc(2 * chunk + 391, 0x19);
  data.fill(0x23, chunk, 2 * chunk);
  data.fill(0x51, 2 * chunk);
  await mkdir(path.dirname(source), {recursive: true});
  await writeFile(source, data);
  await utimes(source, 1700000000, 1700000000);

  if (manual) {
    // Model a browser that denies IndexedDB while still allowing metadata.
    await page.addInitScript(() => Object.defineProperty(window, "indexedDB", {value: undefined}));
    await page.goto(origin, {waitUntil: "domcontentloaded"});
  }
  await page.locator('#view[data-dir="."]').waitFor({state: "attached"});
  const row = page.locator("#transfers .transfer").filter({hasText: name});
  const endpoints = url => url.pathname === "/upload/chunk";
  const attempts = [];
  let release;
  const blocked = new Promise(resolve => { release = resolve; });
  const intercept = async route => {
    const params = new URL(route.request().url()).searchParams;
    attempts.push({id: params.get("id"), offset: Number(params.get("offset"))});
    if (attempts.length === 2) {
      await blocked;
      // The old document and its request may already be gone after reload.
      await route.abort().catch(() => {});
    } else {
      await route.continue();
    }
  };
  await page.route(endpoints, intercept);
  try {
    if (manual) await page.locator("#pick-folder").setInputFiles(folder);
    else await page.locator("#pick-files").setInputFiles(source);
    await until(() => attempts.length >= 2, "the second upload request");
    assert.deepEqual(attempts.map(a => a.offset), [0, chunk]);
    const id = attempts[0].id;
    assert.match(id, /^[a-f0-9]{32}$/);
    await row.locator(".transfer-name").waitFor();
    const progress = await row.locator("progress").evaluate(el => el.position);
    assert.ok(progress > 0 && progress < 1, "expected partial progress");
    if (manual) assert.match(await row.innerText(), /Reselect after reload/);
    const status = await page.request.get(origin + "/upload/status?id=" + id);
    assert.equal(status.status(), 200);
    assert.equal((await status.json()).received, chunk);

    // Opening another view must not take the active File away from its owner.
    const other = await page.context().newPage();
    try {
      await other.goto(origin);
      await other.waitForSelector(".enhanced");
      await delay(500);
      assert.equal(await other.locator("#transfers .transfer").count(), 0);
      assert.equal(await row.count(), 1);
    } finally {
      await other.close();
    }

    // Folder navigation must keep the uploading document alive. Open a real
    // file from the other directory while the original transfer is pending.
    const documentStart = await page.evaluate(() => performance.timeOrigin);
    await page.locator(".folder-link").filter({hasText: "Explore"}).click();
    await page.locator('#view[data-dir="Explore"]').waitFor({state: "attached"});
    assert.equal(await page.evaluate(() => performance.timeOrigin), documentStart);
    const [preview] = await Promise.all([
      page.context().waitForEvent("page"),
      page.locator(".file-link").filter({hasText: "readme.txt"}).click(),
    ]);
    assert.equal((await preview.locator("body").innerText()).trim(), "Preview while uploading");
    await preview.close();
    await row.waitFor();
    assert.equal(attempts.length, 2);

    await page.reload({waitUntil: "commit"});
    release();
    await page.locator('#view[data-dir="Explore"]').waitFor({state: "attached"});
    if (manual) {
      await row.getByRole("button", {name: "Choose file"}).waitFor();
      // Same name, size and timestamp, different sampled content.
      const wrong = path.join(tmp, name);
      const swapped = Buffer.from(data);
      swapped[0] ^= 1;
      await writeFile(wrong, swapped);
      await utimes(wrong, 1700000000, 1700000000);
      await selectAgain(page, row, wrong);
      await row.locator(".transfer-status").filter({hasText: "Choose the original file"}).waitFor();
      assert.equal(attempts.length, 2, "the wrong file was accepted");
      await selectAgain(page, row, source);
    }
    await until(async () => {
      const r = await page.request.get(origin + "/upload/status?id=" + id);
      assert.equal(r.status(), 200);
      const state = await r.json();
      if (!state.complete) return false;
      assert.equal(state.sha256, createHash("sha256").update(data).digest("hex"));
      return true;
    }, "a completed upload after reload");
    assert.deepEqual(attempts.map(a => a.offset), [0, chunk, chunk, 2 * chunk]);
    assert.ok(attempts.every(a => a.id === id), "the transfer was restarted with a new ID");
    assert.ok((await readFile(dest)).equals(data), "uploaded bytes differ from the original");
    await page.waitForFunction(() => !Object.keys(localStorage).some(k => k.startsWith("onesvd:transfer:")));
    console.log((manual ? "Folder upload with reselect" : "Automatic IndexedDB resume") +
      " passed with one committed chunk before navigation and reload.");
  } finally {
    release();
    await page.unroute(endpoints, intercept);
  }
}

let browser, server, exit;
try {
  await mkdir(path.join(vault, "Explore"), {recursive: true});
  await writeFile(path.join(vault, "Explore", "readme.txt"), "Preview while uploading");
  const probe = createServer().listen(0, "127.0.0.1");
  await once(probe, "listening");
  const {port} = probe.address();
  await new Promise(resolve => probe.close(resolve));
  const origin = "http://127.0.0.1:" + port;
  server = spawn(binary, ["serve", "--port", String(port), vault], {
    cwd: tmp, windowsHide: true, stdio: ["ignore", "ignore", "inherit"],
    env: {...process.env, ONESVD_TOKEN: token, ONESVD_UPLOAD_LOCK: "", ONESVD_CACHE_DIR: path.join(tmp, "cache")},
  });
  await once(server, "spawn");
  exit = once(server, "exit");
  await until(async () => {
    if (server.exitCode !== null) throw new Error("Rust server exited before serving");
    try { return (await fetch(origin + "/health", {signal: AbortSignal.timeout(1000)})).ok; }
    catch { return false; }
  }, "the local Rust server");
  browser = await chromium.launch({headless: true, executablePath: process.env.CHROME_PATH || undefined});
  const context = await browser.newContext();
  const page = await context.newPage();
  const errors = [];
  let streams = 0;
  page.on("pageerror", e => errors.push(e.message));
  page.on("request", req => { if (new URL(req.url()).pathname === "/api/events") streams++; });
  await page.goto(origin);
  await page.locator('input[name="token"]').fill(token);
  await page.getByRole("button", {name: "Sign in"}).click();
  await exercise(page, origin, false);
  await exercise(page, origin, true);
  assert.ok(streams >= 2, "expected the live stream to reconnect");
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  if (server?.exitCode === null) server.kill();
  await exit;
  await rm(tmp, {recursive: true, force: true, maxRetries: 4});
}
