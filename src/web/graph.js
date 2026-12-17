// Progressive enhancement for the Rust-rendered graph page. No browser
// storage, app framework or extra copy of the tree in the HTML is needed.
(() => {
  "use strict";
  const palette = ["#ff6b6b", "#ffa94d", "#ffd43b", "#a88bfa", "#4dabf7",
    "#38d9a9", "#f783ac", "#9cc2ff", "#e599f7", "#63e6be"];
  const perBranch = 120, maxNodes = 4000, radius = 7, gap = 150, level = 72;
  const dots = hash => hash.slice(0, 4) + "····" + hash.slice(-4);
  const parent = path => path.includes("/") ? path.slice(0, path.lastIndexOf("/")) : ".";
  const clamp = (n, lo, hi) => Math.max(lo, Math.min(hi, n));
  const title = node => node.path === "." ? "root" : node.name;

  function size(bytes) {
    let i = 0;
    while (bytes >= 1024 && i < 5) { bytes /= 1024; i++; }
    return bytes.toFixed(i && bytes < 10 ? 1 : 0) + " " + ["B", "KB", "MB", "GB", "TB", "PB"][i];
  }

  function svg(tag, attrs, text) {
    const el = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [name, value] of Object.entries(attrs)) el.setAttribute(name, value);
    if (text != null) el.textContent = text;
    return el;
  }

  function element(tag, cls, text) {
    const el = document.createElement(tag);
    el.className = cls;
    if (text != null) el.textContent = text;
    return el;
  }

  // Group matching file bytes over the entire tree, including closed folders.
  function duplicates(tree) {
    const seen = new Map(), groups = new Map();
    function visit(n) {
      if (n.type === "file" && n.sha256) {
        const hash = n.sha256;
        const first = seen.get(hash);
        if (!first) seen.set(hash, n.path);
        else {
          if (!groups.has(hash)) groups.set(hash, { hash, size: n.size || 0, paths: [first] });
          groups.get(hash).paths.push(n.path);
        }
      }
      if (n.children) n.children.forEach(visit);
    }
    visit(tree);
    const list = Array.from(groups.values());
    for (const g of list) g.wasted = (g.paths.length - 1) * g.size;
    list.sort((a, b) => b.wasted - a.wasted || b.paths.length - a.paths.length);
    list.forEach((g, i) => g.color = palette[i % palette.length]);
    return { list, groups };
  }

  function explorer(dialog) {
    const $ = selector => dialog.querySelector(selector);
    const canvas = $(".graph-svg"), plot = $(".graph-svg > g"), box = $(".graph-scroll");
    const search = $(".graph-search input"), rootButton = $(".graph-roothash");
    const legend = $(".dup-legend"), list = $(".dup-list"), pager = $(".dup-pager");
    const pop = $(".node-pop"), note = $(".graph-note"), close = $(".graph-close");
    const small = matchMedia("(max-width: 740px)");
    const expanded = new Set(["."]), unlimited = new Set();
    const controller = new AbortController();
    let tree, dups, items = [], width = 0, height = 0, page = 0;
    let selected = "", query = "", pending = false, fetching = false, noteTimer;
    let zoom = 1, tx = 0, ty = 0, autoFit = true, skipClick = false;
    let picked = null;
    for (let path = dialog.dataset.focus; path && path !== "."; path = parent(path)) expanded.add(path);

    function message(text) {
      clearTimeout(noteTimer);
      note.textContent = text;
      note.hidden = false;
      noteTimer = setTimeout(() => note.hidden = true, 2200);
    }

    async function copy(value, label) {
      const ok = await window.OneSVD.copy(value);
      message(ok ? label + " copied" : "Could not copy " + label.toLowerCase());
    }

    function hideActions() {
      pop.hidden = true;
      picked = null;
    }

    function actions(item) {
      const n = item.node, dir = n.type === "directory";
      const path = encodeURIComponent(n.path);
      const link = dir ? "/zip?path=" + path : window.OneSVD.fileUrl(n.path);
      picked = item;
      $(".node-name").textContent = title(n);
      $(".node-name").title = n.path;
      $(".node-delete").hidden = n.path === ".";
      $(".node-delete").href = "/?dir=" + encodeURIComponent(parent(n.path)) + "&action=delete&path=" + path;
      $(".node-download").href = dir ? link : "/download?path=" + path;
      $(".node-download").title = dir ? "Download as zip" : "Download";
      $(".node-link").title = dir ? "Copy zip link" : "Copy link";
      for (const control of pop.querySelectorAll(".node-acts [title]")) {
        control.setAttribute("aria-label", control.title);
      }
      $(".node-link").onclick = () => { hideActions(); copy(location.origin + link, "Link"); };
      $(".node-hash").onclick = () => { hideActions(); copy(n.sha256, "Hash"); };
      pop.hidden = false;
      const x = item.x * zoom + tx, y = item.y * zoom + ty;
      pop.style.left = clamp(x, 8, plotWidth() - pop.offsetWidth - 8) + "px";
      pop.style.top = clamp(y > pop.offsetHeight + 18 ? y - pop.offsetHeight - 12 : y + 16,
        8, box.clientHeight - pop.offsetHeight - 8) + "px";
      $(".node-link").focus({preventScroll: true});
    }

    function plotWidth() {
      return box.clientWidth - (!legend.hidden && legend.open && !small.matches ? legend.offsetWidth + 16 : 0);
    }

    function transform() {
      hideActions();
      plot.setAttribute("transform", "translate(" + tx + " " + ty + ") scale(" + zoom + ")");
      $(".graph-zlvl").textContent = (zoom < .01 ? "<1" : Math.round(zoom * 100)) + "%";
    }

    function fit() {
      if (!width || !height) return;
      const cw = plotWidth(), ch = box.clientHeight;
      const top = !legend.hidden && (!legend.open || small.matches) ? 54 : 0;
      zoom = Math.max(.001, Math.min(5, (cw - 32) / width, (ch - top - 32) / height));
      tx = (cw - width * zoom) / 2;
      ty = top + Math.max(16, (ch - top - height * zoom) / 2);
      autoFit = true;
      transform();
    }

    function zoomAt(factor, x = plotWidth() / 2, y = box.clientHeight / 2) {
      const next = clamp(zoom * factor, .001, 5);
      tx = x - (x - tx) * next / zoom;
      ty = y - (y - ty) * next / zoom;
      zoom = next;
      autoFit = false;
      transform();
    }

    // Keep names out of selectors and markup. The browser creates text nodes
    // for filenames, tooltips and hashes, including unusual Unicode names.
    function bubble(item, previous) {
      const { node: n, more, x, y, open, depth } = item;
      const folder = n.type === "directory", hasKids = !!n.children?.length;
      const group = !folder && dups.groups.get(n.sha256);
      const name = more ? "+" + more + " more" : title(n);
      const chars = Array.from(name);
      const short = chars.length > 20 ? chars.slice(0, 10).join("") + "…" + chars.slice(-8).join("") : name;
      const el = svg("g", {class: "bubble", transform: "translate(" + x + " " + y + ")",
        tabindex: 0, role: "button", "aria-label": name});
      item.el = el;
      el.style.animationDelay = depth * 60 + 30 + "ms";
      el.classList.add(more ? "is-more" : folder ? "is-dir" : "is-file");
      if (!more && n.path === ".") el.classList.add("is-root");
      if (!more && previous.has(n.path) && previous.get(n.path) !== n.sha256) el.classList.add("is-changed");
      if (!more && group) {
        el.classList.add("is-dup");
        el.style.setProperty("--dup", group.color);
      }
      const hint = !more && hasKids ? " — " + n.children.length + " items, click to " + (open ? "collapse" : "expand") : "";
      el.append(svg("title", {}, name + hint), svg("rect", {x:-14, y:-15, width:gap-2, height:33, fill:"transparent"}),
        svg("circle", {r:more ? radius-1 : radius}),
        svg("text", {x:radius+6, y:more ? 3 : -1, class:"bubble-label"}, short));
      if (!more) {
        if (hasKids) el.setAttribute("aria-expanded", open);
        if (hasKids && !open) {
          el.classList.add("is-collapsed");
          el.append(svg("text", {x:0,y:0.5,class:"bubble-plus"}, "+"));
        }
        const hash = svg("text", {x:radius+6,y:11,class:"bubble-hash"}, dots(n.sha256));
        hash.prepend(svg("title", {}, n.sha256 + "\n(click to copy)"));
        el.append(hash);
      }
      el.onclick = e => {
        if (skipClick && e.detail) return;
        if (more) {
          if (items.length >= maxNodes || unlimited.has(n.path)) {
            window.OneSVD.navigate("/?dir=" + encodeURIComponent(n.path));
            return;
          }
          unlimited.add(n.path);
        } else if (e.target.closest(".bubble-hash")) {
          copy(n.sha256, "Hash");
          return;
        } else if (hasKids && !query && !selected) {
          if (open) expanded.delete(n.path);
          else expanded.add(n.path);
        } else {
          actions(item);
          return;
        }
        redraw(true);
        if (e.detail === 0) items.find(i => i.node === n)?.el.focus({preventScroll:true});
      };
      el.onkeydown = e => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          el.dispatchEvent(new MouseEvent("click", {bubbles:true}));
        }
      };
      return el;
    }

    function highlight(hash) {
      plot.classList.toggle("is-spotlight", !!(query || hash));
      for (const i of items) {
        const on = !i.more && (query ? i.match : hash && i.node.type === "file" && i.node.sha256 === hash);
        i.el.classList.toggle("is-focus", !!on);
      }
    }

    // Retain the scanner's child order, the same order used to hash each
    // parent. Search visits the entire tree but draws only matching branches.
    function redraw(refit) {
      if (!tree) return;
      hideActions();
      const previous = new Map(items.filter(i => !i.more).map(i => [i.node.path, i.node.sha256]));
      const matches = new Set(), relevant = new Set();
      function filter(n) {
        const own = query ? title(n).toLowerCase().includes(query) || n.sha256.includes(query)
          : n.type === "file" && n.sha256 === selected;
        if (own) matches.add(n);
        let show = own;
        for (const child of n.children || []) if (filter(child)) show = true;
        if (show) relevant.add(n);
        return show;
      }
      if (query || selected) filter(tree);
      $(".graph-search output").textContent = query ? matches.size + (matches.size === 1 ? " match" : " matches") : "";
      let leaf = 0, maxDepth = 0;
      items = [];
      function visit(n, depth, ancestor, more = 0) {
        maxDepth = Math.max(maxDepth, depth);
        const kids = n.children || [];
        const open = !more && (query ? relevant.has(n) : expanded.has(n.path) || relevant.has(n));
        const item = {node:n, depth, ancestor, more, open, match:matches.has(n), y:depth * level + 50};
        items.push(item);
        let first, last;
        if (open && kids.length) {
          // Selecting a duplicate group should reveal it even if its hash
          // sorts beyond the first page of a very wide directory.
          const filterKids = query || (selected && kids.length > perBranch);
          const visible = filterKids ? kids.filter(child => relevant.has(child)) : kids;
          const cap = filterKids || unlimited.has(n.path) ? visible.length : perBranch;
          let shown = 0;
          while (shown < Math.min(cap, visible.length) && items.length < maxNodes - 1) {
            last = visit(visible[shown++], depth + 1, item);
            first ||= last;
          }
          if (shown < visible.length && items.length < maxNodes) {
            last = visit(n, depth + 1, item, visible.length - shown);
            first ||= last;
          }
        }
        item.x = first ? (first.x + last.x) / 2 : leaf++ * gap + 40;
        return item;
      }
      visit(tree, 0);
      width = leaf * gap + 80;
      height = (maxDepth + 1) * level + 60;
      // On a phone, stack siblings down the long axis to keep labels legible.
      const sideways = small.matches;
      if (sideways) {
        for (const item of items) {
          item.y = 32 + ((item.x - 40) / gap) * 58;
          item.x = 20 + item.depth * 154;
        }
        width = (maxDepth + 1) * 154 + 16;
        height = leaf * 58 + 6;
      }
      const fragment = document.createDocumentFragment();
      for (const {ancestor:a, x, y, depth} of items) {
        if (!a) continue;
        const middle = (a.y + y) / 2;
        const bend = x - 32;
        const line = svg("path", {class:"graph-edge",pathLength:1,d: sideways ?
          "M" + a.x + "," + a.y + " C" + bend + "," + a.y + " " + bend + "," + y + " " + (x - radius) + "," + y :
          "M" + a.x + "," + (a.y + radius) + " C" + a.x + "," + middle + " " + x + "," + middle + " " + x + "," + (y - radius)});
        line.style.animationDelay = depth * 60 + "ms";
        fragment.append(line);
      }
      for (const item of items) fragment.append(bubble(item, previous));
      plot.classList.toggle("animated", items.length <= 160 && !query && refit);
      plot.replaceChildren(fragment);
      highlight(selected);
      if (refit || autoFit) fit();
    }

    function legendPage() {
      if (!dups || legend.hidden) return;
      const per = Math.max(1, Math.floor((box.clientHeight - 134) / 55));
      const groups = dups.list;
      page = clamp(page, 0, Math.ceil(groups.length / per) - 1);
      const start = page * per, end = Math.min(start + per, groups.length);
      list.replaceChildren();
      for (let i = start; i < end; i++) {
        const g = groups[i];
        const button = element("button", "dup-item");
        button.style.setProperty("--dup", g.color);
        button.title = g.paths.slice(0, 50).join("\n") + (g.paths.length > 50 ? "\n…" : "");
        button.setAttribute("aria-pressed", g.hash === selected);
        const info = element("span", "dup-info", g.paths.length + "× · " + size(g.size) + " each");
        info.append(element("code", "", g.hash.slice(0, 12) + " · " + size(g.wasted) + " wasted"));
        button.append(element("span", "dup-swatch", i + 1), info);
        button.onmouseenter = () => highlight(g.hash);
        button.onmouseleave = () => highlight(selected);
        button.onclick = () => {
          search.value = query = "";
          selected = selected === g.hash ? "" : g.hash;
          if (small.matches) legend.open = false;
          legendPage();
          redraw(true);
        };
        list.append(button);
      }
      pager.hidden = groups.length <= per;
      pager.firstElementChild.disabled = start === 0;
      pager.lastElementChild.disabled = end === groups.length;
      pager.querySelector("output").textContent = (start + 1) + "–" + end + " of " + groups.length;
    }

    async function refresh() {
      if (fetching) { pending = true; return; }
      fetching = true;
      try {
        const res = await fetch("/api/tree", {cache:"no-store", signal:controller.signal});
        if (!res.ok) throw Error("Tree unavailable");
        const next = await res.json();
        if (controller.signal.aborted || !dialog.isConnected) return;
        const first = !tree;
        tree = next;
        rootButton.querySelector("code").textContent = dots(tree.sha256);
        rootButton.title = "root " + tree.sha256 + " — click to copy";
        dups = duplicates(tree);
        if (!dups.groups.has(selected)) selected = "";
        if (legend.hidden) legend.open = !small.matches;
        legend.hidden = !dups.list.length;
        legend.querySelector("summary span").textContent = size(dups.list.reduce((s, g) => s + g.wasted, 0)) + " wasted";
        legendPage();
        redraw(first);
        $(".graph-loading").hidden = true;
      } catch (err) {
        if (controller.signal.aborted) return;
        if ($(".graph-loading").hidden) message("Could not refresh the tree");
        else dialog.close(); // retain the working server-rendered view
      } finally {
        fetching = false;
        if (pending && !controller.signal.aborted) { pending = false; refresh(); }
      }
    }

    const pointers = new Map();
    const point = e => {
      const rect = canvas.getBoundingClientRect();
      return { x:e.clientX - rect.left, y:e.clientY - rect.top };
    };
    canvas.onpointerdown = e => {
      if (e.button !== 0) return;
      hideActions();
      if (pointers.size === 0) skipClick = false;
      pointers.set(e.pointerId, point(e));
      // Capture on the initial target so a tap on a node still clicks it.
      e.target.setPointerCapture(e.pointerId);
    };
    canvas.onpointermove = e => {
      const old = pointers.get(e.pointerId);
      if (!old) return;
      const p = point(e), dx = p.x - old.x, dy = p.y - old.y;
      if (pointers.size === 1 && !skipClick && Math.abs(dx) + Math.abs(dy) < 4) return;
      skipClick = true;
      autoFit = false;
      canvas.classList.add("is-panning");
      pointers.set(e.pointerId, p);
      if (pointers.size === 2) {
        const other = [...pointers.values()].find(v => v !== p);
        const before = Math.hypot(old.x - other.x, old.y - other.y);
        if (before > 1) zoomAt(Math.hypot(p.x - other.x, p.y - other.y) / before, other.x, other.y);
      } else {
        tx += dx;
        ty += dy;
        transform();
      }
    };
    canvas.onlostpointercapture = e => {
      pointers.delete(e.pointerId);
      if (!pointers.size) canvas.classList.remove("is-panning");
    };
    canvas.addEventListener("wheel", e => {
      e.preventDefault();
      const p = point(e);
      zoomAt(e.deltaY < 0 ? 1.12 : 1 / 1.12, p.x, p.y);
    }, {passive:false});
    canvas.onkeydown = e => {
      if (e.key === "Home") fit();
      else if (e.key === "+" || e.key === "=") zoomAt(1.25);
      else if (e.key === "-") zoomAt(.8);
      else if (e.key.startsWith("Arrow")) {
        autoFit = false;
        tx += e.key === "ArrowLeft" ? 40 : e.key === "ArrowRight" ? -40 : 0;
        ty += e.key === "ArrowUp" ? 40 : e.key === "ArrowDown" ? -40 : 0;
        transform();
      } else return;
      e.preventDefault();
    };

    rootButton.onclick = () => { if (tree) copy(tree.sha256, "Root hash"); };
    $(".graph-plus").onclick = () => zoomAt(1.25);
    $(".graph-minus").onclick = () => zoomAt(.8);
    $(".graph-zlvl").onclick = $(".graph-zfit").onclick = fit;
    pager.firstElementChild.onclick = () => { page--; legendPage(); };
    pager.lastElementChild.onclick = () => { page++; legendPage(); };
    legend.ontoggle = () => { if (autoFit) fit(); };
    search.oninput = () => {
      query = search.value.trim().toLowerCase();
      selected = "";
      legendPage();
      redraw(true);
    };
    dialog.onclick = e => {
      if (e.target !== dialog) return;
      const r = dialog.getBoundingClientRect();
      if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) close.click();
    };
    dialog.oncancel = e => {
      e.preventDefault();
      if (picked) { picked.el.focus({preventScroll:true}); hideActions(); }
      else close.click();
    };
    let narrow = small.matches;
    const observer = new ResizeObserver(() => {
      if (narrow !== small.matches) {
        narrow = small.matches;
        legend.open = !narrow;
        if (tree) redraw(true);
      }
      legendPage();
      if (autoFit) fit();
    });
    observer.observe(box);
    dialog.showModal();
    refresh();
    return {
      dialog, refresh,
      destroy() {
        controller.abort();
        observer.disconnect();
        clearTimeout(noteTimer);
        dialog.close();
      }
    };
  }

  let active;
  function update() {
    const dialog = document.querySelector("dialog.mg-view");
    if (dialog === active?.dialog) return;
    active?.destroy();
    active = dialog?.showModal && window.ResizeObserver ? explorer(dialog) : null;
  }
  window.addEventListener("onesvd:view", update);
  window.addEventListener("onesvd:tree", () => active?.refresh());
  update();
})();
