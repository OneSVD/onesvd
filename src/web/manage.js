// Explorer controls are rebuilt after each server-rendered folder change.
// Keep dialogs outside #view so a watcher update never discards user input.
(() => {
  "use strict";
  const app = window.OneSVD;
  const encode = encodeURIComponent;
  const parent = path => path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : "";
  const basename = path => path.split("/").pop();
  const selected = new Set();
  let directory, anchor;

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    node.className = cls;
    if (text != null) node.textContent = text;
    return node;
  }
  function button(text, run, cls = "fm-btn") {
    const b = el("button", cls, text);
    b.type = "button";
    b.onclick = run;
    return b;
  }
  function link(label, href) {
    const a = el("a", "fm-btn", label);
    a.href = href;
    return a;
  }
  function icon(name) {
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", {
      search: "M17 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0zm-2 5 6 6",
      copies: "M8 8h12v13H8z M4 16H3V3h12v1",
      bin: "M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4-7v7",
      close: "M5 5l14 14M19 5 5 19",
    }[name]);
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    svg.setAttribute("class", "fm-icon");
    svg.append(path);
    return svg;
  }
  function check(label, handler) {
    const input = el("input", "fm-check");
    input.type = "checkbox";
    input.setAttribute("aria-label", label);
    input.onclick = e => handler(input.checked, e);
    return input;
  }
  function size(bytes) {
    const i = bytes ? Math.min(4, Math.floor(Math.log(bytes) / Math.log(1024))) : 0;
    return (bytes / 1024 ** i).toFixed(i ? 1 : 0) + " " + ["B","KiB","MiB","GiB","TiB"][i];
  }
  function modal(title, cls = "") {
    const d = el("dialog", "modal fm-dialog " + cls);
    d.setAttribute("aria-label", title);
    const head = el("div", "modal-head");
    const close = button("", () => d.close(), "modal-close");
    close.setAttribute("aria-label", "Close");
    close.append(icon("close"));
    head.append(el("h2", "modal-title", title), close);
    d.append(head);
    d.onclose = () => d.remove();
    d.onclick = event => {
      const b = d.getBoundingClientRect();
      if (event.target === d && (event.clientX < b.left || event.clientX > b.right ||
          event.clientY < b.top || event.clientY > b.bottom)) d.close();
    };
    document.body.append(d);
    d.showModal();
    return d;
  }
  async function api(endpoint, body, signal) {
    const res = await fetch("/api/" + endpoint, body ? {
      method: "POST", headers: {"Content-Type":"application/json"},
      body: JSON.stringify(body),
    } : {signal});
    if (res.status === 401) app.requestAuth("session");
    if (res.status === 403 && body) app.requestAuth("locked");
    const result = await res.json().catch(() => null);
    if (!res.ok || !result) throw new Error(result?.error || "Request failed. Please try again.");
    return result;
  }

  function media(path) {
    if (/\.(jpg|jpeg|png|gif|webp|avif|bmp)$/i.test(path)) return "img";
    if (/\.(mp4|webm|mov|ogv)$/i.test(path)) return "video";
    if (/\.pdf$/i.test(path)) return "iframe";
    return "";
  }
  function preview(path) {
    const dialog = modal(basename(path), "fm-preview");
    const node = el(media(path), "fm-media");
    node.title = node.alt = basename(path);
    if (node.tagName === "VIDEO") {
      node.controls = node.playsInline = true;
      node.preload = "metadata";
    }
    node.onerror = () => node.replaceWith(el("p", "modal-text", "Preview unavailable in this browser."));
    node.src = app.fileUrl(path, true);
    const actions = el("div", "modal-actions");
    const separate = link("Open separately", node.src);
    separate.target = "_blank";
    separate.rel = "noopener noreferrer";
    actions.append(separate, link("Download", "/download?path=" + encode(path)));
    dialog.append(node, actions);
  }
  function enablePreview(a, path) {
    if (!media(path)) return;
    a.onclick = event => {
      if (event.button || event.metaKey || event.shiftKey || event.ctrlKey || event.altKey) return;
      event.preventDefault();
      preview(path);
    };
  }

  // Use a native download so multi-gigabyte ZIPs never become a JS Blob.
  function download(paths) {
    const form = el("form", "");
    const input = el("input", "");
    input.type = "hidden";
    input.name = "selection";
    input.value = JSON.stringify({paths});
    form.method = "post";
    form.action = "/api/zip";
    form.append(input);
    document.body.append(form);
    form.submit();
    form.remove();
  }

  function submit(dialog, label, danger, run) {
    const form = el("form", "fm-form");
    const error = el("p", "fm-error");
    error.setAttribute("role", "alert");
    const actions = el("div", "modal-actions");
    const go = el("button", "mbtn " + (danger ? "mbtn--danger" : "mbtn--go"), label);
    go.type = "submit";
    actions.append(button("Cancel", () => dialog.close(), "mbtn mbtn--ghost"), go);
    form.append(error, actions);
    dialog.append(form);
    form.onsubmit = async e => {
      e.preventDefault();
      if (go.disabled) return;
      go.disabled = true;
      error.textContent = "";
      try {
        await run();
        dialog.close();
        app.scheduleRefresh(300);
      } catch (err) {
        error.textContent = err.message;
      } finally { go.disabled = false; }
    };
    return form;
  }

  function relocate(path, action, restored) {
    app.writable(() => {
      const name = basename(path), folder = parent(path);
      const rename = action === "Rename", move = action === "Move";
      const dialog = modal(action + " “" + name + "”");
      const input = el("input","ginput");
      input.value = rename ? name : move ? "/" + folder : "/" + path;
      input.required = true;
      input.autocomplete = "off";
      input.spellcheck = false;
      const field = el("label","gfield gform");
      field.append(el("span","glabel",rename ? "New name" : move ? "Destination folder" : "Restore to path"),input);
      const form = submit(dialog,action,false,async () => {
        if (rename && /[\\/]/.test(input.value)) throw new Error("Enter just the new name.");
        const value = input.value.replace(/^\/+|\/+$/g,"");
        const to = rename ? [folder,value].filter(Boolean).join("/") :
          move ? [value,name].filter(Boolean).join("/") : value;
        if (!to) throw new Error("Enter a destination path.");
        if (restored) {
          await api("restore",{id: restored.id,to});
          restored.reload();
        } else {
          await api("move",{path,to});
          selected.delete(path);
          syncSelection();
        }
        app.toast((rename ? "Renamed" : move ? "Moved" : "Restored") + " · " + to);
      });
      form.prepend(field);
      form.prepend(el("p","modal-text fm-source","/" + path));
      if (move) {
        const options = el("datalist","");
        options.id = "fm-destinations";
        input.setAttribute("list", options.id);
        field.append(options,el("span","glabel","Use / for the root or enter an existing folder path."));
        let timer;
        input.oninput = () => {
          clearTimeout(timer);
          timer = setTimeout(async () => {
            const term = input.value.replace(/^\/+/, "");
            try {
              const {items} = await api("search?kind=directory&q=" + encode(term));
              options.replaceChildren(new Option("/"),...items.filter(n => n.path !== path)
                .map(n => new Option("/" + n.path)));
            } catch { /* A full folder path also works without suggestions. */ }
          },150);
        };
        input.oninput();
      }
      input.focus();
      input.select();
    });
  }

  function recycle(paths, done, duplicate_sha) {
    app.writable(() => {
      const dialog = modal("Delete " + paths.length + (paths.length === 1 ? " item?" : " items?"));
      const names = el("div","fm-paths");
      for (const path of paths) names.append(el("bdi","","/" + path));
      dialog.append(names,el("p","modal-text","Deleted items stay in the Recycle bin until you restore them or delete them permanently."));
      submit(dialog,"Delete",true,async () => {
        await api("trash",{paths, duplicate_sha});
        for (const path of paths) selected.delete(path);
        syncSelection();
        done?.();
        app.toast("Moved to Recycle bin");
      });
    });
  }
  function purge(item, reload) {
    app.writable(() => {
      const dialog = modal("Delete permanently?");
      dialog.append(el("p","modal-text","This permanently deletes /" + item.path +
        (item.directory ? " and everything inside it" : "") + ". You can’t undo this action."));
      submit(dialog,"Delete permanently",true,async () => {
        await api("purge",{id:item.id,confirm:"delete permanently"});
        reload();
      });
    });
  }

  function addResult(list, item, dialog) {
    const row = el("div","fm-result");
    const folder = item.type === "directory";
    const open = el("a","fm-path","/" + item.path);
    function visit(dir) {
      dialog.close();
      app.navigate("/?dir=" + encode(dir || "."));
    }
    if (folder) {
      open.href = "/?dir=" + encode(item.path);
      open.onclick = e => { e.preventDefault(); visit(item.path); };
    } else {
      open.href = app.fileUrl(item.path);
      open.target = "_blank";
      open.rel = "noopener noreferrer";
      enablePreview(open,item.path);
    }
    const info = el("div","fm-info");
    info.append(open,el("span","fm-meta",(folder ? "Folder" : size(item.size)) +
      " · " + item.sha256.slice(0,12) + "…" + item.sha256.slice(-6)));
    row.append(info,button("Show folder",() => visit(parent(item.path))));
    list.append(row);
    return row;
  }

  function panel(kind, digest) {
    const search = kind === "search", bin = kind === "trash", copies = Boolean(digest);
    const dialog = modal(copies ? "Review copies" : search ? "Search vault" :
      bin ? "Recycle bin" : "Duplicates", "fm-panel");
    const query = el("input","ginput");
    query.type = "search";
    query.placeholder = "File, folder, path or SHA-256";
    query.setAttribute("aria-label", "Search entire vault");
    if (search && !copies) dialog.append(query);
    const detail = el("p","fm-detail");
    detail.setAttribute("role","status");
    const results = el("div","fm-results");
    const footer = el("div","fm-footer");
    const more = button("Show more",() => load(true));
    const chosen = new Set();
    const cleanup = button("Delete", () => recycle([...chosen], () => {
      dialog.close();
      app.scheduleRefresh(250);
    }, digest), "fm-btn fm-danger");
    cleanup.hidden = true;
    footer.append(more,cleanup);
    dialog.append(detail,results,footer);
    let count = 0, total = 0, timer, controller;
    function selectionChanged() {
      cleanup.hidden = !chosen.size;
      cleanup.disabled = chosen.size >= total;
      cleanup.textContent = cleanup.disabled ? "Keep at least one copy" : "Delete";
    }
    function append(item) {
      if (bin) {
        const row = el("div","fm-result");
        const info = el("div","fm-info");
        info.append(el("bdi","fm-path","/" + item.path),el("span","fm-meta",
          (item.directory ? "Folder" : "File") + " · " + new Date(item.deleted).toLocaleString()));
        row.append(info,button("Restore",() => relocate(item.path,"Restore",{id:item.id,reload:() => load()})),
          button("Delete permanently",() => purge(item,() => load()),"fm-btn fm-danger"));
        results.append(row);
      } else if (search) {
        const row = addResult(results,item,dialog);
        if (copies) row.prepend(check("Select " + item.path,(checked, event) => {
          if (checked && chosen.size >= 1000) {
            event.target.checked = false;
            detail.textContent = "Select up to 1,000 copies at once.";
            return;
          }
          checked ? chosen.add(item.path) : chosen.delete(item.path);
          selectionChanged();
        }));
      } else {
        const row = el("div","fm-result");
        const info = el("div","fm-info");
        info.append(el("bdi","fm-path","/" + item.path),el("span","fm-meta",
          item.count + " copies · " + size(item.size) + " each · " + item.sha256.slice(0,12) + "…"));
        row.append(info,button("Review copies",() => { dialog.close(); panel("search",item.sha256); }));
        results.append(row);
      }
    }
    async function load(appendPage = false) {
      controller?.abort();
      controller = new AbortController();
      const {signal} = controller;
      if (!appendPage) {
        results.replaceChildren();
        count = 0;
      }
      more.hidden = true;
      detail.textContent = "Loading…";
      try {
        const params = new URLSearchParams({offset: String(count)});
        if (copies) { params.set("sha",digest); params.set("kind","file"); }
        else if (search) params.set("q",query.value);
        const data = await api(kind + "?" + params,null,signal);
        if (signal.aborted) return;
        total = data.total;
        data.items.forEach(append);
        count += data.items.length;
        more.hidden = count >= total;
        detail.textContent = bin ? (total ? total + " in the bin · Items stay here until you restore or permanently delete them." : "The recycle bin is empty.") :
          copies ? total + " files with the same SHA-256. Choose only copies you want to remove." :
          search ? (total ? total + (total === 1 ? " match" : " matches") + " across the vault" : "No matches in the vault.") :
          total ? total + (total === 1 ? " group" : " groups") + " · " + size(data.duplicate_bytes) +
            " of repeated content. All copies are kept unless you remove them." : "No duplicate files found.";
      } catch (err) { if (!signal.aborted) detail.textContent = err.message; }
    }
    dialog.addEventListener("close",() => { clearTimeout(timer); controller?.abort(); });
    query.oninput = () => { clearTimeout(timer); timer = setTimeout(() => load(),180); };
    if (query.isConnected) query.focus();
    load();
  }

  const rows = () => [...document.querySelectorAll("#view .row[data-path]")];
  function mark(path, flag) {
    if (!flag) selected.delete(path);
    else if (selected.size < 1000) selected.add(path);
    else app.toast("Select up to 1,000 items at once.",true);
  }
  function syncSelection() {
    const bulk = document.getElementById("fm-bulk");
    if (!bulk) return;
    const entries = rows();
    let checked = 0;
    for (const row of entries) {
      const on = selected.has(row.dataset.path);
      if (on) checked++;
      row.classList.toggle("fm-selected",on);
      row.querySelector(".fm-check").checked = on;
    }
    const all = document.getElementById("fm-all");
    all.disabled = !entries.length;
    all.checked = checked > 0 && checked === entries.length;
    all.indeterminate = checked > 0 && checked < entries.length;
    bulk.hidden = !selected.size;
    bulk.firstElementChild.textContent = selected.size + " selected";
  }

  function navButton(label, glyph, panelName) {
    const control = button("",() => panel(panelName));
    control.title = label;
    control.setAttribute("aria-label",label);
    control.append(icon(glyph),el("span","fm-label",label));
    return control;
  }

  function mount() {
    const head = document.querySelector("#view .colhead");
    const root = document.querySelector("#view .nav-right .fingerprint");
    if (!head || !root || document.getElementById("fm-tools")) return;
    const cwd = document.getElementById("view").dataset.dir;
    if (directory !== cwd) selected.clear();
    directory = cwd;
    anchor = null;
    const bar = el("div","fm-nav");
    bar.id = "fm-tools";
    const search = navButton("Search vault","search","search");
    search.classList.add("fm-search");
    search.setAttribute("aria-keyshortcuts","/ Control+k Meta+k");
    search.append(el("kbd","","/"));
    bar.append(search,navButton("Duplicates","copies","duplicates"),navButton("Recycle bin","bin","trash"));
    root.before(bar);
    const bulk = el("div","fm-bulk");
    bulk.id = "fm-bulk";
    bulk.append(el("span",""),button("Download ZIP",() => download([...selected])),
      button("Delete",() => recycle([...selected]),"fm-btn fm-danger"),
      button("Clear",() => { selected.clear(); syncSelection(); }));
    head.before(bulk);
    const all = check("Select all on this page",on => {
      for (const row of rows()) mark(row.dataset.path,on);
      syncSelection();
    });
    all.id = "fm-all";
    head.firstElementChild.prepend(all);
    const entries = rows();
    entries.forEach((row,index) => {
      const path = row.dataset.path;
      const wrap = el("div","fm-name");
      const cell = row.querySelector(".cell-name");
      cell.before(wrap);
      wrap.append(check("Select " + path,(on,event) => {
        if (event.shiftKey && anchor != null) {
          for (let i = Math.min(index,anchor); i <= Math.max(index,anchor); i++) mark(entries[i].dataset.path,on);
        } else mark(path,on);
        anchor = index;
        syncSelection();
      }),cell);
      if (cell.matches(".file-link")) enablePreview(cell,path);
      const details = row.querySelector(".info-export");
      const summary = details.querySelector("summary");
      summary.title = "More actions";
      summary.setAttribute("aria-label","More actions for " + basename(path));
      for (const action of ["Move","Rename"]) {
        details.querySelector(".info-export-head").after(button(action,() => {
          details.open = false;
          relocate(path,action);
        },"info-export-opt"));
      }
    });
    syncSelection();
  }

  document.addEventListener("keydown",e => {
    if (e.defaultPrevented || e.altKey || document.querySelector("dialog[open]") ||
        e.target.matches("input,textarea,select,[contenteditable=true]")) return;
    if (e.key === "/" || (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      panel("search");
    }
  });
  window.addEventListener("onesvd:view",mount);
  mount();
})();
