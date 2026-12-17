// Browser-side resumable transfers. The server owns the committed byte offset.
(() => {
  "use strict";
  const MiB = 1024 * 1024, MAX_CHUNK = 8 * MiB, BUDGET = 64 * MiB;
  const hex = bytes => Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
  const randomId = () => hex(crypto.getRandomValues(new Uint8Array(16)));
  const running = new Set(["queued", "starting", "uploading", "retrying", "finishing", "cancelling"]);
  const bytes = n => {
    const i = n ? Math.min(4, Math.floor(Math.log(n) / Math.log(1024))) : 0;
    return (n / 1024 ** i).toFixed(i ? 1 : 0) + " " + ["B", "KiB", "MiB", "GiB", "TiB", "PiB"][i];
  };

  // Detect accidental selection of a different source even on plain HTTP,
  // where Web Crypto digests may be unavailable. This is a selection hint,
  // separate from the server's SHA-256 of the entire completed file.
  async function sample(file) {
    const end = Math.max(0, file.size - 16384);
    let hash = 2166136261;
    for (const start of new Set([0, Math.floor(end / 2), end])) {
      const data = await file.slice(start, start + 16384).arrayBuffer();
      for (const b of new Uint8Array(data)) hash = Math.imul(hash ^ b, 16777619);
    }
    return (hash >>> 0).toString(16);
  }

  function openFiles(rootId) {
    return new Promise((resolve, reject) => {
      const req = indexedDB.open("onesvd-transfers-" + rootId, 1);
      req.onupgradeneeded = () => req.result.createObjectStore("files");
      req.onsuccess = () => resolve(req.result);
      req.onerror = req.onblocked = reject;
    }).catch(() => null);
  }

  function files(db, method, ...args) {
    if (!db) return Promise.resolve(null);
    return new Promise((resolve, reject) => {
      const tx = db.transaction("files", method === "get" ? "readonly" : "readwrite");
      const req = tx.objectStore("files")[method](...args);
      tx.oncomplete = () => resolve(req.result);
      tx.onabort = tx.onerror = reject;
    }).catch(() => null);
  }

  function start({rootId, dir = ".", locked = false, list, onChange, onComplete, onAuth}) {
    const prefix = "onesvd:transfer:" + rootId + ":";
    const tab = randomId(), jobs = new Map(), database = openFiles(rootId);
    let expired = false, stopped = false, reserved = 0, busy = 0;
    let notifying = false, prompted = false;
    const preference = "onesvd:bandwidth:" + rootId;
    let limit = 0, nextSlot = 0;
    try { limit = Math.max(0, Math.min(1048576, Number(localStorage.getItem(preference)) || 0)); } catch {}

    // Bound bursts when limited. The two sending lanes share one time budget.
    // Each successful chunk adjusts the next request toward a two-second send.
    function chunkSize(job) {
      const desired = job.throughput ? Math.max(256 * 1024, job.throughput * 2) : MAX_CHUNK;
      const burst = limit ? Math.max(1024, limit * 512) : MAX_CHUNK;
      return Math.floor(Math.min(MAX_CHUNK, desired, burst));
    }
    async function pace(length, signal) {
      if (!limit) return;
      const now = performance.now();
      nextSlot = Math.max(now, nextSlot) + 1000 * length / (limit * 1024);
      await new Promise(resolve => {
        const timer = setTimeout(finish,nextSlot - now);
        function finish() {
          clearTimeout(timer);
          signal.removeEventListener("abort",finish);
          resolve();
        }
        signal.addEventListener("abort",finish,{once:true});
      });
    }
    function eta(remaining, speed) {
      const sec = Math.ceil(remaining / speed);
      if (sec < 60) return sec + "s left";
      if (sec < 3600) return Math.floor(sec / 60) + "m " + sec % 60 + "s left";
      return Math.floor(sec / 3600) + "h " + Math.ceil(sec % 3600 / 60) + "m left";
    }
    function measure(job) {
      if (job.state !== "uploading") return;
      const duration = performance.now() - job.sampleTime;
      if (duration < 200 || job.sent <= job.sampleOffset) return;
      const rate = 1000 * (job.sent - job.sampleOffset) / duration;
      job.speed = job.speed ? .65 * job.speed + .35 * rate : rate;
      job.sampleTime = performance.now();
      job.sampleOffset = job.sent;
    }

    // Only transfer metadata is persisted. The browser sends the session cookie.
    function save(job) {
      if (stopped || !jobs.has(job.key) || job.state === "done") return;
      const {key, name, dir, size, modified, fingerprint, id, received, target,
        state, detail, started, discard, created} = job;
      try {
        localStorage.setItem(prefix + key, JSON.stringify({key, name, dir, size, modified,
          fingerprint, id, received, target, state, detail, started, discard, created, tab}));
        job.saved = true;
      } catch { job.saved = false; }
    }

    function release(job) {
      job.file = null;
      if (job.reserved) reserved -= job.size;
      job.reserved = false;
      try { localStorage.removeItem(prefix + job.key); } catch {}
      database.then(db => files(db, "delete", job.key));
    }

    // Persist a bounded selection of blobs. A storage denial or an evicted
    // blob still leaves a resumable record and a file picker.
    async function remember(job) {
      if (!job.saved || job.reserved || job.size + reserved > BUDGET) return;
      job.reserved = true;
      reserved += job.size;
      const db = await database;
      if (stopped || !job.reserved || !jobs.has(job.key)) return;
      const result = await files(db, "put", job.file, job.key);
      if (stopped || !job.reserved || !jobs.has(job.key)) return;
      job.backed = result === job.key;
      if (!job.backed) {
        reserved -= job.size;
        job.reserved = false;
      }
      draw(job);
    }

    function pct(job) {
      return job.state === "done" ? 100 : job.size ? 100 * job.sent / job.size : 0;
    }

    function notify() {
      if (notifying || stopped) return;
      notifying = true;
      queueMicrotask(() => {
        notifying = false;
        if (stopped) return;
        const data = {total: jobs.size, active: 0, done: 0, failed: 0, paused: 0,
          sent: 0, bytes: 0, speed: 0, remaining: 0, names: [], pending: []};
        for (const job of jobs.values()) {
          const {dir, size, target: name, state} = job;
          data.names.push(name);
          data.sent += job.sent;
          data.bytes += size;
          if (state === "done") { data.done++; continue; }
          if (running.has(state)) {
            data.active++;
            data.remaining += Math.max(0, size - job.sent);
            if (state === "uploading") data.speed += job.speed || 0;
          }
          else if (state === "error" || state === "conflict") data.failed++;
          else data.paused++;
          if (data.pending.length < 50) data.pending.push({dir, name, size, pct: pct(job)});
        }
        if (data.speed && data.remaining) data.eta = eta(data.remaining,data.speed);
        onChange?.(data);
      });
    }

    function element(parent, tag, className) {
      const el = document.createElement(tag);
      el.className = className;
      parent.append(el);
      return el;
    }

    function draw(job) {
      const {row, nameEl, status, bar, actions, state, target, size, detail} = job;
      nameEl.textContent = nameEl.title = target;
      const destination = job.dir === "." ? "/" : "/" + job.dir + "/";
      const amount = pct(job).toFixed(size > 1024 * MiB ? 2 : 0) + "%";
      const parts = [detail, destination, amount, bytes(job.sent) + " / " + bytes(size)];
      if (state === "uploading" && job.speed > 0 && job.sent < size) {
        parts.push(bytes(Math.round(job.speed)) + "/s", eta(size - job.sent,job.speed));
      }
      if (state !== "done" && job.file && !job.discard) {
        if (!job.saved) parts.push("Keep this tab open");
        else if (!job.backed && !job.reserved) parts.push("Reselect after reload");
      }
      status.textContent = parts.join(" · ");
      bar.max = 100;
      bar.value = pct(job);
      bar.setAttribute("aria-label", "Upload " + target);
      notify();
      if (row.dataset.state === state) return;
      row.dataset.state = state;
      actions.replaceChildren();
      function button(label, click) {
        const b = element(actions, "button", "transfer-action");
        b.type = "button";
        b.textContent = label;
        b.onclick = click;
      }
      if (state === "done") {
        button("Dismiss", () => remove(job));
        return;
      }
      if (state === "finishing" || state === "cancelling") return;
      if (state === "conflict") {
        button("Rename", () => {
          const dot = target.lastIndexOf(".");
          const base = dot > 0 ? target.slice(0, dot) : target;
          const ext = dot > 0 ? target.slice(dot) : "";
          const name = prompt("Save this upload as", base + " (2)" + ext);
          if (!name || name === target) return;
          job.target = name;
          job.replace = undefined;
          enqueue(job);
        });
        if (job.revision) button("Replace", () => {
          if (!confirm("Replace " + destination + target + "?")) return;
          job.replace = job.revision;
          enqueue(job);
        });
      } else if (state === "select") {
        button("Choose file", () => pick(job));
      } else if (state === "locked" || state === "session") {
        button(state === "session" ? "Sign in" : "Unlock", () => onAuth?.(state));
      } else if (running.has(state)) {
        if (!job.discard) button("Pause", () => {
          stop(job);
          transition(job, "paused", "Paused");
        });
      } else {
        button(job.discard ? "Retry cancel" : state === "error" ? "Retry" : "Resume", () => enqueue(job));
      }
      if (!job.discard) button("Cancel", () => {
        stop(job);
        if (!job.started && !job.id) { release(job); remove(job); return; }
        job.discard = true;
        enqueue(job);
      });
    }

    function transition(job, state, detail) {
      job.state = state;
      job.detail = detail;
      job.sent = job.received;
      save(job);
      draw(job);
    }

    function create(record, file) {
      const row = element(list, "div", "transfer");
      const info = element(row, "div", "transfer-info");
      const job = {...record, file, row, sent: record.received, tries: 0,
        nameEl: element(info, "div", "transfer-name"),
        status: element(info, "div", "transfer-status"),
        bar: element(info, "progress", "transfer-progress"),
        actions: element(row, "div", "transfer-actions")};
      jobs.set(job.key, job);
      return job;
    }

    function stop(job) {
      clearTimeout(job.timer);
      job.controller?.abort();
    }

    function remove(job) {
      stop(job);
      jobs.delete(job.key);
      job.row.remove();
      notify();
    }

    function enqueue(job) {
      job.tries = 0;
      transition(job, "queued", job.discard ? "Cancelling" : "Queued");
      pump();
    }

    function pick(job) {
      const picker = document.createElement("input");
      picker.type = "file";
      picker.onchange = async () => {
        const file = picker.files[0];
        if (!file) return;
        try {
          if (file.name !== job.name || file.size !== job.size || file.lastModified !== job.modified ||
              (job.fingerprint && await sample(file) !== job.fingerprint)) {
            throw new Error();
          }
        } catch {
          if (job.state === "select") transition(job, "select", "Choose the original file “" + job.name + "”");
          return;
        }
        if (stopped || job.state !== "select" || !jobs.has(job.key)) return;
        job.file = file;
        remember(job);
        enqueue(job);
      };
      picker.click();
    }

    // XHR reports bytes sent during each chunk. Persist only the server's
    // acknowledged offset, so a timeout cannot skip bytes on the next try.
    function request(job, op, data, checksum) {
      const chunk = op === "chunk", query = op === "init" ? "" : "?id=" + job.id;
      const offset = job.received, signal = job.controller.signal;
      return new Promise((resolve, reject) => {
        const xhr = new XMLHttpRequest();
        xhr.open(op === "status" ? "GET" : "POST", "/upload/" + op + query + (chunk ? "&offset=" + offset : ""));
        xhr.responseType = "json";
        xhr.timeout = op === "finish" ? 30 * 60000 : 90000;
        if (op !== "status") {
          xhr.setRequestHeader("Content-Type", chunk ? "application/octet-stream" : "application/json");
        }
        if (checksum) xhr.setRequestHeader("x-chunk-sha256", checksum);
        if (chunk) xhr.upload.onprogress = e => {
          if (signal.aborted) return;
          job.sent = Math.min(job.size, offset + e.loaded);
          measure(job);
          draw(job);
        };
        const abort = () => xhr.abort();
        signal.addEventListener("abort", abort, {once: true});
        xhr.onloadend = () => signal.removeEventListener("abort", abort);
        xhr.onload = () => {
          const code = xhr.status, body = xhr.response;
          if (code >= 200 && code < 300 && body) resolve(body);
          else if (chunk && code === 409 && Number.isSafeInteger(body?.received)) resolve(body);
          else reject({code, body, op, retry: code >= 500 || code === 408 || code === 429 || (chunk && code === 422)});
        };
        xhr.onerror = xhr.ontimeout = () => reject({retry: true});
        xhr.onabort = () => reject({aborted: true});
        xhr.send(chunk ? data : JSON.stringify(data));
      });
    }

    function acknowledge(job, offset) {
      if (!Number.isSafeInteger(offset) || offset < 0 || offset > job.size) throw new Error();
      if (offset > job.received) job.tries = 0;
      job.received = offset;
    }

    function complete(job, result) {
      job.target = result.name || job.target;
      job.received = job.size;
      transition(job, "done", "Complete");
      release(job);
      onComplete?.({dir: job.dir, name: job.target, size: job.size, sha256: result.sha256});
    }

    async function run(job, signal) {
      const {key, name, size, dir} = job;
      transition(job, job.discard ? "cancelling" : "starting", job.discard ? "Cancelling" : "Checking upload");
      if (!job.discard && job.file && !job.fingerprint) {
        job.fingerprint = await sample(job.file);
        if (signal.aborted) return;
      }
      let info;
      if (job.id && !job.discard) {
        try { info = await request(job, "status"); }
        catch (e) { if (e.code !== 404) throw e; }
        if (signal.aborted) return;
      }
      if (!info && (!job.discard || !job.id)) {
        job.started = true;
        save(job);
        info = await request(job, "init", {key, name, size, dir});
        if (signal.aborted) return;
        if (!/^[a-f0-9]{32}$/.test(info.id)) throw new Error();
        job.id = info.id;
        save(job);
      }
      if (info?.complete) return complete(job, info);
      if (job.discard) {
        await request(job, "cancel", {});
        if (signal.aborted) return;
        release(job);
        remove(job);
        return;
      }
      if (info.name !== name || info.size !== size || info.dir !== dir) {
        throw {body: {error: "Upload details changed. Cancel and start again."}};
      }
      acknowledge(job, info.received);
      if (!job.file && job.received < size) {
        transition(job, "select", "Reselect “" + name + "” to resume");
        return;
      }
      job.sampleTime = performance.now();
      job.sampleOffset = job.received;
      job.speed = 0;
      while (job.received < size) {
        transition(job, "uploading", "Uploading");
        const data = await job.file.slice(job.received, job.received + chunkSize(job)).arrayBuffer();
        if (signal.aborted) return;
        const sha = crypto.subtle ? hex(new Uint8Array(await crypto.subtle.digest("SHA-256", data))) : "";
        if (signal.aborted) return;
        await pace(data.byteLength,signal);
        if (signal.aborted) return;
        const start = performance.now();
        const next = await request(job, "chunk", data, sha);
        if (signal.aborted) return;
        if (next.received === job.received) throw {retry: true};
        const rate = 1000 * data.byteLength / Math.max(1,performance.now() - start);
        job.throughput = job.throughput ? .5 * job.throughput + .5 * rate : rate;
        acknowledge(job, next.received);
        job.sent = job.received;
        measure(job);
      }
      transition(job, "finishing", "Verifying");
      const result = await request(job, "finish", {name: job.target, replace: job.replace});
      if (!signal.aborted) complete(job, result);
    }

    function blocked(job) {
      if (!expired && !locked) return false;
      const reason = expired ? "session" : "locked";
      transition(job, reason, expired ? "Sign in to continue" : "Upload password required");
      if (!prompted) { prompted = true; onAuth?.(reason); }
      return true;
    }

    function failed(job, error) {
      if (error.code === 401 || (error.code === 403 && error.body?.error === "locked")) {
        if (error.code === 401) expired = true;
        else locked = true;
        blocked(job);
      } else if (error.op === "finish" && (error.code === 409 || error.code === 400)) {
        job.revision = error.body?.revision;
        job.replace = undefined;
        transition(job, "conflict", error.code === 409 ? "Name already exists" : "Choose another name");
      } else if (error.retry && job.tries < 5) {
        if (job.state === "uploading") job.throughput = chunkSize(job) / 4;
        const delay = 1000 * 2 ** job.tries++;
        transition(job, "retrying", "Retrying in " + delay / 1000 + " s");
        job.timer = setTimeout(() => {
          transition(job, "queued", "Queued");
          pump();
        }, delay);
      } else if (error.name === "NotReadableError" || error.name === "NotFoundError") {
        job.file = null;
        transition(job, "select", "Reselect the original file");
      } else {
        // A rejected filename never obtained a server ID. Don't strand the
        // row by repeating the same invalid initialization on cancellation.
        if (!job.id && error.op === "init" && error.code >= 400 && error.code < 500 && !error.retry) {
          job.started = false;
          if (job.discard) { release(job); remove(job); return; }
        }
        transition(job, "error", error.body?.error || (error.code ? "HTTP " + error.code : "Transfer interrupted"));
      }
    }

    function pump() {
      if (stopped) return;
      for (const job of jobs.values()) {
        if (busy >= 2) break;
        if (job.controller || job.state !== "queued" || blocked(job)) continue;
        busy++;
        job.controller = new AbortController();
        const {signal} = job.controller;
        run(job, signal).catch(error => {
          if (!signal.aborted) failed(job, error);
        }).finally(() => {
          job.controller = null;
          busy--;
          pump();
        });
      }
    }

    function add(selection, destination = dir) {
      if (stopped) return;
      for (const entry of selection) {
        const file = entry.file || entry;
        const sub = entry.relPath ?? (file.webkitRelativePath || "").split("/").slice(0, -1).join("/");
        const folder = [destination === "." ? "" : destination, sub].filter(Boolean).join("/") || ".";
        const job = create({key: randomId(), name: file.name, target: file.name, dir: folder,
          size: file.size, modified: file.lastModified, created: Date.now(), received: 0}, file);
        transition(job, "queued", "Queued");
        remember(job);
      }
      pump();
    }

    function records() {
      const records = [];
      try {
        for (const k of Object.keys(localStorage)) {
          if (!k.startsWith(prefix)) continue;
          try {
            const row = JSON.parse(localStorage.getItem(k));
            if (k === prefix + row.key && /^[a-f0-9]{32}$/.test(row.key) &&
                (!row.id || /^[a-f0-9]{32}$/.test(row.id)) &&
                typeof row.name === "string" && typeof row.dir === "string" &&
                Number.isSafeInteger(row.size) && row.size >= 0) records.push(row);
          } catch {}
        }
      } catch {}
      return records.sort((a, b) => a.created - b.created);
    }

    async function restore(record) {
      const job = create(record, null);
      // Leave the persisted pause intact even across consecutive reloads.
      job.saved = true;
      job.state = "starting";
      job.detail = "Restoring transfer";
      draw(job);
      const file = await files(await database, "get", job.key);
      if (stopped || !jobs.has(job.key) || job.state !== "starting" || job.discard !== record.discard) return;
      if (file instanceof Blob && file.size === job.size && reserved + file.size <= BUDGET) {
        job.file = file;
        reserved += file.size;
        job.reserved = job.backed = true;
      }
      if (record.state === "paused" || record.state === "error") {
        transition(job, record.state, record.detail);
      } else {
        enqueue(job);
      }
    }

    function storageChanged(event) {
      if (!event.key?.startsWith(prefix)) return;
      const job = jobs.get(event.key.slice(prefix.length));
      if (!job || job.state === "done") return;
      // Ignore delayed events about already superseded records.
      try {
        const current = localStorage.getItem(event.key);
        if (current && JSON.parse(current).tab === tab) return;
      } catch { return; }
      if (job.reserved) reserved -= job.size;
      job.reserved = false;
      remove(job);
    }

    function unblock() {
      prompted = false;
      for (const job of jobs.values()) {
        if (job.state === "session" || job.state === "locked") transition(job, "queued", "Queued");
      }
      pump();
    }

    async function destroy() {
      stopped = true;
      channel?.close();
      window.removeEventListener("storage", storageChanged);
      for (const job of jobs.values()) remove(job);
      try {
        for (const k of Object.keys(localStorage)) if (k.startsWith(prefix)) localStorage.removeItem(k);
      } catch {}
      const db = await database;
      await files(db, "clear");
      db?.close();
    }

    // A new tab must not steal the source File from an active upload in
    // another tab. Probe live owners before reclaiming interrupted records.
    let channel;
    const owners = new Set();
    try {
      channel = new BroadcastChannel("onesvd-transfers-" + rootId);
      channel.onmessage = ({data}) => {
        if (data?.probe) channel.postMessage({owner:tab});
        if (data?.owner) owners.add(data.owner);
      };
    } catch { /* Private browsing can disable cross-tab messaging. */ }
    window.addEventListener("storage", storageChanged);
    const previous = records();
    if (previous.length) {
      channel?.postMessage({probe:tab});
      setTimeout(() => {
        if (stopped) return;
        const pending = new Set(previous.map(job => job.key));
        for (const record of records()) {
          if (pending.has(record.key) && !jobs.has(record.key) && !owners.has(record.tab)) restore(record);
        }
      },channel ? 250 : 0);
    }
    notify();
    return {
      add, destroy,
      limit() { return limit; },
      setLimit(value) {
        if (!Number.isInteger(value) || value < 0 || value > 1048576) return;
        nextSlot = 0;
        limit = value;
        try { localStorage.setItem(preference,String(limit)); } catch {}
      },
      setDir(value) { dir = value || "."; },
      setLocked(value) {
        if (locked === value) return;
        locked = value;
        if (!locked) { unblock(); return; }
        // On deliberate relock, pause active requests without immediately
        // reopening the password prompt. Unlock will query the saved offset.
        for (const job of jobs.values()) {
          if (!running.has(job.state)) continue;
          stop(job);
          transition(job, "locked", "Unlock to continue");
        }
      },
      resumeSession() { expired = false; unblock(); },
      clearCompleted() { for (const job of jobs.values()) if (job.state === "done") remove(job); },
      active() { return Array.from(jobs.values()).filter(job => running.has(job.state)).length; }
    };
  }

  window.OneSVDTransfers = {start};
})();
