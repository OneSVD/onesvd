// The server performs scheduled and on-demand verification without a browser.
(() => {
  "use strict";
  const app = window.OneSVD;
  if (!app) return;
  const dialog = document.createElement("dialog");
  dialog.className = "modal integrity-panel";
  dialog.setAttribute("aria-label","Integrity and hash history");
  dialog.innerHTML = '<div class="modal-head"><h2 class="modal-title">Integrity &amp; hash history</h2>' +
    '<button class="modal-close" aria-label="Close" data-close>×</button></div>' +
    '<div class="watch-root" hidden><div>Watched folder<bdi id="watched-path" dir="ltr"></bdi></div>' +
    '<button type="button" class="copy-path" aria-label="Copy watched folder path"><span role="status">Copy</span></button></div>' +
    '<div class="verify-head"><div><strong></strong><p></p></div><button class="mbtn mbtn--go" id="verify-now">Verify now</button></div>' +
    '<div class="schedule-row"><span id="schedule-current"></span>' +
    '<button class="mbtn" id="schedule-toggle" aria-expanded="false" aria-controls="schedule-form" disabled>Schedule</button></div>' +
    '<form id="schedule-form" hidden><fieldset><label for="schedule-interval">Full checks for this vault</label>' +
    '<select class="ginput" id="schedule-interval" aria-describedby="schedule-hint">' +
    '<option value="default">Server default</option><option value="0">Off · Manual only</option>' +
    '<option value="3600">Hourly</option><option value="21600">Every 6 hours</option>' +
    '<option value="86400">Daily</option><option value="604800">Weekly</option><option value="custom">Custom</option></select>' +
    '<div id="schedule-custom" hidden><label for="schedule-count">Every</label>' +
    '<input class="ginput" id="schedule-count" type="number" required min="1" step="1" inputmode="numeric">' +
    '<select class="ginput" id="schedule-unit" aria-label="Time unit">' +
    '<option value="1">Seconds</option><option value="60">Minutes</option>' +
    '<option value="3600">Hours</option><option value="86400">Days</option></select></div>' +
    '<p id="schedule-hint"></p><p id="schedule-error" role="alert"></p>' +
    '<div class="modal-actions"><button class="mbtn mbtn--ghost" type="button" id="schedule-cancel">Cancel</button>' +
    '<button class="mbtn mbtn--go" id="schedule-save">Apply</button></div></fieldset></form>' +
    '<p id="schedule-feedback" role="status"></p>' +
    '<p class="integrity-warning" role="status"></p>' +
    '<div class="verify-tabs"><button data-tab="alerts">Alerts</button><button data-tab="changes">Changes</button>' +
    '<button data-tab="checks">Scans</button></div>' +
    '<div class="verify-toolbar"><input class="ginput" type="search" placeholder="Filter by file path" aria-label="Filter by file path">' +
    '<button class="mbtn" id="review">Mark reviewed</button></div>' +
    '<div class="verify-list"></div><button class="mbtn" id="older" hidden>Older changes</button>';
  document.body.append(dialog);
  const $ = selector => dialog.querySelector(selector);
  const watched = $("#watched-path"), copyLabel = $(".copy-path span");
  let copyTimer;
  $(".copy-path").onclick = async () => {
    const ok = await app.copy(watched.textContent);
    if (!dialog.open) return;
    copyLabel.textContent = ok ? "Copied" : "Failed";
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => copyLabel.textContent = "Copy", 1500);
  };
  const list = $(".verify-list"), field = $(".verify-toolbar input"), go = $("#verify-now"), review = $("#review"), more = $("#older");
  const date = at => new Date(at * 1000).toLocaleString();
  const tabs = Array.from(dialog.querySelectorAll("[data-tab]"));
  let latest, timer, page, request = 0, current = "alerts", searchTimer, displayed;
  const schedule = $("#schedule-form"), toggle = $("#schedule-toggle"), interval = $("#schedule-interval");
  const count = $("#schedule-count"), unit = $("#schedule-unit"), feedback = $("#schedule-feedback");
  const units = [86400,3600,60,1];
  const unitFor = seconds => units.find(n => seconds % n === 0) || 1;
  function frequency(seconds) {
    const preset = interval.querySelector('option[value="' + seconds + '"]');
    if (preset) return preset.textContent;
    const n = unitFor(seconds), amount = seconds / n;
    const label = unit.querySelector('option[value="' + n + '"]').textContent.toLowerCase();
    return "Every " + (amount === 1 ? label.slice(0,-1) : amount.toLocaleString() + " " + label);
  }
  function selection() {
    if (interval.value === "default") return null;
    if (interval.value === "custom") return count.valueAsNumber * Number(unit.value);
    return Number(interval.value);
  }
  function scheduleHint() {
    const custom = interval.value === "custom";
    $("#schedule-custom").hidden = count.disabled = !custom;
    count.max = 365 * 86400 / Number(unit.value);
    const seconds = selection() ?? latest.default_interval;
    const hint = $("#schedule-hint");
    hint.classList.toggle("frequent",seconds > 0 && seconds < 3600);
    hint.textContent = !latest.persistent ? "Saving a schedule requires persistent integrity history." :
      custom && !count.validity.valid ? "Choose a whole number between 1 and " + Number(count.max).toLocaleString() + "." :
      seconds === 0 ? "Use Verify now to run a check manually." :
      (seconds < 3600 ? "Frequent checks reread every file and can keep your disk busy. " : "") +
      "Timed from the last full check or initial scan. Overdue checks run immediately.";
  }
  function editSchedule(open) {
    schedule.hidden = !open;
    toggle.setAttribute("aria-expanded",String(open));
    feedback.textContent = $("#schedule-error").textContent = "";
    if (!open) { if (dialog.open) toggle.focus(); return; }
    // Initialize only on open. Live watcher updates must leave unsaved edits intact.
    const seconds = latest.interval || 86400;
    unit.value = unitFor(seconds);
    count.value = seconds / Number(unit.value);
    interval.value = latest.customized ? String(latest.interval) : "default";
    if (!interval.value) interval.value = "custom";
    scheduleHint();
    interval.focus();
  }
  toggle.onclick = () => editSchedule(schedule.hidden);
  $("#schedule-cancel").onclick = () => editSchedule(false);
  schedule.oninput = () => { $("#schedule-error").textContent = ""; scheduleHint(); };
  schedule.onsubmit = e => {
    e.preventDefault();
    if (!latest.persistent || toggle.disabled) return;
    const value = selection();
    app.writable(async () => {
      toggle.disabled = $("fieldset").disabled = true;
      $("#schedule-save").textContent = "Saving…";
      try {
        const response = await fetch("/api/integrity/schedule", {
          method:"POST", headers:{"Content-Type":"application/json"},
          body:JSON.stringify({interval:value})
        });
        if (response.status === 401) { app.requestAuth("session"); return; }
        if (response.status === 403) { app.requestAuth("locked"); return; }
        const state = await response.json().catch(() => null);
        if (!response.ok || !state) throw new Error(state?.error || "Could not save schedule. Try again.");
        summary(state);
        editSchedule(false);
        feedback.textContent = "Schedule saved for this vault.";
      } catch(error) { $("#schedule-error").textContent = error.message; }
      finally {
        toggle.disabled = $("fieldset").disabled = false;
        $("#schedule-save").textContent = "Apply";
        if (dialog.open && schedule.hidden) toggle.focus();
      }
    });
  };
  function element(tag, text) {
    const el = document.createElement(tag);
    el.textContent = text;
    return el;
  }
  function badge() {
    const button = document.querySelector(".integrity-open");
    if (!latest || !button) return;
    const alerts = latest.alerts;
    const checking = latest.running || latest.queued;
    const label = alerts ? alerts + (alerts === 1 ? " alert" : " alerts") : checking ? "Verifying" : "Integrity";
    button.classList.toggle("has-alert",Boolean(alerts || latest.error));
    button.classList.toggle("is-checking",checking);
    button.querySelector("span").textContent = label;
    button.title = label + " · View hash history";
    button.setAttribute("aria-label",button.title);
  }
  function summary(state) {
    const was = latest;
    latest = state;
    badge();
    if (state.alerts > (was?.alerts || 0)) {
      app.toast("File changes need review. Open Integrity.",true);
    }
    if (!dialog.open) return;
    const checking = state.running || state.queued;
    go.disabled = checking;
    go.textContent = checking ? "Verifying…" : "Verify now";
    $(".verify-head strong").textContent = state.verified ? "Last verified " + date(state.verified) : "Awaiting first full verification";
    $(".verify-head p").textContent = state.next ? "Next full check " + date(state.next) : "Scheduled checks disabled";
    toggle.disabled = $("fieldset").disabled;
    $("#schedule-current").textContent = frequency(state.interval) + (state.customized ? "" : " · Server default");
    interval.options[0].textContent = "Server default · " + frequency(state.default_interval);
    $("#schedule-save").disabled = !state.persistent;
    if (!schedule.hidden) scheduleHint();
    $(".integrity-warning").textContent = state.error || (!state.persistent ? "Integrity history is available for this session only." : "");
    tabs[0].textContent = "Alerts · " + state.alerts;
    review.hidden = current !== "alerts" || !state.alerts || field.value !== "";
    clearTimeout(timer);
    if (checking) timer = setTimeout(() => load(), 800);
  }
  function hashBlock(line, label, hash) {
    if (!hash) return;
    const text = element("code",hash);
    text.title = "Copy " + label;
    const button = element("button",label);
    button.type = "button";
    button.className = "history-hash";
    button.append(text);
    button.onclick = async () => {
      const ok = await app.copy(hash);
      const previous = button.firstChild;
      previous.textContent = ok ? "Copied" : "Failed";
      setTimeout(() => previous.textContent = label,1300);
    };
    line.append(button);
  }
  function row(change) {
    const line = document.createElement("article");
    const scan = change.root !== undefined;
    const kind = scan ? (change.full ? "Full verification" : "Folder scan") : change.kind;
    line.classList.toggle("is-alert",!!change.alert);
    line.append(element("time",date(change.at)),element("strong",kind));
    if (scan) {
      line.append(element("p",change.files.toLocaleString() + " files · " + change.bytes.toLocaleString() + " bytes"));
      hashBlock(line,"Root",change.root);
    } else {
      line.append(element("p",change.path));
      if (change.kind === "Hash mismatch") {
        line.append(element("small","Content changed while size and modification time stayed the same. Check against a known good copy."));
      }
      hashBlock(line,"Before",change.before);
      hashBlock(line,"After",change.after);
    }
    return line;
  }
  async function load(append = false) {
    const id = ++request;
    const checks = current === "checks";
    for (const tab of tabs) tab.setAttribute("aria-pressed",String(current === tab.dataset.tab));
    $(".verify-toolbar").hidden = checks;
    const params = new URLSearchParams({q:field.value,alerts:current === "alerts" ? "1" : "0"});
    if (append && page) params.set("before",page);
    try {
      const response = await fetch("/api/integrity?" + params);
      if (id !== request || !dialog.open) return;
      if (response.status === 401) { app.requestAuth("session"); return; }
      if (!response.ok) throw new Error("Integrity history unavailable.");
      const data = await response.json();
      if (id !== request || !dialog.open) return;
      if (watched.textContent !== data.watched_path) watched.textContent = data.watched_path;
      $(".watch-root").hidden = !data.watched_path;
      if (!append) {
        list.replaceChildren();
        list.scrollTop = 0;
        displayed = data.summary.latest;
      }
      summary(data.summary);
      const rows = checks ? data.checks : data.changes;
      for (const change of rows) list.append(row(change));
      if (!list.children.length) list.append(element("p",field.value ? "No matching history." :
        (current === "alerts" ? "No changes need review." : "No history yet.")));
      page = rows.at(-1)?.id;
      more.hidden = checks || !data.more;
      review.hidden ||= data.more;
    } catch(error) { $(".integrity-warning").textContent = error.message; }
  }
  async function command(route) {
    try {
      const response = await fetch("/api/integrity/" + route,{method:"POST"});
      if (response.status === 401) app.requestAuth("session");
      else if (response.status === 403) app.requestAuth("locked");
      else if (!response.ok) throw new Error("Request failed. Try again.");
      else await load();
    } catch(error) { $(".integrity-warning").textContent = error.message; }
  }
  go.onclick = () => app.writable(() => command("verify"));
  review.onclick = () => app.writable(() => command("ack?through=" + displayed));
  more.onclick = () => load(true);
  for (const tab of tabs) tab.onclick = () => { current=tab.dataset.tab; field.value=""; load(); };
  field.oninput = () => { clearTimeout(searchTimer); searchTimer=setTimeout(() => load(),180); };
  dialog.onclose = () => {
    clearTimeout(timer);
    clearTimeout(searchTimer);
    clearTimeout(copyTimer);
    request++;
    editSchedule(false);
    $(".watch-root").hidden = true;
    watched.textContent = "";
    copyLabel.textContent = "Copy";
  };
  function show() {
    current = latest?.alerts ? "alerts" : "checks";
    field.value = "";
    dialog.showModal();
    load();
  }
  window.addEventListener("onesvd:integrity", e => {
    const state=e.detail;
    const changed = latest?.latest !== state.latest || latest?.verified !== state.verified || latest?.alerts !== state.alerts;
    summary(state);
    if (dialog.open && changed) load();
  });
  window.addEventListener("onesvd:view",badge);
  document.addEventListener("click",event => {
    if (event.target.closest(".integrity-open,[data-integrity]")) {
      const menu = document.querySelector(".sb-version");
      if (menu) menu.open = false;
      show();
    }
  });
  if (location.hash === "#integrity") show();
})();
