// Optional browser regression for the web write lock. Only a temporary vault is modified.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {randomUUID} from "node:crypto";
import {once} from "node:events";
import {mkdtemp, mkdir, writeFile, readFile, rm} from "node:fs/promises";
import {createRequire} from "node:module";
import {createServer} from "node:net";
import {tmpdir} from "node:os";
import path from "node:path";
import {setTimeout as sleep} from "node:timers/promises";
import {fileURLToPath} from "node:url";

const {chromium} = createRequire(import.meta.url)("playwright");
const binary = process.argv.slice(2).find(arg => arg !== "--no-token") || fileURLToPath(new URL(process.platform==="win32" ?
  "../../target/release/onesvd-rust.exe" : "../../target/release/onesvd-rust",import.meta.url));
const probe = createServer().listen(0,"127.0.0.1");
await once(probe,"listening");
const {port} = probe.address();
await new Promise(resolve => probe.close(resolve));
const origin = "http://127.0.0.1:" + port;
const tmp = await mkdtemp(path.join(tmpdir(),"onesvd-web-lock-"));
const vault = path.join(tmp,"vault"), token = process.argv.includes("--no-token") ? "" : randomUUID(), password = "Clé-雪-" + randomUUID();
let browser, server;
try {
  await mkdir(vault);
  await writeFile(path.join(vault,"read.txt"),"readable");
  server = spawn(path.resolve(binary),["serve","--port",String(port),vault],{
    cwd:tmp,windowsHide:true,stdio:["ignore","ignore","inherit"],
    env:{...process.env,ONESVD_TOKEN:token,ONESVD_TOKEN_SHA256:"",ONESVD_UPLOAD_LOCK:"",
      ONESVD_CACHE_DIR:path.join(tmp,"cache"),ONESVD_QUOTA_BYTES:"0"}
  });
  await once(server,"spawn");
  for (let i=0; ; ++i) {
    assert.ok(server.exitCode===null && i<150,"Server did not start");
    try { if ((await fetch(origin+"/health")).ok) break; } catch {}
    await sleep(50);
  }
  browser = await chromium.launch({headless:true,executablePath:process.env.CHROME_PATH || undefined});
  const context = await browser.newContext({viewport:{width:390,height:790},hasTouch:true,isMobile:true});
  context.setDefaultTimeout(15000);
  const errors = [];
  context.on("page",p=>p.on("pageerror",e=>errors.push(e.message)));
  const page = await context.newPage();
  const button = (scope,name) => scope.getByRole("button",{name,exact:true});
  await page.goto(origin);
  if (token) {
    await page.fill("[name=token]",token);
    await button(page,"Sign in").click();
  } else {
    // The explorer includes a hidden dialog for a future sign-in requirement.
    assert.equal(await page.locator("[name=token]:visible").count(),0);
    assert.equal((await page.request.get(origin+"/api/tree")).status(),200);
  }
  await page.locator(".enhanced").waitFor();
  const other = await context.newPage();
  await other.goto(origin);
  const both = selector => Promise.all([page,other].map(p=>p.locator(selector).waitFor()));
  const noSavedPassword = async () => {
    const state = await context.storageState({indexedDB:true});
    assert.ok(!JSON.stringify(state).includes(password),"Password persisted in profile storage");
    for (const tab of [page,other]) {
      assert.equal(await tab.evaluate(key=>JSON.stringify(sessionStorage).includes(key),password),false);
    }
  };
  const lock = async () => {
    await page.click(".fab");
    await page.click("[data-pick=lock]");
  };
  const unlock = async value => {
    const dialog = page.locator("#unlock[open]");
    await dialog.locator("input[name=key]").fill(value);
    await button(dialog,"Unlock").click();
  };

  await both(".enhanced .fab:not(.fab--locked)");
  await lock();
  const setup = page.locator("#setup-lock[open]");
  await setup.locator("[name=password]").fill(password);
  await setup.locator("[name=confirm]").fill(password+"x");
  await button(setup,"Lock web changes").click();
  await setup.locator("[role=alert]").filter({hasText:/\S/}).waitFor();
  await setup.locator("[name=password]").fill(password);
  await setup.locator("[name=confirm]").fill(password);
  await button(setup,"Lock web changes").click();
  await both(".fab--locked .fab-lock");

  const [download] = await Promise.all([page.waitForEvent("download"),
    page.getByRole("link",{name:"Download read.txt",exact:true}).click()]);
  assert.equal(await readFile(await download.path(),"utf8"),"readable");
  await page.click(".fab");
  await unlock("wrong-"+randomUUID());
  await page.locator("#unlock[open] [role=alert]").filter({hasText:/\S/}).waitFor();
  await both(".fab--locked .fab-lock");
  await unlock(password);
  await both(".fab:not(.fab--locked) .fab-plus");
  await noSavedPassword();
  await page.reload();
  await both(".enhanced .fab:not(.fab--locked) .fab-plus");
  if (await page.getAttribute(".fab","aria-expanded")==="false") await page.click(".fab");
  const [picker] = await Promise.all([page.waitForEvent("filechooser"),page.click("[data-pick=files]")]);
  await picker.setFiles({name:"new.txt",mimeType:"text/plain",buffer:Buffer.from("uploaded")});
  await both('.row[data-path="new.txt"]');
  assert.equal(await readFile(path.join(vault,"new.txt"),"utf8"),"uploaded");

  // Stop after a committed chunk. Relocking must leave the original offset
  // available and only an unlocked browser may continue and publish the file.
  const bytes = Buffer.alloc(9*1024*1024,0x56);
  let release, reached;
  const held = new Promise(done=>{release=done});
  const secondChunk = new Promise(done=>{reached=done});
  const gate = async route => {
    const offset = Number(new URL(route.request().url()).searchParams.get("offset"));
    if (offset > 0) {
      reached();
      await held;
    }
    await route.continue().catch(()=>{});
  };
  await page.route("**/upload/chunk?*",gate);
  await page.locator("#pick-files").setInputFiles({name:"resume.bin",mimeType:"application/octet-stream",buffer:bytes});
  let timeout;
  try {
    await Promise.race([secondChunk,new Promise((_,reject)=>{timeout=setTimeout(()=>reject(Error("second chunk missing")),15000)})]);
    await lock();
    await both(".fab--locked .fab-lock");
    await page.locator("#transfers").getByText(/Unlock to continue/).first().waitFor();
    assert.equal((await (await page.request.get(origin+"/api/storage")).json()).partial,8*1024*1024);
    await assert.rejects(readFile(path.join(vault,"resume.bin")),{code:"ENOENT"});
  } finally {
    clearTimeout(timeout);
    release();
    await page.unroute("**/upload/chunk?*",gate);
  }
  await both(".fab--locked .fab-lock");
  for (const name of ["read.txt","new.txt"]) await page.locator(`.row[data-path="${name}"] .fm-check`).check();
  await button(page.locator("#fm-bulk"),"Delete").click();
  await page.locator("#unlock[open]").waitFor();
  assert.equal(await readFile(path.join(vault,"read.txt"),"utf8"),"readable");
  await unlock(password);
  const confirmation = page.getByRole("dialog",{name:"Delete 2 items?"});
  await confirmation.getByText(/Recycle bin.*restore.*permanently/).waitFor();
  await button(confirmation,"Delete").click();
  await page.locator('.row[data-path="read.txt"]').waitFor({state:"detached"});
  await page.locator('.row[data-path="resume.bin"]').waitFor();
  assert.ok((await readFile(path.join(vault,"resume.bin"))).equals(bytes));
  await button(page,"Recycle bin").click();
  for (const name of ["read.txt","new.txt"]) {
    await button(page.locator(".fm-result").filter({hasText:name}),"Restore").waitFor();
  }
  await noSavedPassword();
  assert.deepEqual(errors,[]);
  console.log("Passed web lock", token ? "with sign-in" : "without sign-in", "including downloads, wrong and correct passwords, cross-tab unlock and relock, reload, upload interruption and resume, bulk Delete and recoverable items");
} finally {
  await browser?.close();
  if (server?.exitCode===null && server.signalCode===null) {
    const exited = once(server,"exit");
    server.kill();
    await exited;
  }
  await rm(tmp,{recursive:true,force:true,maxRetries:3});
}
