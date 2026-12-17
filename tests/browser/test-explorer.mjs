// Optional browser regression tests. Run with Node 22+, Playwright and Chrome.
// Only the isolated temporary vault is modified.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {createHash, randomUUID} from "node:crypto";
import {once} from "node:events";
import {mkdtemp, mkdir, writeFile, readFile, realpath, rm, utimes} from "node:fs/promises";
import {createRequire} from "node:module";
import {createServer} from "node:net";
import {tmpdir} from "node:os";
import path from "node:path";
import {setTimeout as sleep} from "node:timers/promises";
import {fileURLToPath} from "node:url";

const {chromium} = createRequire(import.meta.url)("playwright");
const binary = process.argv[2] || fileURLToPath(new URL(process.platform==="win32" ?
  "../../target/release/onesvd-rust.exe" : "../../target/release/onesvd-rust",import.meta.url));
const tmp = await mkdtemp(path.join(tmpdir(),"onesvd-explorer-"));
const vault = path.join(tmp,"vault");
const config = path.join(tmp,"test.env");
const token = randomUUID(), sha = value => createHash("sha256").update(value).digest("hex");
const probe = createServer().listen(0,"127.0.0.1");
await once(probe,"listening");
const {port} = probe.address();
await new Promise(resolve => probe.close(resolve));
const origin = "http://127.0.0.1:" + port;
let browser, server;
async function start() {
  server = spawn(path.resolve(binary),["serve","--service-config",config,"--port",String(port),vault],{
    cwd:tmp, windowsHide:true, stdio:["ignore","ignore","inherit"],
    env:{...process.env, ONESVD_UPLOAD_LOCK:"", ONESVD_QUOTA_BYTES:"0"},
  });
  await once(server,"spawn");
  for (let i=0; i<100; ++i) {
    if (server.exitCode !== null) throw Error("Server exited");
    try { if ((await fetch(origin+"/health")).ok) return; } catch {}
    await sleep(50);
  }
  throw Error("Server startup timed out");
}
async function stop() {
  if (server?.exitCode === null && server.signalCode === null) {
    const exited = once(server,"exit");
    server.kill();
    await exited;
  }
}
try {
  await mkdir(path.join(vault,"Copies"),{recursive:true});
  await writeFile(config,[
    "ONESVD_TOKEN_SHA256="+sha(token),
    "ONESVD_CACHE_DIR="+path.join(tmp,"cache"),
    "ONESVD_VERIFY_INTERVAL_SECS=3",
  ].join("\n"));
  await writeFile(path.join(vault,"note.txt"),"first");
  await writeFile(path.join(vault,"BENCHMARKS.md"),"# Results\n");
  const nested = "Été + 50% #1.bin";
  const payload = Buffer.from([0, 1, 2, 255]);
  await writeFile(path.join(vault,"Copies",nested),payload);
  await utimes(path.join(vault,"note.txt"),1700000000,1700000000);
  // A 1x1 fixture for image preview.
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=","base64");
  await writeFile(path.join(vault,"pixel.png"),png);
  await start();
  browser = await chromium.launch({headless:true,executablePath:process.env.CHROME_PATH || undefined});
  const page = await browser.newPage({viewport:{width:390,height:790},hasTouch:true,isMobile:true});
  const errors = [];
  page.on("pageerror",e=>errors.push(e.message));
  page.on("response",r=>{if(r.status()>=400) errors.push([r.status(),r.url()]);});
  page.setDefaultTimeout(12000);
  const button = name => page.getByRole("button",{name,exact:true});
  const row = name => page.locator('[data-path="'+name+'"]');
  const login = async () => {
    await page.goto(origin);
    assert.equal(await page.locator("#watched-path").count(),0);
    await page.fill("[name=token]",token);
    await button("Sign in").click();
    await page.waitForSelector(".enhanced");
  };
  const close = async () => page.locator("dialog[open] .modal-close").last().click();
  const report = async () => (await page.request.get(origin+"/api/integrity")).json();
  const navbar = page.locator("header");
  const search = navbar.getByRole("button",{name:/^Search\b/});
  const checkNavbar = async () => {
    const controls = [search, navbar.getByRole("button",{name:"Duplicates",exact:true}),
      navbar.getByRole("button",{name:"Recycle bin",exact:true}),
      navbar.getByRole("link",{name:"View Merkle tree",exact:true})];
    const boxes = await Promise.all(controls.map(control=>control.boundingBox()));
    const {width} = page.viewportSize();
    let right = 0;
    for (const box of boxes) {
      assert.ok(box && box.width>0 && box.x>=right && box.x+box.width<=width,
        `Search, Duplicates, Recycle bin and Root must fit in order at ${width}px`);
      const center = boxes[0].y + boxes[0].height/2;
      assert.ok(box.y<=center && box.y+box.height>=center,
        `Navbar controls must share a row at ${width}px`);
      right = box.x+box.width;
    }
    const icon = await page.locator(".integrity-open svg").boundingBox();
    assert.ok(icon && icon.width>0 && icon.height>0 && Math.max(icon.width,icon.height)<15,
      "Integrity shield should be smaller than 15px");
  };
  await login();
  const label = page.locator(".sb-version .connection");
  const commit = await label.getAttribute("title");
  const build = "OneSVD · Rust · " + (commit ? commit.slice(0,7) : "local build");
  if (commit) assert.match(commit,/^[0-9a-f]{40}([0-9a-f]{24})?$/);
  for (const width of [1280, 680]) {
    await page.setViewportSize({width,height:790});
    await checkNavbar();
    assert.ok(await label.isVisible());
    assert.equal(await label.innerText(),build);
    assert.ok(await page.locator(".statusbar").evaluate(el=>el.scrollWidth<=el.clientWidth));
  }
  await page.evaluate(() => {
    document.querySelector(".connection").textContent = "Reconnecting…";
    window.dispatchEvent(new Event("online"));
  });
  await label.filter({hasText:build}).waitFor();
  for (const width of [320, 390]) {
    await page.setViewportSize({width,height:790});
    await checkNavbar();
  }
  const watched = await realpath(vault);
  const copyPath = "Copy watched folder path";
  const checkPathHidden = async () => {
    assert.ok(!(await page.innerText("body")).includes(watched));
    assert.equal(await button(copyPath).count(),0);
  };
  const openIntegrity = async () => {
    await checkPathHidden();
    await page.click(".integrity-open");
    const panel = page.locator("dialog.integrity-panel[open]");
    const root = panel.locator("#watched-path");
    await root.filter({hasText:watched}).waitFor();
    assert.equal(await root.textContent(),watched);
    const copy = panel.getByRole("button",{name:copyPath,exact:true});
    await page.evaluate(() => Object.defineProperty(navigator,"clipboard",{
      configurable:true, value:{writeText:async value => {window.copiedPath=value;}}
    }));
    await copy.click();
    await copy.getByText("Copied",{exact:true}).waitFor();
    assert.equal(await page.evaluate(()=>window.copiedPath),watched);
    await page.evaluate(()=>{ delete navigator.clipboard; delete window.copiedPath; });
  };
  await checkPathHidden();
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),390);
  const markdown = row("BENCHMARKS.md").locator(".file-link");
  const [opened] = await Promise.all([page.context().waitForEvent("page"),markdown.click()]);
  await opened.waitForLoadState();
  assert.equal(opened.url(),origin+"/file/BENCHMARKS.md");
  assert.equal((await opened.locator("body").innerText()).trim(),"# Results");
  await opened.close();
  // Alt-click asks Chromium to save the name link directly, without the download button.
  async function saveLink(link,name,bytes,modifiers = ["Alt"]) {
    const [file] = await Promise.all([page.waitForEvent("download"),link.click({modifiers})]);
    assert.equal(file.suggestedFilename(),name);
    assert.deepEqual(await readFile(await file.path()),bytes);
  }
  await saveLink(markdown,"BENCHMARKS.md",Buffer.from("# Results\n"));
  await row("pixel.png").locator(".file-link").click();
  await page.waitForFunction(()=>document.querySelector("img.fm-media")?.naturalWidth === 1);
  await saveLink(page.getByRole("link",{name:"Open separately"}),"pixel.png",png);
  await close();
  await search.click();
  await page.fill(".fm-panel input","note");
  await page.locator(".fm-results").getByText(/note\.txt/).first().waitFor();
  await page.fill(".fm-panel input","50%");
  await saveLink(page.locator(".fm-result a").filter({hasText:nested}),nested,payload);
  await close();
  await page.click(".sb-version summary");
  if (commit) {
    const link = page.locator(".sb-version .build-commit");
    assert.ok(await link.isVisible());
    assert.equal(await link.getAttribute("href"),"https://github.com/OneSVD/onesvd/commit/"+commit);
  }
  await page.click(".sb-version [data-bandwidth]");
  await page.fill("#bandwidth input","256");
  await button("Apply").click();
  const sample = {name:"duplicate.bin",mimeType:"application/octet-stream",buffer:Buffer.alloc(512*1024,91)};
  const started=Date.now();
  await page.locator("#pick-files").setInputFiles(sample);
  await page.waitForFunction(()=>document.querySelector("#total-info")?.textContent.includes("/s"));
  await row("duplicate.bin").waitFor();
  assert.ok(Date.now()-started>=1800,"configured bandwidth limit was exceeded");
  await row("Copies").locator(".folder-link").click();
  await page.waitForSelector('#view[data-dir="Copies"]');
  await checkNavbar();
  assert.equal(await label.textContent(),build);
  await openIntegrity();
  await close();
  await checkPathHidden();
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),390);
  await saveLink(row("Copies/"+nested).locator(".file-link"),nested,payload,[]);
  await page.locator("#pick-files").setInputFiles(sample);
  await row("Copies/duplicate.bin").waitFor();
  assert.ok((await readFile(path.join(vault,"Copies","duplicate.bin"))).equals(sample.buffer));
  const disk = await (await page.request.get(origin+"/api/storage")).json();
  assert.equal(disk.upload_hashed_bytes,2*sample.buffer.length);
  assert.equal(disk.resume_hashed_bytes,0);
  assert.equal(disk.reserved,0);
  await button("Duplicates").click();
  await button("Review copies").click();
  await page.locator(".fm-result .fm-check").first().check();
  await page.locator(".fm-footer").getByRole("button",{name:"Delete",exact:true}).waitFor();
  await close();
  await page.click(".brand");
  await row("note.txt").waitFor();
  for (const [name,op,value] of [["note.txt","Rename","renamed.txt"],["renamed.txt","Move","/Copies"]]) {
    await row(name).locator(".info-export summary").click();
    await row(name).getByText(op,{exact:true}).click();
    await page.fill(".fm-dialog .ginput",value);
    await page.click(".fm-form button[type=submit]");
    await row(name).waitFor({state:"detached"});
  }
  assert.equal(await readFile(path.join(vault,"Copies","renamed.txt"),"utf8"),"first");
  await row("duplicate.bin").locator(".fm-check").check();
  await row("pixel.png").locator(".fm-check").check();
  const download = page.waitForEvent("download");
  await button("Download ZIP").click();
  const zip = await readFile(await (await download).path());
  assert.ok(zip.includes("duplicate.bin") && zip.includes("pixel.png"));
  await page.locator("#fm-bulk").getByRole("button",{name:"Delete",exact:true}).click();
  const confirmation = page.getByRole("dialog",{name:"Delete 2 items?"});
  await confirmation.getByText(/Recycle bin.*restore.*permanently/).waitFor();
  await confirmation.getByRole("button",{name:"Delete",exact:true}).click();
  await row("pixel.png").waitFor({state:"detached"});
  await button("Recycle bin").click();
  await page.locator(".fm-result").filter({hasText:"pixel.png"}).getByText("Restore",{exact:true}).click();
  await page.click(".fm-form button[type=submit]");
  await page.locator(".fm-dialog").last().waitFor();
  await row("pixel.png").waitFor();
  await close();
  const initial = await report();
  assert.equal(initial.summary.alerts,0);
  assert.ok(initial.checks.filter(c=>c.full).length>=2,"scheduled verification did not run");
  const applySchedule = async () => {
    await page.click("#schedule-save");
    await page.waitForSelector("#schedule-form",{state:"hidden"});
    await page.locator("#schedule-feedback").filter({hasText:/saved/}).waitFor();
    return (await report()).summary;
  };
  await openIntegrity();
  await page.setViewportSize({width:1280,height:790});
  assert.equal(await page.locator(".integrity-panel").evaluate(d=>d.offsetWidth),820);
  await page.setViewportSize({width:390,height:790});
  assert.ok(await page.locator(".integrity-panel").evaluate(d=>d.offsetWidth<innerWidth));
  await page.click("#schedule-toggle");
  assert.equal(await page.inputValue("#schedule-interval"),"default");
  await page.selectOption("#schedule-interval","604800");
  const weekly = await applySchedule();
  assert.equal(weekly.next,weekly.verified+604800);
  await page.click("#schedule-toggle");
  await page.selectOption("#schedule-interval","custom");
  await page.selectOption("#schedule-unit","60");
  await page.fill("#schedule-count","17");
  assert.ok(await page.locator(".integrity-panel").evaluate(d=>d.scrollWidth<=d.clientWidth));
  assert.equal((await applySchedule()).interval,1020);
  await page.goto("about:blank");
  await stop();
  const target = path.join(vault,"Copies","renamed.txt");
  await writeFile(target,"other");
  await utimes(target,1700000000,1700000000);
  await start();
  await login();
  await page.waitForSelector(".integrity-open.has-alert");
  await openIntegrity();
  await page.getByText("Hash mismatch",{exact:true}).waitFor();
  const edited = await report();
  assert.equal(edited.summary.interval,1020);
  await page.click("#schedule-toggle");
  assert.equal(await page.inputValue("#schedule-interval"),"custom");
  assert.equal(await page.inputValue("#schedule-count"),"17");
  assert.equal(await page.inputValue("#schedule-unit"),"60");
  await page.selectOption("#schedule-interval","0");
  assert.equal((await applySchedule()).next,0);
  assert.equal(edited.summary.alerts,1);
  assert.equal(edited.changes[0].before,sha("first"));
  assert.equal(edited.changes[0].after,sha("other"));
  await button("Mark reviewed").click();
  await page.waitForSelector(".integrity-open.has-alert",{state:"detached"});
  await button("Verify now").click();
  await page.waitForFunction(async()=> {
    const state=await (await fetch("/api/integrity")).json();
    return !state.summary.running && !state.summary.queued && state.checks[0].full;
  });
  assert.equal((await report()).summary.next,0);
  await page.click("#schedule-toggle");
  await page.selectOption("#schedule-interval","default");
  const restored = await applySchedule();
  assert.equal(restored.interval,3);
  assert.equal(restored.customized,false);
  console.log("Passed weekly, custom, persisted, manual-only and server-default integrity schedule controls");
  assert.deepEqual(errors,[]);
  console.log("Passed mobile explorer, filename preservation, preview, search, upload budget, duplicates across folders, move, rename, ZIP, bin, restore, service config, automatic and manual integrity verification, offline changes and hash history");
} finally {
  await browser?.close();
  await stop();
  await rm(tmp,{recursive:true,force:true,maxRetries:3});
}
