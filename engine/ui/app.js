/* AeroDag engine console. Plain JS, no build step; served by the engine. */
(() => {
  "use strict";

  // ------------------------------------------------------------------ utils
  const $ = (s, r = document) => r.querySelector(s);
  const app = $("#app");
  const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
  const state = {
    me: undefined, // undefined = unknown, null = signed out
    authCfg: null,
    range: localStorage.getItem("aerodag.range") || "1h",
    timers: [],
    wfFilter: "RUNNING",
    search: "",
    expanded: new Set(),
    defs: new Map(),
    engineStatus: null,
  };

  async function api(path, opts = {}) {
    const init = { credentials: "same-origin", method: opts.method || "GET", headers: {} };
    if (opts.body !== undefined) {
      init.headers["content-type"] = "application/json";
      init.body = JSON.stringify(opts.body);
    }
    let res;
    try {
      res = await fetch(path, init);
    } catch (e) {
      const err = new Error("Engine unreachable");
      err.offline = true;
      throw err;
    }
    if (res.status === 401 && !path.startsWith("/api/auth/")) {
      state.me = null;
      go("#/login?next=" + encodeURIComponent(location.hash || "#/"));
      throw new Error("not signed in");
    }
    const data = await res.json().catch(() => ({}));
    if (!res.ok) {
      const err = new Error(data.error || res.statusText);
      err.status = res.status;
      throw err;
    }
    return data;
  }

  function toast(msg, err = false) {
    const t = $("#toast");
    t.textContent = msg;
    t.className = "toast show" + (err ? " err" : "");
    clearTimeout(toast._t);
    toast._t = setTimeout(() => (t.className = "toast"), 3200);
  }

  const every = (ms, fn) => state.timers.push(setInterval(fn, ms));
  const clearTimers = () => { state.timers.forEach(clearInterval); state.timers = []; };

  const shortId = (id) => "wf-" + String(id).replace(/-/g, "").slice(0, 6);
  const pad = (n) => String(n).padStart(2, "0");
  function fmtTime(ts) {
    if (!ts) return "—";
    const d = new Date(ts);
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  }
  function fmtDateTime(ts) {
    if (!ts) return "—";
    const d = new Date(ts);
    const today = new Date().toDateString() === d.toDateString();
    return today ? fmtTime(ts) : d.toLocaleDateString(undefined, { month: "short", day: "numeric" }) + " " + fmtTime(ts);
  }
  function fmtDur(ms) {
    if (ms == null || isNaN(ms)) return "—";
    ms = Math.max(0, ms);
    if (ms < 1000) return `${Math.round(ms)}ms`;
    const s = Math.floor(ms / 1000);
    if (s < 3600) return `${Math.floor(s / 60)}m ${pad(s % 60)}s`;
    if (s < 86400) return `${Math.floor(s / 3600)}h ${pad(Math.floor((s % 3600) / 60))}m`;
    return `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`;
  }
  const durOf = (from, to) => (from ? (to ? new Date(to) : new Date()) - new Date(from) : null);
  function ago(ts) {
    if (!ts) return "—";
    const s = Math.round((Date.now() - new Date(ts)) / 1000);
    if (s < 5) return "just now";
    if (s < 60) return `${s}s ago`;
    if (s < 3600) return `${Math.floor(s / 60)}m ago`;
    if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
    return `${Math.floor(s / 86400)}d ago`;
  }
  const fmtNum = (n) => Number(n || 0).toLocaleString();
  function fmtBytes(n) {
    const u = ["B", "KB", "MB", "GB", "TB"];
    let i = 0;
    while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
    return `${n.toFixed(n < 10 && i > 0 ? 1 : 0)} ${u[i]}`;
  }
  function fmtRate(bps) {
    if (bps >= 1e9) return (bps / 1e9).toFixed(1) + " GB/s";
    if (bps >= 1e6) return (bps / 1e6).toFixed(1) + " MB/s";
    if (bps >= 1e3) return (bps / 1e3).toFixed(0) + " KB/s";
    return Math.round(bps) + " B/s";
  }
  function fmtBits(bps) {
    const b = bps * 8;
    if (b >= 1e9) return (b / 1e9).toFixed(1) + " Gb/s";
    if (b >= 1e6) return (b / 1e6).toFixed(1) + " Mb/s";
    if (b >= 1e3) return (b / 1e3).toFixed(0) + " Kb/s";
    return Math.round(b) + " b/s";
  }
  function fmtUptime(s) {
    if (s < 60) return `${s}s`;
    if (s < 3600) return `${Math.floor(s / 60)}m`;
    if (s < 86400) return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
    return `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`;
  }
  const json = (v) => (v === null || v === undefined ? "—" : JSON.stringify(v, null, 2));

  const ICON = {
    ok: '<svg class="ico ico-ok" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="8" r="6.5"/><path d="M5 8.2l2 2 4-4.2"/></svg>',
    warn: '<svg class="ico ico-warn" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><path d="M8 1.8l6.6 11.7H1.4z" stroke-linejoin="round"/><path d="M8 6.3v3.4M8 11.4v.2"/></svg>',
    fail: '<svg class="ico ico-fail" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><circle cx="8" cy="8" r="6.5"/><path d="M5.7 5.7l4.6 4.6M10.3 5.7l-4.6 4.6"/></svg>',
    lock: '<svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><rect x="3" y="7" width="10" height="7.5" rx="1.5"/><path d="M5.2 7V5a2.8 2.8 0 015.6 0v2"/></svg>',
    eye: '<svg width="19" height="19" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.4"><path d="M1.5 10S4.5 4 10 4s8.5 6 8.5 6-3 6-8.5 6-8.5-6-8.5-6z"/><circle cx="10" cy="10" r="2.6"/></svg>',
    eyeOff: '<svg width="19" height="19" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.4"><path d="M1.5 10S4.5 4 10 4s8.5 6 8.5 6-3 6-8.5 6-8.5-6-8.5-6z"/><circle cx="10" cy="10" r="2.6"/><path d="M3 17L17 3"/></svg>',
    arrow: '<svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8"><path d="M3 8h9.5M8.5 4l4 4-4 4"/></svg>',
  };

  const brand = (href = "#/") => `
    <a class="brand" href="${href}">
      <svg class="brand-mark" viewBox="0 0 30 30"><rect x="0" y="4" width="10" height="10" fill="#ccff00"/><rect x="11.75" y="4.75" width="8.5" height="8.5" fill="none" stroke="#f2f2f2" stroke-width="1.5"/><rect x="11" y="15" width="10" height="10" fill="#ccff00"/></svg>
      <div><div class="brand-name">Aero<b>Dag</b></div><div class="brand-sub">engine console</div></div>
    </a>`;

  const statusPill = (s) => `<span class="pill status-${esc(s)}">${s === "RUNNING" ? '<span class="dot"></span>' : ""}${esc(cap(s))}</span>`;
  const cap = (s) => (s ? s.charAt(0) + s.slice(1).toLowerCase() : "");

  // ----------------------------------------------------------------- router
  function go(h) {
    if (location.hash !== h) location.hash = h;
    else route();
  }
  window.addEventListener("hashchange", route);

  async function loadAuthCfg() {
    if (!state.authCfg) {
      try { state.authCfg = await api("/api/auth/config"); }
      catch { state.authCfg = { auth: true, sso: false, version: "?", node: "engine", database: false, offline: true }; }
    }
    return state.authCfg;
  }

  async function ensureAuth() {
    if (state.me !== undefined && state.me !== null) return true;
    const cfg = await loadAuthCfg();
    if (!cfg.auth) { state.me = { email: null, auth: false }; return true; }
    try {
      state.me = await api("/api/auth/me");
      return true;
    } catch (e) {
      if (e.offline) { app.innerHTML = `<div class="page"><div class="offline">The engine is not reachable. Retrying…</div></div>`; setTimeout(route, 3000); return false; }
      go("#/login?next=" + encodeURIComponent(location.hash || "#/"));
      return false;
    }
  }

  async function route() {
    clearTimers();
    const h = location.hash || "#/";
    const [path, qs] = h.slice(1).split("?");
    const params = new URLSearchParams(qs || "");
    const parts = path.split("/").filter(Boolean).map(decodeURIComponent);
    window.scrollTo(0, 0);

    if (parts[0] === "login") return renderLogin(params.get("next"));
    if (!(await ensureAuth())) return;

    if (parts[0] === "workflows" && parts[1]) return renderWorkflow(parts[1]);
    if (parts[0] === "workflows") return renderWorkflows(params);
    if (parts[0] === "workers") return renderWorkers();
    if (parts[0] === "definitions" && parts[1]) return renderDefinition(parts[1], parts[2]);
    if (parts[0] === "definitions") return renderDefinitions();
    return renderOverview();
  }

  // ------------------------------------------------------------------ login
  async function renderLogin(next) {
    const cfg = await loadAuthCfg();
    if (!cfg.auth) return go("#/");
    const healthy = cfg.database && !cfg.offline;
    app.innerHTML = `
      <div class="login">
        <section class="login-hero">
          ${brand("#/login")}
          <h1>Every workflow.<span>One control plane.</span></h1>
          <p>Monitor engine health, track running jobs and recover failed workflows from a single console.</p>
          ${heroDag()}
          <div class="hero-foot">
            <span class="pill ${healthy ? "pill-lime" : "pill-red"}"><span class="dot"></span>${healthy ? "All systems operational" : cfg.offline ? "Engine unreachable" : "State store unreachable"}</span>
            <span class="mono dim">v${esc(cfg.version)}</span>
          </div>
        </section>
        <section class="login-form">
          <form class="login-card" id="login-form" novalidate>
            <h2>Sign in to AeroDag</h2>
            <p class="sub">Use your work account to access the console.</p>
            <button type="button" class="btn btn-lg" id="sso">${ICON.lock} Continue with SSO</button>
            <div class="or">OR</div>
            <div class="field">
              <div class="field-head"><label for="email">Work email</label></div>
              <input class="input" id="email" type="email" autocomplete="username" placeholder="you@company.com" required>
            </div>
            <div class="field">
              <div class="field-head"><label for="password">Password</label><a href="#" id="forgot">Forgot password?</a></div>
              <div class="pw-wrap">
                <input class="input" id="password" type="password" autocomplete="current-password" placeholder="••••••••" required>
                <button type="button" class="pw-toggle" id="pw-toggle" aria-label="Show password">${ICON.eyeOff}</button>
              </div>
            </div>
            <label class="check"><input type="checkbox" id="remember"> Keep me signed in for 30 days</label>
            <div class="form-msg" id="msg"></div>
            <button class="btn btn-primary btn-lg" type="submit" id="submit">Sign in ${ICON.arrow}</button>
            <div class="login-foot">Need access? <a href="#" id="contact">Contact your workspace admin</a></div>
          </form>
        </section>
      </div>`;

    const msg = (t, kind = "err") => { const m = $("#msg"); m.textContent = t; m.className = "form-msg " + kind; };
    $("#sso").onclick = () => msg("Single sign-on isn't configured for this engine. Sign in with your email and password.", "info");
    $("#forgot").onclick = (e) => { e.preventDefault(); msg("Ask your workspace admin to reset it (CONSOLE_PASSWORD on the engine).", "info"); };
    $("#contact").onclick = (e) => { e.preventDefault(); msg("The console login is set by your admin with CONSOLE_EMAIL and CONSOLE_PASSWORD on the engine.", "info"); };
    $("#pw-toggle").onclick = () => {
      const p = $("#password");
      const show = p.type === "password";
      p.type = show ? "text" : "password";
      $("#pw-toggle").innerHTML = show ? ICON.eye : ICON.eyeOff;
      $("#pw-toggle").setAttribute("aria-label", show ? "Hide password" : "Show password");
    };
    $("#email").addEventListener("input", () => msg(""));
    $("#password").addEventListener("input", () => msg(""));
    $("#login-form").onsubmit = async (e) => {
      e.preventDefault();
      const email = $("#email").value.trim();
      const password = $("#password").value;
      if (!email || !email.includes("@")) { msg("Enter your work email."); $("#email").focus(); return; }
      if (!password) { msg("Enter your password."); $("#password").focus(); return; }
      const btn = $("#submit");
      btn.disabled = true;
      btn.innerHTML = "Signing in…";
      try {
        state.me = await api("/api/auth/login", { method: "POST", body: { email, password, remember: $("#remember").checked } });
        go(next && next.startsWith("#/") && !next.startsWith("#/login") ? next : "#/");
      } catch (err) {
        msg(err.offline ? "The engine is not reachable." : err.message);
        btn.disabled = false;
        btn.innerHTML = `Sign in ${ICON.arrow}`;
      }
    };
    $("#email").focus();
  }

  function heroDag() {
    return `
      <svg class="hero-dag" viewBox="0 0 540 112" role="img" aria-label="A workflow: trigger, two tasks, done">
        <path d="M207 20 V4 H332 V20" fill="none" stroke="#3a3a3a" stroke-width="1.5"/>
        <rect x="18" y="31" width="42" height="42" fill="#ccff00"/>
        <line x1="60" y1="52" x2="175" y2="52" stroke="#ccff00" stroke-width="1.5"/>
        <line x1="239" y1="52" x2="300" y2="52" stroke="#3a3a3a" stroke-width="1.5"/>
        <line x1="364" y1="52" x2="478" y2="52" stroke="#3a3a3a" stroke-width="1.5"/>
        <rect x="175" y="20" width="64" height="64" fill="#0a0a0a" stroke="#ccff00" stroke-width="2">
          <animate attributeName="fill" values="#0a0a0a;#0a0a0a;#2c3800;#0a0a0a;#0a0a0a" keyTimes="0;0.22;0.32;0.45;1" dur="4.8s" repeatCount="indefinite"/>
        </rect>
        <rect x="300" y="20" width="64" height="64" fill="#0a0a0a" stroke="#ccff00" stroke-width="2">
          <animate attributeName="fill" values="#0a0a0a;#0a0a0a;#2c3800;#0a0a0a;#0a0a0a" keyTimes="0;0.5;0.6;0.72;1" dur="4.8s" repeatCount="indefinite"/>
        </rect>
        <rect x="478" y="31" width="42" height="42" fill="#f6ff00"/>
        <circle r="6" fill="#ccff00">
          <animateMotion path="M60 52 L478 52" keyPoints="0;0.28;0.28;0.58;0.58;1;1" keyTimes="0;0.2;0.32;0.5;0.62;0.85;1" calcMode="linear" dur="4.8s" repeatCount="indefinite"/>
        </circle>
        <text class="lbl" x="39" y="104" text-anchor="middle">trigger</text>
        <text class="lbl" x="207" y="104" text-anchor="middle">task</text>
        <text class="lbl" x="332" y="104" text-anchor="middle">task</text>
        <text class="lbl" x="499" y="104" text-anchor="middle">done</text>
      </svg>`;
  }

  // ------------------------------------------------------------------ shell
  function shell(active, { showRange = false } = {}) {
    const cfg = state.authCfg || {};
    const nav = [["overview", "#/", "Overview"], ["workflows", "#/workflows", "Workflows"], ["workers", "#/workers", "Workers"], ["definitions", "#/definitions", "Definitions"]]
      .map(([k, h, l]) => `<a href="${h}" class="${k === active ? "active" : ""}">${l}</a>`).join("");
    const ranges = ["15m", "1h", "24h", "7d"].map((r) => `<button data-range="${r}" class="${r === state.range ? "on" : ""}">${r}</button>`).join("");
    app.innerHTML = `
      <header class="topbar">
        ${brand()}
        <nav class="nav">${nav}</nav>
        <div class="top-right">
          <span class="lbl-xs">Cluster</span>
          <select class="select" aria-label="Cluster"><option>${esc(cfg.node || "engine")}</option></select>
          ${showRange ? `<div class="seg" id="range">${ranges}</div>` : ""}
          <span class="pill pill-solid" id="eng-status"><span class="dot"></span>Engine operational</span>
          ${state.me && state.me.auth !== false ? `<button class="user-btn" id="signout" title="${esc(state.me.email)}">Sign out</button>` : ""}
        </div>
      </header>
      <main class="page" id="page"><div class="loading">loading…</div></main>`;
    const so = $("#signout");
    if (so) so.onclick = async () => {
      try { await api("/api/auth/logout", { method: "POST" }); } catch {}
      state.me = null;
      go("#/login");
    };
    const rg = $("#range");
    if (rg) rg.onclick = (e) => {
      const r = e.target.dataset.range;
      if (!r) return;
      state.range = r;
      localStorage.setItem("aerodag.range", r);
      rg.querySelectorAll("button").forEach((b) => b.classList.toggle("on", b.dataset.range === r));
      refreshOverview();
    };
    if (state.engineStatus) setEngineStatus(state.engineStatus);
    if (active !== "overview") { pollStatus(); every(10000, pollStatus); }
    return $("#page");
  }

  function setEngineStatus(s) {
    state.engineStatus = s;
    const el = $("#eng-status");
    if (!el) return;
    const label = { operational: "Engine operational", degraded: "Engine degraded", down: "Engine unreachable" }[s] || s;
    el.className = "pill pill-solid " + (s === "operational" ? "" : s);
    el.innerHTML = `<span class="dot"></span>${label}`;
  }

  async function pollStatus() {
    try {
      const r = await fetch("/healthz");
      const h = await r.json();
      setEngineStatus(h.status === "ok" && h.active_workers > 0 ? "operational" : "degraded");
    } catch { setEngineStatus("down"); }
  }

  // --------------------------------------------------------------- overview
  function renderOverview() {
    const page = shell("overview", { showRange: true });
    page.innerHTML = `
      <div id="offline"></div>
      <div class="sec-head"><h2>Engine health</h2><span class="meta" id="updated">loading…</span></div>
      <div class="grid health-grid">
        <div class="card" id="health"></div>
        <div class="card" id="resources"></div>
      </div>
      <div class="card mt" id="throughput"></div>
      <div class="sec-head mt-lg">
        <h2>Workflows</h2>
        <div class="search"><input id="search" type="search" placeholder="Search by name or ID" value="${esc(state.search)}" aria-label="Search workflows"></div>
      </div>
      <div class="grid stat-grid" id="stats"></div>
      <div class="card table-card mt" id="wf-table"></div>`;
    let t;
    $("#search").addEventListener("input", (e) => {
      clearTimeout(t);
      t = setTimeout(() => { state.search = e.target.value; loadWorkflowTable(); }, 250);
    });
    $("#stats").onclick = (e) => {
      const b = e.target.closest("[data-filter]");
      if (!b) return;
      state.wfFilter = b.dataset.filter;
      $("#stats").querySelectorAll(".stat").forEach((s) => s.classList.toggle("on", s.dataset.filter === state.wfFilter));
      loadWorkflowTable();
    };
    refreshOverview();
    every(5000, refreshOverview);
  }

  async function refreshOverview() {
    try {
      const ov = await api("/api/overview?range=" + state.range);
      $("#offline") && ($("#offline").innerHTML = "");
      setEngineStatus(ov.health.status);
      $("#updated").textContent = `Updated ${new Date(ov.updated_at).toISOString().slice(11, 19)} UTC · auto-refresh 5s`;
      drawHealth(ov);
      drawResources(ov);
      drawThroughput(ov);
      drawStats(ov.counts);
      loadWorkflowTable();
    } catch (e) {
      if (e.offline) {
        setEngineStatus("down");
        const o = $("#offline");
        if (o) o.innerHTML = `<div class="offline">The engine is not reachable. Showing the last data received; retrying every 5s.</div>`;
      }
    }
  }

  function drawHealth(ov) {
    const h = ov.health;
    const cls = h.score >= 90 ? "" : h.score >= 60 ? "warn" : "bad";
    const issues = h.warnings + h.failures;
    $("#health").innerHTML = `
      <div class="card-head" style="margin-bottom:12px">
        <span class="lbl-xs">Health score</span>
        ${issues ? `<span class="badge ${h.failures ? "badge-red" : ""}">${issues} ${h.failures ? "issue" : "warning"}${issues > 1 ? "s" : ""}</span>` : `<span class="badge">healthy</span>`}
      </div>
      <div class="big-score ${cls}">${h.score}<small>/100</small></div>
      <ul class="checks">
        ${h.checks.map((c) => `<li>${ICON[c.status]}<span>${esc(c.name)}</span><span class="val">${esc(c.detail)}</span></li>`).join("")}
      </ul>
      <div class="health-foot"><span>Uptime <b>${fmtUptime(ov.uptime_s)}</b></span><span>Version <b>v${esc(ov.version)}</b></span></div>`;
  }

  function spark(hist) {
    if (!hist || hist.length < 2) return `<svg class="spark" viewBox="0 0 100 32" preserveAspectRatio="none"><line x1="0" y1="30" x2="100" y2="30" stroke="#2a2a2a" stroke-width="1" vector-effect="non-scaling-stroke"/></svg>`;
    const max = Math.max(10, ...hist) * 1.15;
    const pts = hist.map((v, i) => `${((i / (hist.length - 1)) * 100).toFixed(2)},${(30 - (v / max) * 27).toFixed(2)}`).join(" ");
    return `<svg class="spark" viewBox="0 0 100 32" preserveAspectRatio="none"><polyline points="${pts}" fill="none" stroke="#ccff00" stroke-width="1.5" vector-effect="non-scaling-stroke" stroke-linejoin="round"/></svg>`;
  }

  function tile(label, pct, sub, hist, badge = "") {
    const p = Math.max(0, Math.min(100, pct || 0));
    return `
      <div class="tile">
        <div class="tile-head"><span class="lbl-xs">${label}</span>${badge}</div>
        <div class="tile-val">${Math.round(p)}<small>%</small></div>
        ${spark(hist)}
        <div class="bar"><i style="width:${p}%"></i></div>
        <div class="tile-sub">${sub}</div>
      </div>`;
  }

  function drawResources(ov) {
    const r = ov.resources;
    const memHigh = r.memory.percent >= 80 ? `<span class="badge-solid">HIGH</span>` : "";
    const cpuHigh = r.cpu.percent >= 85 ? `<span class="badge-solid">HIGH</span>` : "";
    $("#resources").innerHTML = `
      <div class="card-head"><h3 class="card-title">Resource usage</h3><span class="meta mono muted" style="font-size:11.5px">${ov.workers.active} of ${ov.workers.total} workers active</span></div>
      <div class="grid res-grid">
        ${tile("CPU", r.cpu.percent, `${r.cpu.used_cores.toFixed(1)} / ${r.cpu.cores} vCPU`, r.cpu.history, cpuHigh)}
        ${tile("Memory", r.memory.percent, `${fmtBytes(r.memory.used_bytes)} / ${fmtBytes(r.memory.total_bytes)}`, r.memory.history, memHigh)}
        ${tile("Disk I/O", r.disk.percent, `${fmtRate(r.disk.bytes_per_sec)} of ${fmtRate(r.disk.capacity_bytes_per_sec)}`, r.disk.history)}
        ${tile("Network", r.network.percent, `${fmtBits(r.network.bytes_per_sec)} of ${fmtBits(r.network.capacity_bytes_per_sec)}`, r.network.history)}
      </div>`;
  }

  const prevLabel = { "15m": "prev 15m", "1h": "prev hour", "24h": "prev day", "7d": "prev week" };
  const bucketLabel = (s) => (s < 60 ? `${s} s` : s < 3600 ? `${s / 60} min` : `${s / 3600} h`);

  function delta(cur, prev, { lowerBetter = false, abs = false, unit = "" } = {}) {
    const pl = prevLabel[state.range];
    if (cur == null) return `<div class="kpi-delta flat">no data yet</div>`;
    if (prev == null || (prev === 0 && cur === 0)) return `<div class="kpi-delta flat">— vs ${pl}</div>`;
    if (prev === 0) return `<div class="kpi-delta">new vs ${pl}</div>`;
    const diff = cur - prev;
    if (Math.abs(diff) < 1e-9) return `<div class="kpi-delta flat">= vs ${pl}</div>`;
    const up = diff > 0;
    const good = lowerBetter ? !up : up;
    const txt = abs ? `${Math.abs(diff).toFixed(diff > -1 && diff < 1 ? 2 : 1)} ${unit}` : `${Math.round(Math.abs(diff / prev) * 100)}%`;
    return `<div class="kpi-delta ${good ? "" : "bad"}">${up ? "▲" : "▼"} ${txt} vs ${pl}</div>`;
  }

  function fmtLat(s) {
    if (s == null) return ["—", ""];
    if (s < 1) return [(s * 1000).toFixed(0), "ms"];
    return [s.toFixed(s < 10 ? 2 : 1), "s"];
  }

  function axisLabel(ts) {
    const d = new Date(ts);
    if (state.range === "7d") return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
    return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  }

  function drawThroughput(ov) {
    const t = ov.throughput;
    const b = t.buckets;
    const max = Math.max(1, ...b.map((x) => x.completed + x.failed));
    const n = b.length;
    const bars = b.map((x, i) => {
      const last = i === n - 1;
      const a = 0.5 + 0.5 * (i / Math.max(1, n - 1));
      const color = last ? "#f6ff00" : `rgba(204,255,0,${a.toFixed(2)})`;
      const hc = (x.completed / max) * 100;
      const hf = (x.failed / max) * 100;
      const end = new Date(new Date(x.start).getTime() + t.bucket_seconds * 1000);
      return `<div class="col ${i > n * 0.8 ? "tip-r" : i < n * 0.2 ? "tip-l" : ""}"><span class="tip">${axisLabel(x.start)}–${axisLabel(end)} · ${x.completed} completed${x.failed ? ` · ${x.failed} failed` : ""}${last ? " · current" : ""}</span>
        ${hf ? `<i class="failed" style="height:${hf}%"></i>` : ""}<i style="height:${hc}%;background:${color}"></i></div>`;
    }).join("");
    const ticks = [0, Math.round(n / 4), Math.round(n / 2), Math.round((3 * n) / 4)].map((i) => `<span>${axisLabel(b[i].start)}</span>`).join("") + "<span>now</span>";
    const empty = b.every((x) => x.completed + x.failed === 0);
    const [lv, lu] = fmtLat(t.p95_latency_s);
    $("#throughput").innerHTML = `
      <div class="card-head">
        <h3 class="card-title">Throughput</h3>
        <div class="legend"><span><i style="background:rgba(204,255,0,.8)"></i>Workflows completed / ${bucketLabel(t.bucket_seconds)}</span><span><i style="background:var(--red)"></i>Failed</span><span><i style="background:#f6ff00"></i>Current interval</span></div>
      </div>
      <div class="kpis">
        <div class="kpi"><span class="lbl-xs">Workflows / min</span><div class="kpi-val">${t.workflows_per_min.toFixed(t.workflows_per_min < 10 ? 2 : 1)}<small>wf</small></div>${delta(t.workflows_per_min, t.workflows_per_min_prev)}</div>
        <div class="kpi"><span class="lbl-xs">Tasks / sec</span><div class="kpi-val">${t.tasks_per_sec.toFixed(t.tasks_per_sec < 10 ? 2 : 0)}<small>tps</small></div>${delta(t.tasks_per_sec, t.tasks_per_sec_prev)}</div>
        <div class="kpi"><span class="lbl-xs">P95 latency</span><div class="kpi-val">${lv}<small>${lu}</small></div>${delta(t.p95_latency_s, t.p95_latency_prev_s, { lowerBetter: true, abs: true, unit: "s" })}</div>
        <div class="kpi"><span class="lbl-xs">Queue depth</span><div class="kpi-val">${fmtNum(t.queue_depth)}<small>jobs</small></div><div class="kpi-delta ${t.queue_status === "within normal range" ? "" : "bad"}">${esc(t.queue_status)}${t.queue_backoff ? ` · ${t.queue_backoff} in backoff` : ""}</div></div>
      </div>
      <div class="chart">${bars}${empty ? `<div class="chart-empty">No workflows finished in the last ${state.range}</div>` : ""}</div>
      <div class="axis">${ticks}</div>`;
  }

  function drawStats(c) {
    const s = [["RUNNING", "Running", "now", c.running, ""], ["COMPLETED", "Completed", "last 24h", c.completed_24h, ""], ["FAILED", "Failed", "last 24h", c.failed_24h, c.failed_24h ? "red" : ""]];
    $("#stats").innerHTML = s.map(([f, l, sub, v, cls]) => `
      <button class="stat ${state.wfFilter === f ? "on" : ""}" data-filter="${f}">
        <div class="stat-head"><span>${l.toUpperCase()}</span><span>${sub}</span></div>
        <div class="stat-val ${cls}">${fmtNum(v)}</div>
      </button>`).join("");
  }

  function wfRows(list) {
    return list.map((w) => {
      const pct = w.tasks_total ? (w.tasks_done / w.tasks_total) * 100 : 0;
      let step = w.current_step || (w.status === "COMPLETED" ? "done" : w.status === "CANCELLED" ? "cancelled" : "—");
      const stepCls = w.status === "FAILED" ? "red" : "";
      return `<tr>
        <td><div class="wf-name">${esc(w.name)}</div><div class="wf-id" title="${esc(w.id)}">${shortId(w.id)}</div></td>
        <td>${statusPill(w.status)}</td>
        <td class="step"><div class="step-head"><span class="${stepCls}" title="${esc(step)}">${esc(step)}</span><span>${w.tasks_done} / ${w.tasks_total}</span></div><div class="bar"><i style="width:${pct}%;${w.status === "FAILED" ? "background:var(--red)" : ""}"></i></div></td>
        <td class="td-mono">${fmtDateTime(w.created_at)}</td>
        <td class="td-mono">${fmtDur(durOf(w.created_at, w.completed_at))}</td>
        <td class="r"><a class="btn btn-sm" href="#/workflows/${w.id}">View</a></td>
      </tr>`;
    }).join("");
  }

  const wfHead = `<thead><tr><th>Workflow</th><th>Status</th><th>Current step</th><th>Started</th><th>Duration</th><th class="r">Action</th></tr></thead>`;
  const searchParam = (q) => (q || "").trim().replace(/^wf-/i, "");

  async function loadWorkflowTable() {
    const el = $("#wf-table");
    if (!el) return;
    const q = searchParam(state.search);
    const params = new URLSearchParams({ limit: 6, status: state.wfFilter });
    if (q) params.set("q", q);
    try {
      const r = await api("/api/workflows?" + params);
      const label = state.wfFilter.toLowerCase();
      if (!r.workflows.length) {
        el.innerHTML = `<div class="empty"><b>No ${label} workflows${q ? ` matching “${esc(state.search)}”` : ""}</b>${state.wfFilter === "RUNNING" && !q ? `Place an order with the example API, or start a run from <a href="#/definitions">Definitions</a>.` : ""}</div>`;
        return;
      }
      el.innerHTML = `<table class="t">${wfHead}<tbody>${wfRows(r.workflows)}</tbody></table>
        <div class="table-foot"><span>Showing ${r.workflows.length} of ${fmtNum(r.total)} ${label} workflows</span><a href="#/workflows?status=${label}${q ? "&q=" + encodeURIComponent(q) : ""}">View all →</a></div>`;
    } catch {}
  }

  // -------------------------------------------------------------- workflows
  function renderWorkflows(params) {
    const page = shell("workflows");
    const status = (params.get("status") || "").toUpperCase();
    let q = params.get("q") || "";
    let pageNo = Math.max(0, parseInt(params.get("page") || "0", 10));
    const size = 25;
    const filters = [["", "All"], ["RUNNING", "Running"], ["COMPLETED", "Completed"], ["FAILED", "Failed"], ["CANCELLED", "Cancelled"]];
    page.innerHTML = `
      <div class="sec-head"><h2>Workflows</h2>
        <div style="display:flex;gap:12px;align-items:center">
          <div class="seg" id="filters">${filters.map(([v, l]) => `<button data-s="${v}" class="${v === status ? "on" : ""}">${l}</button>`).join("")}</div>
          <div class="search"><input id="search" type="search" placeholder="Search by name or ID" value="${esc(q)}" aria-label="Search workflows"></div>
        </div>
      </div>
      <div class="card table-card" id="list"><div class="loading">loading…</div></div>`;
    const nav = (s, qq, p) => {
      const ps = new URLSearchParams();
      if (s) ps.set("status", s.toLowerCase());
      if (qq) ps.set("q", qq);
      if (p) ps.set("page", p);
      const h = "#/workflows" + (ps.toString() ? "?" + ps : "");
      history.replaceState(null, "", h);
    };
    $("#filters").onclick = (e) => {
      const b = e.target.closest("button");
      if (!b) return;
      nav(b.dataset.s, q, 0);
      route();
    };
    let t;
    $("#search").addEventListener("input", (e) => {
      clearTimeout(t);
      t = setTimeout(() => { q = e.target.value; pageNo = 0; nav(status, q, 0); load(); }, 250);
    });
    async function load() {
      const ps = new URLSearchParams({ limit: size, offset: pageNo * size });
      if (status) ps.set("status", status);
      const sq = searchParam(q);
      if (sq) ps.set("q", sq);
      try {
        const r = await api("/api/workflows?" + ps);
        const el = $("#list");
        if (!el) return;
        if (!r.workflows.length) {
          el.innerHTML = `<div class="empty"><b>No workflows found</b>${q || status ? "Try another filter." : `Place an order with the example API, or start a run from <a href="#/definitions">Definitions</a>.`}</div>`;
          return;
        }
        const from = pageNo * size + 1, to = pageNo * size + r.workflows.length;
        el.innerHTML = `<table class="t">${wfHead}<tbody>${wfRows(r.workflows)}</tbody></table>
          <div class="table-foot"><span>${from}–${to} of ${fmtNum(r.total)}</span>
          <div class="pager"><button class="btn btn-sm" id="prev" ${pageNo === 0 ? "disabled" : ""}>← Prev</button><button class="btn btn-sm" id="next" ${to >= r.total ? "disabled" : ""}>Next →</button></div></div>`;
        $("#prev").onclick = () => { pageNo--; nav(status, q, pageNo); load(); };
        $("#next").onclick = () => { pageNo++; nav(status, q, pageNo); load(); };
      } catch {}
    }
    load();
    every(5000, load);
  }

  // -------------------------------------------------------- workflow detail
  async function getDefinition(name, version) {
    const k = `${name}@${version}`;
    if (!state.defs.has(k)) state.defs.set(k, await api(`/api/definitions/${encodeURIComponent(name)}/${version}`));
    return state.defs.get(k);
  }

  function renderWorkflow(id) {
    const page = shell("workflows");
    state.expanded = new Set();
    let def = null;
    let done = false;
    async function load() {
      let wf;
      try { wf = await api(`/api/workflows/${encodeURIComponent(id)}`); }
      catch (e) {
        if (e.status === 404 || e.status === 400) { page.innerHTML = `<div class="crumbs"><a href="#/workflows">Workflows</a></div><div class="empty"><b>Workflow not found</b>${esc(id)}</div>`; clearTimers(); }
        return;
      }
      if (!def) { try { def = await getDefinition(wf.name, wf.version); } catch {} }
      draw(wf);
      if (wf.status !== "RUNNING" && !done) { done = true; clearTimers(); every(10000, pollStatus); }
    }
    function draw(wf) {
      const attemptsTotal = wf.attempts.length;
      const tasksDone = wf.tasks.filter((t) => t.status === "COMPLETED").length;
      const running = wf.status === "RUNNING";
      page.innerHTML = `
        <div class="crumbs"><a href="#/workflows">Workflows</a> / <a href="#/workflows?q=${encodeURIComponent(wf.name)}">${esc(wf.name)}</a></div>
        <div class="detail-head">
          <div>
            <h1>${esc(wf.name)} ${statusPill(wf.status)}</h1>
            <div class="mono muted" style="font-size:12.5px">${shortId(wf.id)} · <span title="workflow id">${esc(wf.id)}</span> · v${wf.version}${wf.idempotency_key ? ` · key ${esc(wf.idempotency_key)}` : ""}</div>
          </div>
          <div style="display:flex;gap:10px">
            ${running ? `<button class="btn btn-danger" id="cancel">Cancel workflow</button>` : ""}
            <button class="btn" id="rerun">Run again</button>
          </div>
        </div>
        ${wf.error ? `<div class="banner ${wf.status === "CANCELLED" ? "muted-b" : ""}"><b>${wf.status === "CANCELLED" ? "Cancelled" : "Failed"}:</b> ${esc(wf.error)}</div>` : ""}
        <div class="card"><div class="kv">
          <div><span>Started</span><b>${fmtDateTime(wf.created_at)}</b></div>
          <div><span>Finished</span><b>${wf.completed_at ? fmtDateTime(wf.completed_at) : "—"}</b></div>
          <div><span>Duration</span><b>${fmtDur(durOf(wf.created_at, wf.completed_at))}${running ? " …" : ""}</b></div>
          <div><span>Tasks</span><b>${tasksDone} / ${wf.tasks.length}</b></div>
          <div><span>Attempts</span><b>${attemptsTotal}</b></div>
        </div></div>
        <div class="card mt">
          <div class="card-head"><h3 class="card-title">Execution graph</h3><span class="lbl-xs">${running ? "live · refresh 2s" : ""}</span></div>
          <div class="dag-wrap">${def ? dagSvg(def.definition, wf.tasks) : '<div class="muted">Definition unavailable.</div>'}</div>
          ${dagLegend()}
        </div>
        <div class="card table-card mt">
          <div class="card-head" style="padding:16px 16px 0;margin-bottom:6px"><h3 class="card-title">Tasks</h3><span class="muted" style="font-size:12px">click a row for input / output</span></div>
          <table class="t"><thead><tr><th>Task</th><th>Handler</th><th>Status</th><th>Attempt</th><th>Worker</th><th>Duration</th><th>Detail</th></tr></thead>
          <tbody>${wf.tasks.map(taskRow).join("")}</tbody></table>
        </div>
        <div class="card table-card mt">
          <div class="card-head" style="padding:16px 16px 0;margin-bottom:6px"><h3 class="card-title">Attempt history</h3></div>
          ${wf.attempts.length ? `<table class="t"><thead><tr><th>Task</th><th>#</th><th>Result</th><th>Worker</th><th>Started</th><th>Duration</th><th>Error</th></tr></thead><tbody>
            ${wf.attempts.map((a) => `<tr><td class="td-mono">${esc(a.task_id)}</td><td class="td-mono">${a.attempt}</td><td>${attemptPill(a.status)}</td><td class="td-mono">${esc(a.worker_id || "—")}</td><td class="td-mono">${fmtTime(a.started_at)}</td><td class="td-mono">${fmtDur(a.duration_ms)}</td><td><div class="err-text" title="${esc(a.error || "")}">${esc(a.error || "")}</div></td></tr>`).join("")}
          </tbody></table>` : `<div class="empty" style="padding:26px">No attempts yet.</div>`}
        </div>
        <div class="grid two mt">
          <div class="card"><div class="card-head"><h3 class="card-title">Input</h3></div><pre class="json">${esc(json(wf.input))}</pre></div>
          <div class="card"><div class="card-head"><h3 class="card-title">Output</h3></div><pre class="json">${esc(json(wf.output))}</pre></div>
        </div>`;

      page.querySelectorAll("[data-task]").forEach((el) => {
        el.onclick = () => {
          const k = el.dataset.task;
          state.expanded.has(k) ? state.expanded.delete(k) : state.expanded.add(k);
          draw(wf);
          if (el.tagName !== "TR") $(`tr[data-task="${CSS.escape(k)}"]`)?.scrollIntoView({ behavior: "smooth", block: "center" });
        };
      });
      const c = $("#cancel");
      if (c) c.onclick = async () => {
        const reason = prompt("Reason for cancelling (optional):", "cancelled from console");
        if (reason === null) return;
        try { await api(`/api/workflows/${wf.id}/cancel`, { method: "POST", body: { reason } }); toast("Workflow cancelled"); load(); }
        catch (e) { toast(e.message, true); }
      };
      $("#rerun").onclick = async () => {
        try {
          const r = await api("/api/workflows", { method: "POST", body: { name: wf.name, version: wf.version, input: wf.input } });
          toast("Started a new run");
          go(`#/workflows/${r.workflow_id}`);
        } catch (e) { toast(e.message, true); }
      };
    }
    function taskRow(t) {
      const open = state.expanded.has(t.task_id);
      const detail = t.error ? `<div class="err-text" title="${esc(t.error)}">${esc(t.error)}</div>` : t.status === "COMPLETED" ? `<span class="mono dim" style="font-size:12px">${esc(trunc(JSON.stringify(t.output), 60))}</span>` : "";
      const row = `<tr class="click-row" data-task="${esc(t.task_id)}">
        <td><span class="chev ${open ? "open" : ""}">›</span><span class="mono" style="font-weight:500">${esc(t.task_id)}</span></td>
        <td class="td-mono dim">${esc(t.handler)}</td>
        <td>${statusPill(t.status)}</td>
        <td class="td-mono">${t.attempt} / ${t.max_attempts}</td>
        <td class="td-mono">${esc(t.worker_id || "—")}</td>
        <td class="td-mono">${t.started_at ? fmtDur(durOf(t.started_at, t.completed_at)) : "—"}</td>
        <td>${detail}</td></tr>`;
      if (!open) return row;
      return row + `<tr class="expand-row"><td colspan="7"><div class="grid two">
        <div><div class="lbl-xs" style="margin-bottom:8px">Input (resolved)</div><pre class="json">${esc(json(t.input))}</pre></div>
        <div><div class="lbl-xs" style="margin-bottom:8px">${t.error ? "Error" : "Output"}</div><pre class="json">${esc(t.error ? t.error : json(t.output))}</pre></div>
      </div>${t.status === "READY" && t.available_at && new Date(t.available_at) > new Date() ? `<div class="muted mt" style="font-size:12.5px">Next attempt at ${fmtTime(t.available_at)} (retry backoff).</div>` : ""}</td></tr>`;
    }
    load();
    every(2000, () => !done && load());
  }

  const trunc = (s, n) => (s && s.length > n ? s.slice(0, n - 1) + "…" : s || "");
  function attemptPill(s) {
    const cls = { COMPLETED: "status-COMPLETED", FAILED: "status-FAILED", TIMED_OUT: "pill-warn", WORKER_UNAVAILABLE: "pill-warn", INTERRUPTED: "pill-blue" }[s] || "";
    return `<span class="pill ${cls}">${esc(cap(s.replace(/_/g, " ")))}</span>`;
  }

  // -------------------------------------------------------------------- DAG
  const NODE = {
    COMPLETED: { fill: "#ccff00", stroke: "#ccff00", text: "#0a0a0a", sub: "#3d4d00" },
    RUNNING: { fill: "#1b2300", stroke: "#ccff00", text: "#ccff00", sub: "#9fbf00", w: 2 },
    READY: { fill: "#0f0f0f", stroke: "#ccff00", text: "#e6e6e6", sub: "#8a8a8a", dash: "4 3" },
    BLOCKED: { fill: "#0f0f0f", stroke: "#3a3a3a", text: "#9a9a9a", sub: "#5e5e5e" },
    FAILED: { fill: "#250d0a", stroke: "#ff5c4d", text: "#ff8a7e", sub: "#b0544a", w: 1.5 },
    CANCELLED: { fill: "#0b0b0b", stroke: "#333", text: "#5e5e5e", sub: "#444", dash: "3 3" },
    DEF: { fill: "#0f0f0f", stroke: "#ccff00", text: "#e6e6e6", sub: "#8a8a8a" },
  };

  function dagSvg(def, tasks) {
    const byId = new Map((tasks || []).map((t) => [t.task_id, t]));
    const order = def.topo_order;
    const deps = new Map(def.tasks.map((t) => [t.id, t.depends_on]));
    const handler = new Map(def.tasks.map((t) => [t.id, t.handler]));
    const depth = new Map();
    for (const id of order) depth.set(id, Math.max(0, ...deps.get(id).map((d) => depth.get(d) + 1)));
    const cols = [];
    for (const id of order) (cols[depth.get(id)] ||= []).push(id);
    const W = 176, H = 50, GX = 64, GY = 18, P = 14;
    const maxRows = Math.max(...cols.map((c) => c.length));
    const totalH = maxRows * H + (maxRows - 1) * GY;
    const pos = new Map();
    cols.forEach((col, d) => {
      const colH = col.length * H + (col.length - 1) * GY;
      const off = (totalH - colH) / 2;
      col.forEach((id, i) => pos.set(id, { x: P + d * (W + GX), y: P + off + i * (H + GY) }));
    });
    const width = P * 2 + cols.length * W + (cols.length - 1) * GX;
    const height = P * 2 + totalH;
    let edges = "", nodes = "";
    for (const id of order) {
      const b = pos.get(id);
      for (const d of deps.get(id)) {
        const a = pos.get(d);
        const x1 = a.x + W, y1 = a.y + H / 2, x2 = b.x, y2 = b.y + H / 2, mx = (x1 + x2) / 2;
        const lit = tasks ? byId.get(d)?.status === "COMPLETED" : true;
        edges += `<path d="M${x1} ${y1} C${mx} ${y1} ${mx} ${y2} ${x2 - 3} ${y2}" fill="none" stroke="${lit ? "#7a9900" : "#333"}" stroke-width="1.5"/><circle cx="${x2 - 3}" cy="${y2}" r="2.5" fill="${lit ? "#ccff00" : "#444"}"/>`;
      }
      const t = byId.get(id);
      const st = tasks ? t?.status || "BLOCKED" : "DEF";
      const s = NODE[st];
      const sub = tasks ? `${cap(st)}${t && t.attempt > 1 ? ` · try ${t.attempt}/${t.max_attempts}` : ""}` : handler.get(id);
      nodes += `<g data-task="${esc(id)}" style="cursor:${tasks ? "pointer" : "default"}">
        ${st === "RUNNING" ? `<rect class="pulse-ring" x="${b.x - 4}" y="${b.y - 4}" width="${W + 8}" height="${H + 8}" rx="9" fill="none" stroke="#ccff00" stroke-width="1"/>` : ""}
        <rect x="${b.x}" y="${b.y}" width="${W}" height="${H}" rx="6" fill="${s.fill}" stroke="${s.stroke}" stroke-width="${s.w || 1.2}" ${s.dash ? `stroke-dasharray="${s.dash}"` : ""}/>
        <text x="${b.x + 12}" y="${b.y + 21}" fill="${s.text}" font-weight="600">${esc(trunc(id, 20))}</text>
        <text x="${b.x + 12}" y="${b.y + 37}" fill="${s.sub}" style="font-size:10.5px">${esc(trunc(sub, 24))}</text>
        <title>${esc(id)} (${esc(handler.get(id))})${t?.error ? "\n" + esc(t.error) : ""}</title>
      </g>`;
    }
    return `<svg class="dag" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" role="img" aria-label="Workflow graph">${edges}${nodes}</svg>`;
  }

  function dagLegend() {
    const items = [["Completed", "#ccff00", "#ccff00"], ["Running", "#1b2300", "#ccff00"], ["Ready", "#0f0f0f", "#ccff00"], ["Waiting", "#0f0f0f", "#3a3a3a"], ["Failed", "#250d0a", "#ff5c4d"], ["Cancelled", "#0b0b0b", "#444"]];
    return `<div class="dag-legend">${items.map(([l, f, s]) => `<span><i style="background:${f};border-color:${s}"></i>${l}</span>`).join("")}</div>`;
  }

  // ---------------------------------------------------------------- workers
  function renderWorkers() {
    const page = shell("workers");
    page.innerHTML = `<div class="sec-head"><h2>Workers</h2><span class="meta" id="wk-meta"></span></div><div class="card table-card" id="wk"><div class="loading">loading…</div></div>`;
    async function load() {
      try {
        const { workers } = await api("/api/workers");
        const active = workers.filter((w) => w.status === "ACTIVE").length;
        $("#wk-meta").textContent = `${active} active · ${workers.length} registered · auto-refresh 5s`;
        $("#wk").innerHTML = workers.length ? `<table class="t"><thead><tr><th>Worker</th><th>Status</th><th>Address</th><th>Handlers</th><th>Last heartbeat</th><th>Registered</th></tr></thead><tbody>
          ${workers.map((w) => `<tr>
            <td class="mono" style="font-weight:500">${esc(w.id)}</td>
            <td><span class="pill status-${esc(w.status)}">${w.status === "ACTIVE" ? '<span class="dot"></span>' : ""}${esc(cap(w.status))}</span></td>
            <td class="td-mono">${esc(w.address)}</td>
            <td><div class="chips">${w.handlers.map((h) => `<span class="chip">${esc(h)}</span>`).join("")}</div></td>
            <td class="td-mono">${ago(w.last_heartbeat_at)}</td>
            <td class="td-mono">${fmtDateTime(w.registered_at)}</td></tr>`).join("")}
        </tbody></table>` : `<div class="empty"><b>No workers registered</b>Start one with <code class="inline">cd examples/order-demo && go run ./worker</code></div>`;
      } catch {}
    }
    load();
    every(5000, load);
  }

  // ------------------------------------------------------------ definitions
  async function renderDefinitions() {
    const page = shell("definitions");
    page.innerHTML = `<div class="sec-head"><h2>Workflow definitions</h2><span class="meta">registered by workers at startup</span></div><div id="defs"><div class="loading">loading…</div></div>`;
    try {
      const { definitions } = await api("/api/definitions");
      $("#defs").innerHTML = definitions.length ? `<div class="grid def-grid">${definitions.map((d) => `
        <a class="card def-card" href="#/definitions/${encodeURIComponent(d.name)}/${d.version}">
          <h3><span>${esc(d.name)}</span><span class="badge">v${d.version}</span></h3>
          <p>${esc(d.description || "")}</p>
          <div class="def-meta"><span>${d.task_count} tasks</span><span>by ${esc(d.registered_by)}</span><span>${ago(d.created_at)}</span></div>
        </a>`).join("")}</div>` : `<div class="card empty"><b>No workflows registered</b>Workers register their YAML on startup, e.g. <code class="inline">go run ./worker</code></div>`;
    } catch {}
  }

  async function renderDefinition(name, version) {
    const page = shell("definitions");
    let d;
    try { d = await getDefinition(name, version); }
    catch (e) { page.innerHTML = `<div class="crumbs"><a href="#/definitions">Definitions</a></div><div class="empty"><b>Definition not found</b>${esc(name)} v${esc(version)}</div>`; return; }
    const def = d.definition;
    const ms = (v) => (v % 60000 === 0 ? `${v / 60000}m` : v % 1000 === 0 ? `${v / 1000}s` : `${v}ms`);
    page.innerHTML = `
      <div class="crumbs"><a href="#/definitions">Definitions</a> / ${esc(name)}</div>
      <div class="detail-head"><div><h1>${esc(name)} <span class="badge">v${d.version}</span></h1>
        <div class="muted">${esc(def.description || "")}</div></div></div>
      <div class="card"><div class="card-head"><h3 class="card-title">Graph</h3><span class="lbl-xs">${def.tasks.length} tasks</span></div><div class="dag-wrap">${dagSvg(def, null)}</div></div>
      <div class="card table-card mt"><div class="card-head" style="padding:16px 16px 0;margin-bottom:6px"><h3 class="card-title">Tasks</h3></div>
          <table class="t"><thead><tr><th>Task</th><th>Handler</th><th>Depends on</th><th>Timeout</th><th>Retry</th></tr></thead><tbody>
          ${def.topo_order.map((id) => def.tasks.find((t) => t.id === id)).map((t) => `<tr><td class="mono">${esc(t.id)}</td><td class="td-mono dim">${esc(t.handler)}</td><td class="td-mono">${t.depends_on.map(esc).join(", ") || "—"}</td><td class="td-mono">${ms(t.timeout_ms)}</td><td class="td-mono">${t.retry.max_attempts}× ${t.retry.backoff}</td></tr>`).join("")}
          </tbody></table></div>
      <div class="grid two mt">
        <div class="card"><div class="card-head"><h3 class="card-title">Start a run</h3></div>
          <form id="start">
            <div class="field"><div class="field-head"><label for="input">Input (JSON)</label></div><textarea class="input" id="input" spellcheck="false">{\n  \n}</textarea></div>
            <div class="field"><div class="field-head"><label for="ikey">Idempotency key <span class="dim">(optional)</span></label></div><input class="input" id="ikey" style="height:40px" placeholder="e.g. order-1234"></div>
            <div class="form-msg" id="start-msg"></div>
            <button class="btn btn-primary" type="submit">Start workflow ${ICON.arrow}</button>
          </form></div>
        <div class="card"><div class="card-head"><h3 class="card-title">YAML</h3><span class="lbl-xs">registered by ${esc(d.registered_by)} · ${fmtDateTime(d.created_at)}</span></div><pre class="json" style="max-height:420px">${esc(d.yaml)}</pre></div>
      </div>
      <div class="sec-head mt-lg"><h2 style="font-size:18px">Recent runs</h2><a href="#/workflows?q=${encodeURIComponent(name)}">View all →</a></div>
      <div class="card table-card" id="runs"><div class="loading">loading…</div></div>`;

    $("#start").onsubmit = async (e) => {
      e.preventDefault();
      const m = $("#start-msg");
      let input;
      try { input = JSON.parse($("#input").value || "{}"); }
      catch (err) { m.className = "form-msg err"; m.textContent = "Input is not valid JSON: " + err.message; return; }
      try {
        const r = await api("/api/workflows", { method: "POST", body: { name, version: Number(version), input, idempotency_key: $("#ikey").value.trim() || null } });
        toast(r.already_existed ? "Idempotency key matched an existing run" : "Workflow started");
        go(`#/workflows/${r.workflow_id}`);
      } catch (err) { m.className = "form-msg err"; m.textContent = err.message; }
    };
    $("#input").addEventListener("input", () => ($("#start-msg").textContent = ""));
    async function runs() {
      try {
        const r = await api(`/api/workflows?name=${encodeURIComponent(name)}&limit=8`);
        $("#runs").innerHTML = r.workflows.length ? `<table class="t">${wfHead}<tbody>${wfRows(r.workflows)}</tbody></table>` : `<div class="empty" style="padding:26px">No runs yet.</div>`;
      } catch {}
    }
    runs();
    every(5000, runs);
  }

  route();
})();
