// The server renders the file list. This shell keeps the transfer queue alive
// while the user changes folders and only swaps the view when its revision changes.
(() => {
  "use strict";
  const $ = (selector, el = document) => el.querySelector(selector);
  const $$ = (selector, el = document) => Array.from(el.querySelectorAll(selector));
  const view = () => $("#view");
  const cwd = () => view().dataset.dir;
  const rootId = view().dataset.root;
  const stack = $("#bl-stack");
  let locked = view().dataset.locked === "true", unlocked = view().dataset.unlocked === "true";
  const signIn = $("#signin"), unlock = $("#unlock"), operation = $("#operation");
  const encode = encodeURIComponent;
  const join = (dir, name) => dir === "." ? name : dir + "/" + name;
  function bytes(n) {
    if (!n || n < 1024) return (n || 0) + " B";
    let size = n;
    for (const unit of ["KB", "MB", "GB", "TB", "PB", "EB"]) {
      size /= 1024;
      if (size < 1024) return size.toFixed(size < 10 ? 1 : 0) + " " + unit;
    }
  }
  function make(tag, cls, text) {
    const el = document.createElement(tag);
    el.className = cls;
    if (text != null) el.textContent = text;
    return el;
  }
  function glyph(name) {
    const icon = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    icon.setAttribute("width", 16);
    icon.setAttribute("height", 16);
    const use = document.createElementNS(icon.namespaceURI, "use");
    use.setAttribute("href", "#ico-" + name);
    icon.append(use);
    return icon;
  }
  function toast(label, error = false) {
    const box = $("#feedback");
    const card = make("div", error ? "toast toast--error" : "toast toast--done");
    const header = make("div","toast-head"), mark = make("span","toast-ic");
    mark.append(glyph(error ? "Cross" : "Check"));
    header.append(mark,make("span","toast-label",label));
    card.append(header);
    box.append(card);
    while (box.children.length > 3) box.firstChild.remove();
    setTimeout(() => card.remove(), error ? 5500 : 2400);
  }
  async function copy(value) {
    try {
      await navigator.clipboard.writeText(value);
      return true;
    } catch {
      // The Clipboard API can be unavailable on an HTTP LAN origin.
      const temp = make("textarea","copy-source");
      temp.value = value;
      const focus = document.activeElement;
      ($("dialog[open]") || document.body).append(temp);
      temp.focus({preventScroll:true});
      temp.select();
      try { return document.execCommand("copy"); }
      catch { return false; }
      finally { temp.remove(); focus?.focus({preventScroll:true}); }
    }
  }
  function fileUrl(path, preview = false) {
    return (preview ? "/preview/" : "/file/") + path.split("/").map(encode).join("/");
  }
  window.OneSVD = {copy, fileUrl, navigate: href => navigate(href, "push"), writable, requestAuth, toast, scheduleRefresh};

  let afterUnlock, queueTimer, stats, remote = [], renderFrame;
  function requestAuth(type, next) {
    menu(false);
    if (type === "session") {
      if (!signIn.open) signIn.showModal();
    } else {
      if (!locked || unlocked) permissions({locked:true,unlocked:false});
      if (next) afterUnlock = next;
      if (!unlock.open) unlock.showModal();
    }
  }
  function updateLock() {
    const needsKey = locked && !unlocked;
    $(".fab").classList.toggle("fab--locked", needsKey);
    $(".fab").setAttribute("aria-label",needsKey ? "Unlock web changes" : "Upload");
    $(".fab").title = needsKey ? "Unlock web changes" : "Upload to /" + (cwd() === "." ? "" : cwd());
    $(".fab-plus").hidden = needsKey;
    $(".fab-lock").hidden = !needsKey;
  }
  function writable(run) {
    if (locked && !unlocked) requestAuth("locked", run);
    else run();
  }
  function menu(open) {
    $(".fab-wrap").classList.toggle("is-open",open);
    $(".fab-scrim").hidden = !open;
    $(".fab-actions").toggleAttribute("inert",!open);
    $(".fab").setAttribute("aria-expanded",String(open));
  }
  async function write(path) {
    const response = await fetch(path, {method:"POST"});
    if (response.ok) return;
    if (response.status === 401) requestAuth("session");
    if (response.status === 403) requestAuth("locked");
    const reason = await response.json().catch(() => null);
    throw new Error(reason?.error || "Request failed");
  }
  function progress(data) {
    stats = data;
    clearTimeout(queueTimer);
    $("#queue").hidden = !data.total;
    const summary = data.active ? "Uploading · " + data.done + " of " + data.total + " done"
      : data.failed ? "Check " + data.failed + " upload" + (data.failed > 1 ? "s" : "")
      : data.paused ? data.paused + " waiting" : data.done + " uploaded";
    $("#summary").textContent = summary;
    const ratio = data.bytes ? data.sent / data.bytes : data.done / (data.total || 1);
    $("#total-progress").value = ratio;
    const speed = data.speed ? " · " + bytes(Math.round(data.speed)) + "/s" : "";
    $("#total-info").textContent = Math.round(ratio * 100) + "% · " + bytes(data.sent) + " / " +
      bytes(data.bytes) + speed + (data.eta ? " · " + data.eta : "");
    $("#clear-done").hidden = !data.done;
    if (data.total && data.done === data.total) {
      queueTimer = setTimeout(() => queue.clearCompleted(), 4600);
    }
    if (!renderFrame) renderFrame = requestAnimationFrame(incoming);
  }
  const queue = window.OneSVDTransfers.start({
    rootId, dir: cwd(), locked:locked && !unlocked, list: $("#transfers"), onChange:progress,
    onAuth:requestAuth, onComplete:() => scheduleRefresh(400)
  });
  const bandwidth = $("#bandwidth");
  function showLimit() {
    $(".speed-limit").textContent = queue.limit() ? "Limit " + queue.limit().toLocaleString() + " KiB/s" : "Speed · Unlimited";
  }
  showLimit();
  $("form",bandwidth).onsubmit = event => {
    event.preventDefault();
    queue.setLimit($("input",bandwidth).valueAsNumber);
    showLimit();
    bandwidth.close();
    toast("Upload speed limit updated");
  };
  $("#clear-done").onclick = () => queue.clearCompleted();
  $("#collapse").onclick = () => {
    const list = $("#transfers");
    list.hidden = !list.hidden;
    $("#collapse").setAttribute("aria-expanded",String(!list.hidden));
  };

  function incoming() {
    renderFrame = 0;
    const dest = $("#incoming");
    if (!dest) return;
    const seen = new Set($$(".row[data-path]").map(el => el.dataset.path));
    const frag = document.createDocumentFragment();
    for (const job of [...(stats?.pending || []), ...remote]) {
      const path = join(job.dir || ".",job.name);
      const prefix = cwd() === "." ? "" : cwd() + "/";
      if (!path.startsWith(prefix)) continue;
      const [label,sub] = path.slice(prefix.length).split("/");
      const target = prefix + label;
      if (seen.has(target)) continue;
      seen.add(target);
      const row = make("div","row is-ghost " + (sub ? "row--dir" : "row--file"));
      const name = make("span","cell-name"), icon = make("span","ic ic--" + (sub ? "folder" : "file"));
      icon.append(glyph(sub ? "Folder":"File"));
      name.append(icon,make("bdi","nm",label));
      const percent = job.pct ?? (job.size ? 100 * job.received / job.size : 0);
      const detail = make("span","col-hash hash recalc");
      detail.append(make("span","recalc-spin"), Math.round(percent) + "%");
      row.append(name,make("span","col-size meta",sub ? "" : bytes(job.size)),detail);
      frag.append(row);
      if (frag.childElementCount >= 50) break;
    }
    dest.replaceChildren(frag);
    const empty = $(".folder-empty");
    if (empty) empty.hidden = dest.childElementCount > 0;
  }

  // The server owns the write permission. No password is saved in the browser
  // or copied into upload records. Tabs fetch their own state after a change.
  const setupLock = $("#setup-lock");
  let lockRequest = 0;
  function permissions(state) {
    lockRequest++;
    locked = state.locked;
    unlocked = state.unlocked;
    view().dataset.locked = String(locked);
    view().dataset.unlocked = String(unlocked);
    queue.setLocked(locked && !unlocked);
    if (locked && !unlocked) menu(false);
    updateLock();
  }
  async function refreshLock() {
    const request = ++lockRequest;
    try {
      const response = await fetch("/api/web-lock");
      if (response.status === 401) { requestAuth("session"); return; }
      if (!response.ok) return;
      const state = await response.json();
      if (request === lockRequest) permissions(state);
    } catch { /* Reconnect will refresh permissions. */ }
  }
  async function changeLock(endpoint, body) {
    const response = await fetch("/api/web-" + endpoint, {
      method:"POST", headers:{"Content-Type":"application/json"}, body:JSON.stringify(body)
    });
    if (response.status === 401) { requestAuth("session"); throw new Error("Sign in to continue."); }
    const state = await response.json().catch(() => null);
    if (response.status === 409) refreshLock();
    if (!response.ok || !state) throw new Error(state?.error || "Could not change the web lock.");
    permissions(state);
  }
  signIn.oncancel = e => e.preventDefault();
  for (const dlg of [signIn,unlock,setupLock]) {
    const form = $("form",dlg), input = $("input",form), error = $("[role=alert]",form);
    const submit = $(".mbtn--go",form);
    dlg.addEventListener("close",() => { form.reset(); error.textContent = ""; if (dlg === unlock) afterUnlock = null; });
    form.onsubmit = async e => {
      e.preventDefault();
      if (submit.disabled) return;
      const value = input.value;
      if (dlg === setupLock && value !== form.elements.confirm.value) {
        error.textContent = "Passwords do not match.";
        form.elements.confirm.focus();
        return;
      }
      error.textContent = "";
      submit.disabled = true;
      try {
        if (dlg === signIn) {
          const response = await fetch("/session", {method:"POST",headers:{Authorization:"Bearer "+value.trim()}});
          if (!response.ok) throw new Error("Check your access token.");
          dlg.close();
          await refreshLock();
          queue.resumeSession();
          reconnect();
          scheduleRefresh(0);
        } else if (dlg === setupLock) {
          await changeLock("lock",{password:value});
          dlg.close();
          toast("Web changes locked");
        } else {
          await changeLock("unlock",{password:value});
          const next = afterUnlock;
          afterUnlock = null;
          dlg.close();
          toast("Web changes unlocked");
          next?.();
        }
      } catch(err) { error.textContent = err.message; }
      finally { submit.disabled = false; }
    };
  }

  function edit(target) {
    const remove = !!target;
    const folder = $("input",operation);
    const dir = cwd();
    const kind = target?.type === "folder" ? "folder" : "file";
    const form = $("form",operation);
    const submit = $("button[type=submit]",form), error = $("[role=alert]",form);
    form.reset();
    error.textContent = "";
    $(".modal-title",form).textContent = remove ? "Delete " + kind + "?" : "New folder";
    $("#description").textContent = remove
      ? "You can restore “" + target.name + "”" + (kind === "folder" ? " and everything inside it" : "") + " from the Recycle bin."
      : "Create a folder in /" + (dir === "." ? "" : dir);
    folder.disabled = remove;
    folder.parentElement.hidden = remove;
    submit.className = remove ? "mbtn mbtn--danger" : "mbtn mbtn--go";
    submit.textContent = remove ? "Delete" : "Create folder";
    operation.showModal();
    if (!remove) folder.focus();
    form.onsubmit = async e => {
      e.preventDefault();
      if (submit.disabled) return;
      const label = remove ? target.name : folder.value;
      if (!remove && (!label.trim() || /[/\\]/.test(label))) {
        error.textContent = "Enter one folder name.";
        return;
      }
      submit.disabled = true;
      try {
        await write(remove ? "/delete?path=" + encode(target.path) : "/mkdir?dir=" + encode(join(dir,label)));
        operation.close();
        toast((remove ? "Moved to Recycle bin · " : "Created ") + label);
        scheduleRefresh(350);
      } catch(err) { error.textContent = err.message; }
      finally { submit.disabled = false; }
    };
  }

  function initPick(input) {
    input.onchange = () => {
      const files = Array.from(input.files);
      input.value = "";
      if (files.length) writable(() => queue.add(files));
    };
  }
  initPick($("#pick-files"));
  initPick($("#pick-folder"));
  $(".fab").onclick = () => writable(() => menu(!$(".fab-wrap").classList.contains("is-open")));
  $(".fab-scrim").onclick = () => menu(false);
  for (const button of $$("[data-pick]")) button.onclick = async () => {
    menu(false);
    switch (button.dataset.pick) {
      case "files": $("#pick-files").click(); break;
      case "folder": $("#pick-folder").click(); break;
      case "new": edit(); break;
      case "lock":
        if (!locked) { setupLock.showModal(); break; }
        try {
          await changeLock("relock",{});
          toast("Web changes locked");
        } catch (error) { toast(error.message,true); }
        break;
    }
  };
  if (!("webkitdirectory" in $("#pick-folder"))) $('[data-pick="folder"]').hidden = true;

  async function readEntry(entry, prefix, files, empty) {
    if (entry.isFile) {
      const file = await new Promise((resolve,reject) => entry.file(resolve,reject));
      files.push({file,relPath:prefix});
    } else if (entry.isDirectory) {
      const reader = entry.createReader();
      const dir = prefix ? prefix + "/" + entry.name : entry.name;
      let count = 0;
      for (;;) {
        const batch = await new Promise((resolve,reject) => reader.readEntries(resolve,reject));
        if (!batch.length) break;
        count += batch.length;
        for (const item of batch) await readEntry(item,dir,files,empty);
      }
      if (!count) empty.push(dir);
    }
  }
  const zone = $(".dropzone");
  let depth = 0;
  window.addEventListener("dragenter",e => {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    depth++;
    $("#destination").textContent = "/" + (cwd() === "." ? "" : cwd());
    zone.hidden = false;
  });
  window.addEventListener("dragover",e => { if (e.dataTransfer.types.includes("Files")) e.preventDefault(); });
  window.addEventListener("dragleave",() => { if (--depth <= 0) { depth = 0; zone.hidden = true; } });
  window.addEventListener("drop",e => {
    if (!e.dataTransfer.types.includes("Files")) return;
    e.preventDefault();
    depth = 0;
    zone.hidden = true;
    const dir = cwd(), flat = Array.from(e.dataTransfer.files);
    const roots = Array.from(e.dataTransfer.items || [], item => item.webkitGetAsEntry?.()).filter(Boolean);
    writable(async () => {
      const files = [], empty = [];
      try {
        for (const root of roots) await readEntry(root,"",files,empty);
        queue.add(roots.length ? files : flat,dir);
        for (const child of empty) await write("/mkdir?dir=" + encode(join(dir,child)));
        if (empty.length) toast("Empty folders created");
      } catch(err) { toast(err.message,true); }
    });
  });

  let navigating = false, sequence = 0, refreshTimer, revision = view().dataset.version;
  let eventSource, poll, disconnected = false;
  const menuInUse = () => $("details[open]:not(.dup-legend), .statusbar [aria-expanded=true]");
  function positionTransfers() {
    const graph = $("dialog.mg-view[open]");
    if (graph) {
      graph.append(stack);
      graph.addEventListener("close", () => {
        if (graph.contains(stack)) positionTransfers();
      }, {once:true});
    }
    else document.body.append(stack);
    stack.classList.toggle("bl-stack--graph",!!graph);
  }
  function showConnection(message) {
    const label = $(".connection");
    label.textContent = message || label.dataset.build;
  }
  function setupView() {
    updateLock();
    queue.setDir(cwd());
    incoming();
    const crumbs = $(".crumbs");
    if (crumbs) crumbs.scrollLeft = crumbs.scrollWidth;
    showConnection(disconnected ? "Reconnecting…" : "");
    window.dispatchEvent(new Event("onesvd:view"));
    positionTransfers();
  }
  function scheduleRefresh(delay = 160) {
    if (refreshTimer) return;
    refreshTimer = setTimeout(() => {
      refreshTimer = null;
      if (navigating || menuInUse()) {
        scheduleRefresh(500);
        return;
      }
      if ($(".mg-view[open]")) {
        window.dispatchEvent(new Event("onesvd:tree"));
        return;
      }
      navigate(location.href,"update");
    },delay);
  }
  async function navigate(url, mode) {
    const ticket = ++sequence;
    navigating = true;
    menu(false);
    try {
      const res = await fetch(url,{headers:{Accept:"text/html"}});
      if (ticket !== sequence) return;
      if (res.status === 404 && new URL(url,location.href).searchParams.has("dir")) {
        toast("Folder unavailable",true);
        return navigate("/", "replace");
      }
      if (!res.ok) throw new Error("Unable to load this folder");
      const doc = new DOMParser().parseFromString(await res.text(),"text/html");
      if (ticket !== sequence) return;
      const next = $("#view",doc);
      if (!next) {
        if ($("form[action='/login']",doc)) requestAuth("session");
        else scheduleRefresh(1500);
        return;
      }
      if (next.dataset.root !== rootId) { toast("The vault changed. Reopen OneSVD.",true); return; }
      if (mode === "update" && next.dataset.version === view().dataset.version &&
          $(".fingerprint",doc).dataset.hash === $(".fingerprint").dataset.hash &&
          !location.search.includes("pending=")) return;
      // A user can open a menu while the refreshed markup is in flight.
      // Recheck before replacing the list so their next tap still lands.
      if (mode === "update" && menuInUse()) { scheduleRefresh(500); return; }
      const previous = new Map($$(".row[data-path]").map(row => [row.dataset.path,$("[data-copy]",row).dataset.copy]));
      const before = cwd();
      if (mode === "push") history.pushState(null,"",url);
      if (mode === "replace") history.replaceState(null,"",url);
      if (mode !== "update") window.scrollTo(0,0);
      if (stack.closest("#view")) document.body.append(stack);
      document.title = doc.title;
      view().replaceWith(next);
      revision = view().dataset.version;
      if (before === cwd() && mode === "update") {
        for (const row of $$(".row[data-path]")) {
          if (previous.get(row.dataset.path) !== $("[data-copy]",row).dataset.copy) row.classList.add("is-flash");
        }
      }
      setupView();
    } catch(err) {
      if (mode !== "update") toast(err.message,true);
    } finally { if (ticket === sequence) navigating = false; }
  }
  window.addEventListener("popstate",() => navigate(location.href,"pop"));
  document.addEventListener("submit",async e => {
    const form = e.target;
    if (!form.matches('form[action="/sign-out"]')) return;
    e.preventDefault();
    if (stats && stats.total > stats.done && !confirm("Sign out and clear the unfinished uploads saved in this browser?")) return;
    eventSource?.close();
    clearInterval(poll);
    await queue.destroy();
    form.submit();
  });
  function closeMenus(except) {
    for (const details of $$("details[open]")) if (!details.contains(except)) details.open = false;
    for (const pop of $$(".statusbar [aria-expanded=true]")) if (!pop.contains(except)) pop.setAttribute("aria-expanded","false");
  }
  document.addEventListener("keydown",e => { if (e.key === "Escape") { menu(false); closeMenus(null); } });
  document.addEventListener("toggle",e => {
    if (!e.target.matches?.("details.info-export[open]")) return;
    const panel = $(".info-export-menu",e.target);
    panel.classList.toggle("above", panel.getBoundingClientRect().bottom > innerHeight - 40);
  },true);
  document.addEventListener("click", async e => {
    const target = e.target;
    closeMenus(target);
    if (target.closest("[data-bandwidth]")) {
      closeMenus(null);
      $("input",bandwidth).value = queue.limit();
      bandwidth.showModal();
      $("input",bandwidth).select();
      return;
    }
    if (target.closest("[data-close]")) { target.closest("dialog").close(); return; }
    const pop = target.closest(".statusbar button[aria-expanded]");
    if (pop) {
      pop.setAttribute("aria-expanded",String(pop.getAttribute("aria-expanded") !== "true"));
      return;
    }
    if (e.defaultPrevented || e.button || e.altKey || e.ctrlKey || e.shiftKey || e.metaKey) return;
    const item = target.closest("[data-copy],[data-link]");
    if (item) {
      e.preventDefault();
      const copied = await copy(item.dataset.copy || new URL(item.dataset.link,location.href).href);
      const label = item.dataset.copy ? "Hash" : "Link";
      toast(copied ? label + " copied" : "Couldn’t copy",!copied);
      closeMenus(null);
      return;
    }
    const a = target.closest("a[href]");
    if (!a || a.target || a.origin !== location.origin) return;
    if (a.pathname === "/api/export") closeMenus(null);
    if (a.pathname !== "/") return;
    const params = new URL(a.href).searchParams;
    if (params.get("action") === "delete") {
      e.preventDefault();
      const path = params.get("path");
      const folder = a.closest(".row--dir") || (a.matches(".node-delete") && $(".node-download")?.pathname === "/zip");
      writable(() => edit({path,name:path.split("/").pop(),type:folder ? "folder" : "file"}));
    } else if (!params.has("action")) {
      e.preventDefault();
      if (a.getAttribute("aria-disabled") === "true") return;
      navigate(a.href,a.hasAttribute("data-refresh") ? "replace" : "push");
    }
  });

  const watchLog = [];
  function logs(container,lines) {
    const frag = document.createDocumentFragment();
    for (const l of lines.slice(-8).reverse()) {
      const row = make("span","sb-wlog-line");
      row.append(make("span","sb-wlog-t",new Date(l.at).toLocaleTimeString([], {hour12:false})));
      if (l.state) row.append(make("span","sb-wlog-s",l.state));
      const detail = make("span","sb-wlog-d",l.line || l.detail || "");
      detail.title = detail.textContent;
      row.append(detail);
      frag.append(row);
    }
    $(container).replaceChildren(frag);
  }
  function update(message) {
    if (!message) return;
    if (Array.isArray(message)) { message.forEach(update); return; }
    switch (message.kind) {
      case "lock-changed": refreshLock(); break;
      case "integrity":
        window.dispatchEvent(new CustomEvent("onesvd:integrity",{detail:message}));
        break;
      case "disk": {
        const {free,total,used,quota} = message.disk;
        const pct = Math.min(100,Math.round(used * 100 / (total || 1))) + "%";
        $("#disk-kind").textContent = quota ? "Plan" : "Disk";
        $("#disk-pct").textContent = pct;
        $("#disk-free").textContent = bytes(free) + " free";
        $("#disk-left").textContent = bytes(free);
        $("#disk-partial").textContent = bytes(message.disk.partial);
        $("#disk-reserved").textContent = bytes(message.disk.reserved);
        $("#disk-used").textContent = bytes(used) + " · " + pct;
        $("#disk-total").textContent = bytes(total);
        $(".sb-bar-fill").style.width = pct;
        $(".sb-disk").classList.toggle("is-low",free < total / 10);
        break;
      }
      case "hublog": logs("#hub-log",message.lines); break;
      case "watcher": {
        $(".sb-watcher").className = "sb-watcher is-" + message.state;
        $("#watch-state").textContent = message.state;
        if (watchLog.at(-1)?.at !== message.at) {
          watchLog.push(message);
          if (watchLog.length > 8) watchLog.shift();
        }
        logs("#watch-log",watchLog);
        break;
      }
      case "uploads":
        remote = message.uploads;
        if (!renderFrame) renderFrame = requestAnimationFrame(incoming);
        break;
      case "revision":
        if (message.root !== rootId) {
          eventSource?.close();
          clearInterval(poll);
          toast("This server is now serving another vault. Reopen OneSVD.",true);
          return;
        }
        if (String(message.version) !== revision || (!$(".mg-view[open]") && message.hash !== $(".fingerprint").dataset.hash)) {
          if ($(".mg-view[open]")) revision = String(message.version);
          scheduleRefresh();
        }
        break;
    }
  }
  async function status() {
    try {
      const response = await fetch("/api/status");
      if (response.status === 401) {
        eventSource?.close();
        clearInterval(poll);
        requestAuth("session");
        return;
      }
      if (!response.ok) throw new Error("offline");
      update(await response.json());
      refreshLock();
      if (disconnected) showConnection("Refreshing every 5s");
    } catch { showConnection("Reconnecting…"); }
  }
  function reconnect() {
    eventSource?.close();
    clearInterval(poll);
    function fallback() {
      disconnected = true;
      showConnection("Reconnecting…");
      clearInterval(poll);
      poll = setInterval(status,5000);
      status();
    }
    if (!window.EventSource) { fallback(); return; }
    eventSource = new EventSource("/api/events");
    eventSource.onopen = () => {
      refreshLock();
      clearInterval(poll);
      disconnected = false;
      showConnection();
    };
    eventSource.onmessage = e => update(JSON.parse(e.data));
    eventSource.onerror = fallback;
  }
  window.addEventListener("online",reconnect);
  window.addEventListener("pageshow",e => { if (e.persisted) reconnect(); });
  document.addEventListener("visibilitychange",() => { if (!document.hidden) status(); });
  setupView();
  window.addEventListener("DOMContentLoaded",positionTransfers);
  document.body.classList.add("enhanced");
  reconnect();
})();
