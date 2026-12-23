// xdesign · Wish SysML Board — pure read-only observability board for wishes,
// SysML v2 models, traceability, and syntactic/semantic gate compliance.
// Zero write forms, zero agent-launching controls, zero external dependencies.

const POLL_MS = 5000;

const state = {
  health: null,
  flows: [],
  wishes: [],
  checkpoints: [],
  sysml: null,
  authKeys: null,
  authAudit: null,
  tab: "board",
  boardSearch: "",
  boardStatus: "all",
  drawerShowPlanned: false,
  rtmSearch: "",
  rtmFilter: "all",
  openWishId: null,
};

function esc(v) {
  return String(v ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

async function getJson(url) {
  const res = await fetch(url, { cache: "no-store" });
  const payload = await res.json();
  if (!res.ok || !payload.ok) {
    throw new Error((payload.error && payload.error.message) || `HTTP ${res.status}`);
  }
  return payload.data;
}

function statusClass(s) {
  const k = String(s || "").toLowerCase();
  if (["passed", "delivered", "completed"].includes(k)) return "badge--passed";
  if (["blocked", "failed"].includes(k)) return "badge--blocked";
  if (["active"].includes(k)) return "badge--active";
  return "badge--pending";
}

function badge(text, cls = "") {
  return `<span class="badge ${cls}">${esc(text)}</span>`;
}

function parseRoute() {
  const hash = (location.hash || "#/board").replace(/^#\/?/, "");
  const [head, param] = hash.split("/");
  if (head === "sysml" || head === "rules" || head === "auth") return { tab: head, param: param ? decodeURIComponent(param) : null };
  if ((head === "wishes" || head === "trace") && param) return { tab: "board", param: decodeURIComponent(param) };
  return { tab: "board", param: null };
}

async function fetchAll() {
  const [health, flowsData, wishesData, cpData, sysml, authKeys, authAudit] = await Promise.all([
    getJson("/api/health"),
    getJson("/api/flows"),
    getJson("/api/wishes"),
    getJson("/api/checkpoints"),
    getJson("/api/sysml"),
    getJson("/api/auth/keys"),
    getJson("/api/auth/audit?limit=100"),
  ]);
  state.health = health;
  state.flows = flowsData.flows || [];
  state.wishes = wishesData.wishes || [];
  state.checkpoints = cpData.checkpoints || [];
  state.sysml = sysml;
  state.authKeys = authKeys;
  state.authAudit = authAudit;
}

function updateChrome() {
  const h = state.health || {};
  const rootEl = document.getElementById("project-root");
  if (rootEl) {
    rootEl.textContent = h.project_root || "—";
    rootEl.title = `Project: ${h.project_root || ""}\nStore: ${h.store_root || ""}`;
  }
  const dot = document.getElementById("store-dot");
  const label = document.getElementById("store-label");
  if (dot && label) {
    dot.className = "dot " + (h.store_present ? "is-live" : "is-warn");
    label.textContent = h.store_present ? ".xdesign live" : "no store";
  }
  const cw = document.getElementById("count-wishes");
  if (cw) cw.textContent = String(state.wishes.length);
  const cr = document.getElementById("count-reqs");
  if (cr) cr.textContent = String(state.sysml?.summary?.requirements ?? 0);
  const ck = document.getElementById("count-keys");
  const activeKeyCount = (state.authKeys?.keys || []).filter((k) => k.status === "active").length;
  if (ck) ck.textContent = String(activeKeyCount);
  const authBadge = document.getElementById("auth-mode-badge");
  if (authBadge) {
    const signed = h.auth_mode === "signed_required";
    authBadge.className = "badge " + (signed ? "badge--passed" : "badge--pending");
    authBadge.textContent = signed ? "Signed Writes" : "Unsigned Local";
  }

  document.querySelectorAll("[data-tab]").forEach((el) => {
    el.classList.toggle("is-active", el.dataset.tab === state.tab);
  });

  const s = state.sysml?.summary || {};
  const active = state.wishes.filter((w) => w.status === "active").length;
  const blocked = state.wishes.filter((w) => w.status === "blocked").length;
  const delivered = state.wishes.filter((w) => w.status === "delivered").length;
  const strip = document.getElementById("kpi-strip");
  if (strip) {
    strip.innerHTML = `
      <div class="kpi"><div class="kpi__label">Wishes</div><div class="kpi__val">${state.wishes.length}</div><div class="kpi__sub">${active} active · ${blocked} blocked · ${delivered} delivered</div></div>
      <div class="kpi"><div class="kpi__label">Delivery Targets</div><div class="kpi__val">${s.delivery_targets ?? 0}</div><div class="kpi__sub">Human-owned objectives</div></div>
      <div class="kpi"><div class="kpi__label">SysML Requirements</div><div class="kpi__val">${s.requirements ?? 0}</div><div class="kpi__sub">${s.satisfied_requirements ?? 0} satisfied · ${s.verified_requirements ?? 0} verified</div></div>
      <div class="kpi"><div class="kpi__label">L1/L2 Components</div><div class="kpi__val">${s.components ?? 0}</div><div class="kpi__sub">${s.verifications ?? 0} planned verifications</div></div>
      <div class="kpi"><div class="kpi__label">Code / Test Bindings</div><div class="kpi__val">${s.code_bindings ?? 0} / ${s.test_bindings ?? 0}</div><div class="kpi__sub">${s.model_files ?? 0} model · ${s.wish_files ?? 0} wish .sysml</div></div>
    `;
  }
}

function sysmlWishById(wishId) {
  return (state.sysml?.wishes || []).find((w) => w.wish_id === wishId) || null;
}

function reqByName(name) {
  return (state.sysml?.requirements || []).find((r) => r.name === name) || null;
}

function targetBySymbol(sym) {
  return (state.sysml?.delivery_targets || []).find((t) => t.symbol === sym || t.target_id === sym) || null;
}

function flowStagesForWish(wish) {
  const flow = state.flows.find((f) => f.flow_id === wish.flow_id);
  if (flow && Array.isArray(flow.stages) && flow.stages.length) {
    return flow.stages.map((s) => s.stage_id);
  }
  if (wish.flow_id === "wish-verify") return ["wish", "verify"];
  return ["requirements", "design", "implement", "verify"];
}

function shortStageLabel(stageId) {
  const k = String(stageId || "").toLowerCase();
  if (k === "wish") return "Wish";
  if (k === "requirements") return "Req";
  if (k === "design") return "Design";
  if (k === "implement" || k === "implementation") return "Code";
  if (k === "verify" || k === "verification") return "Verify";
  if (k === "delivered") return "Done";
  return stageId;
}

function lifecycleBucket(wish) {
  if (wish.status === "delivered") return "delivered";
  if (wish.status === "blocked") return "blocked";
  const stages = flowStagesForWish(wish);
  const idx = stages.indexOf(wish.current_stage);
  if (idx > 0 || (wish.head_revision ?? 0) > 1) return "in_progress";
  return "intake";
}

function renderMiniPipeline(wish) {
  const stages = [...flowStagesForWish(wish), "delivered"];
  const curIdx = wish.status === "delivered" ? stages.length - 1 : Math.max(0, stages.indexOf(wish.current_stage));
  const steps = stages
    .map((st, idx) => {
      let cls = "";
      if (wish.status === "delivered" || idx < curIdx) cls = "is-done";
      else if (idx === curIdx) cls = wish.status === "blocked" ? "is-blocked" : "is-current";
      return `<span class="mini-pipe__step ${cls}" title="${esc(st)}">${esc(shortStageLabel(st))}</span>`;
    })
    .join('<span class="mini-pipe__arrow">›</span>');
  return `<div class="mini-pipe" aria-label="Stage progress">${steps}</div>`;
}

function renderBoardView() {
  const q = state.boardSearch.trim().toLowerCase();
  const filtered = state.wishes.filter((w) => {
    if (state.boardStatus !== "all" && w.status !== state.boardStatus) return false;
    if (!q) return true;
    const sw = sysmlWishById(w.wish_id);
    const hay = [w.wish_id, w.title, w.flow_id, w.current_stage, sw?.doc || "", ...(sw?.derives || [])].join(" ").toLowerCase();
    return hay.includes(q);
  });

  const cols = [
    { id: "intake", label: "Intake", sub: "Initialized · awaiting first gate pass" },
    { id: "in_progress", label: "In Progress", sub: "Advancing through gated stages" },
    { id: "blocked", label: "Blocked", sub: "Failed gate or target escalation" },
    { id: "delivered", label: "Delivered", sub: "All gates passed & accepted" },
  ];

  const colHtml = cols
    .map((col) => {
      const items = filtered.filter((w) => lifecycleBucket(w) === col.id);
      const cards = items.length
        ? items
            .map((w) => {
              const sw = sysmlWishById(w.wish_id);
              const derives = sw?.derives || [];
              const reqs = derives.map(reqByName).filter(Boolean);
              const targets = derives.map(targetBySymbol).filter(Boolean);
              const docText = sw?.doc || w.description || "No SysML doc summary.";
              return `
                <div class="card" role="button" tabindex="0" data-open-wish="${esc(w.wish_id)}">
                  <div class="card__top">
                    <span class="card__id">${esc(w.wish_id)}</span>
                    <span>${badge(w.status, statusClass(w.status))}</span>
                  </div>
                  <div class="card__doc">${esc(docText)}</div>
                  ${renderMiniPipeline(w)}
                  <div class="card__meta">
                    ${badge(w.flow_id)}
                    ${badge(`rev ${w.head_revision ?? 0}`)}
                    ${
                      reqs.length
                        ? badge(`${reqs.length} linked req(s)`, "badge--syntactic")
                        : targets.length
                          ? badge(`${targets.length} target(s)`, "badge--semantic")
                          : ""
                    }
                  </div>
                  <div class="card__foot">
                    <span>Active: <strong class="mono" style="color:var(--text)">${esc(w.current_stage || "—")}</strong></span>
                    <span style="color:var(--accent)">State &amp; Trace Graph →</span>
                  </div>
                </div>`;
            })
            .join("")
        : `<div class="empty" style="padding:18px;font-size:12px">No wishes in ${esc(col.label)}</div>`;
      return `
        <section class="col col--${col.id}">
          <div class="col__head">
            <div>
              <span>${esc(col.label)}</span>
              <span class="col__sub">${esc(col.sub)}</span>
            </div>
            <span class="badge">${items.length}</span>
          </div>
          <div class="col__body">${cards}</div>
        </section>`;
    })
    .join("");

  return `
    <div class="toolbar">
      <input class="search" id="board-search" type="search" placeholder="Filter wishes, linked requirements, or text…" value="${esc(state.boardSearch)}" />
      <div class="filter-group">
        ${["all", "active", "blocked", "delivered"]
          .map((st) => `<button class="pill-btn ${state.boardStatus === st ? "is-active" : ""}" data-board-status="${st}" type="button">${st}</button>`)
          .join("")}
      </div>
    </div>
    <div class="board-scroll">
      <div class="board">${colHtml}</div>
    </div>
  `;
}

// ---- Honest State & Traceability Flow Graph (Actual Reached Frontier vs Planned SysML Blueprint) ----

const TRACE_LANES = [
  { id: "wish", label: "1. Wish", color: "#a78bfa" },
  { id: "req", label: "2. Req / Target", color: "#38bdf8" },
  { id: "comp", label: "3. Arch / Design", color: "#60a5fa" },
  { id: "code", label: "4. Code Binding", color: "#34d399" },
  { id: "ver", label: "5. Verification", color: "#2dd4bf" },
  { id: "test", label: "6. Test Binding", color: "#4ade80" },
];

function shortLabel(str, maxLen = 22) {
  const s = String(str || "");
  return s.length > maxLen ? s.slice(0, maxLen - 1) + "…" : s;
}

function wishReachedFlags(detail) {
  const isDelivered = detail?.status === "delivered";
  const stages = detail?.stages || [];
  const stageStatus = (id) => {
    const st = stages.find((s) => s.stage_id === id);
    return st ? st.status : null;
  };
  const activeOrDone = (id) => {
    if (isDelivered) return true;
    if (detail?.current_stage === id) return true;
    const s = stageStatus(id);
    return s === "completed" || s === "active" || s === "passed";
  };
  const done = (id) => isDelivered || stageStatus(id) === "completed" || stageStatus(id) === "passed";
  return {
    isDelivered,
    reachedReq: activeOrDone("requirements") || activeOrDone("design") || activeOrDone("implement") || activeOrDone("verify") || done("wish"),
    reachedDesign: activeOrDone("design") || activeOrDone("implement") || activeOrDone("verify") || done("requirements"),
    reachedImpl: activeOrDone("implement") || activeOrDone("verify") || done("design"),
    reachedVerify: activeOrDone("verify") || done("implement"),
  };
}

function buildWishTraceGraph(wishId, detail, { showPlanned = false } = {}) {
  const sysml = state.sysml || {};
  const sw = sysmlWishById(wishId);
  const comps = new Map((sysml.components || []).map((c) => [c.name, c]));
  const vers = new Map((sysml.verifications || []).map((v) => [v.name, v]));
  const reached = wishReachedFlags(detail);

  const nodes = new Map();
  const edges = [];
  const edgeKeys = new Set();
  let hiddenPlannedCount = 0;

  const addNode = (node) => {
    if (!nodes.has(node.id)) nodes.set(node.id, node);
    return nodes.get(node.id);
  };
  const addEdge = (from, to, pending = false) => {
    const key = `${from}->${to}`;
    if (edgeKeys.has(key) || !nodes.has(from) || !nodes.has(to)) return;
    edgeKeys.add(key);
    edges.push({ id: key, from, to, pending });
  };

  const wishNodeId = `wish:${wishId}`;
  addNode({
    id: wishNodeId,
    lane: "wish",
    title: wishId,
    sub: `${detail?.current_stage || "—"} · ${detail?.status || "active"} · rev ${detail?.head_revision ?? 0}`,
    tag: "actual",
    color: "#a78bfa",
    pending: false,
    meta: { type: "wish", wishId, doc: sw?.doc || detail?.description || "", file: sw?.file || null },
  });

  const derives = sw?.derives || [];
  const frontierSources = [];

  for (const item of derives) {
    const req = reqByName(item);
    if (req) {
      const reqIsActual = reached.reachedReq;
      const reqNodeId = `req:${req.name}`;
      if (reqIsActual || showPlanned) {
        addNode({
          id: reqNodeId,
          lane: "req",
          title: req.name,
          sub: req.rationale || req.doc || "SysML requirement",
          tag: reqIsActual ? "active" : "planned",
          color: "#38bdf8",
          pending: !reqIsActual,
          meta: { type: "requirement", req, planned: !reqIsActual },
        });
        addEdge(wishNodeId, reqNodeId, !reqIsActual);
      } else {
        hiddenPlannedCount += 1;
        continue;
      }

      const sats = req.satisfied_by || [];
      const verList = req.verified_by || [];
      const codeIdsForReq = [];

      if (reached.reachedDesign || showPlanned) {
        for (const s of sats) {
          const leaf = s.split("::").pop().split(".").pop();
          const comp = comps.get(leaf);
          const compNodeId = `comp:${leaf}`;
          const compActual = reached.reachedDesign;
          addNode({
            id: compNodeId,
            lane: "comp",
            title: leaf,
            sub: comp?.doc || s,
            tag: compActual ? "active" : "planned",
            color: "#60a5fa",
            pending: !compActual,
            meta: { type: "component", name: leaf, qualified: s, comp: comp || null, planned: !compActual },
          });
          addEdge(reqNodeId, compNodeId, !compActual);

          const cbs = comp?.code_bindings || [];
          const activeCbs = cbs.filter((b) => b.status === "implemented" || b.status === "partial");
          if (activeCbs.length) {
            for (const cb of activeCbs) {
              const cbNodeId = `code:${cb.path}`;
              addNode({
                id: cbNodeId,
                lane: "code",
                title: cb.path,
                sub: cb.symbols || cb.repo || "code binding",
                tag: cb.status,
                color: cb.status === "implemented" ? "#34d399" : "#fbbf24",
                pending: false,
                meta: { type: "code", binding: cb, component: leaf },
              });
              addEdge(compNodeId, cbNodeId, false);
              codeIdsForReq.push(cbNodeId);
            }
          } else if (showPlanned) {
            const pendId = `code-pending:${leaf}`;
            addNode({
              id: pendId,
              lane: "code",
              title: `pending · ${leaf}`,
              sub: "No implemented @CodeBinding yet",
              tag: "planned",
              color: "#fbbf24",
              pending: true,
              meta: { type: "code-pending", component: leaf },
            });
            addEdge(compNodeId, pendId, true);
            codeIdsForReq.push(pendId);
          } else {
            codeIdsForReq.push(compNodeId);
          }
        }
      } else {
        hiddenPlannedCount += sats.length + verList.length;
        frontierSources.push(reqNodeId);
      }

      if (reached.reachedVerify || showPlanned) {
        for (const v of verList) {
          const leaf = v.split("::").pop().split(".").pop();
          const ver = vers.get(leaf);
          const verNodeId = `ver:${leaf}`;
          const verActual = reached.reachedVerify;
          addNode({
            id: verNodeId,
            lane: "ver",
            title: leaf,
            sub: ver?.doc || v,
            tag: verActual ? "active" : "planned",
            color: "#2dd4bf",
            pending: !verActual,
            meta: { type: "verification", name: leaf, qualified: v, ver: ver || null, planned: !verActual },
          });
          if (codeIdsForReq.length) {
            for (const cid of codeIdsForReq) {
              const cNode = nodes.get(cid);
              addEdge(cid, verNodeId, !verActual || Boolean(cNode?.pending));
            }
          } else {
            addEdge(reqNodeId, verNodeId, !verActual);
          }

          const tbs = ver?.test_bindings || [];
          if (tbs.length && (verActual || showPlanned)) {
            for (const tb of tbs) {
              const tbNodeId = `test:${tb.path}`;
              addNode({
                id: tbNodeId,
                lane: "test",
                title: tb.path,
                sub: tb.selector || tb.command || "test binding",
                tag: verActual ? tb.level || "test" : "planned",
                color: "#4ade80",
                pending: !verActual,
                meta: { type: "test", binding: tb, verification: leaf, planned: !verActual },
              });
              addEdge(verNodeId, tbNodeId, !verActual);
            }
          } else if (showPlanned) {
            const tPendId = `test-pending:${leaf}`;
            addNode({
              id: tPendId,
              lane: "test",
              title: `planned · ${leaf}`,
              sub: "No @TestBinding executed yet",
              tag: "planned",
              color: "#fbbf24",
              pending: true,
              meta: { type: "test-pending", verification: leaf },
            });
            addEdge(verNodeId, tPendId, true);
          }
        }
      }
      continue;
    }

    const dt = targetBySymbol(item);
    if (dt) {
      const dtNodeId = `target:${dt.target_id}`;
      addNode({
        id: dtNodeId,
        lane: "req",
        title: `${dt.target_id} · ${dt.symbol}`,
        sub: dt.summary || "DeliveryTarget",
        tag: dt.human_approved ? "approved" : "pending",
        color: "#f472b6",
        pending: !dt.human_approved,
        meta: { type: "target", target: dt },
      });
      addEdge(wishNodeId, dtNodeId, !dt.human_approved);
    }
  }

  // When planned overlay is OFF and downstream stages are not reached yet, add one honest frontier card
  if (!showPlanned && hiddenPlannedCount > 0) {
    const frontierLane = reached.reachedReq ? "comp" : "req";
    const frontierId = `frontier:${wishId}`;
    addNode({
      id: frontierId,
      lane: frontierLane,
      title: `Gate: ${detail?.current_stage || "intake"}`,
      sub: `${hiddenPlannedCount} planned link(s) not reached yet`,
      tag: "frontier",
      color: "#fbbf24",
      pending: true,
      meta: { type: "frontier", stage: detail?.current_stage || "intake", plannedCount: hiddenPlannedCount },
    });
    const sources = frontierSources.length ? frontierSources : [wishNodeId];
    for (const src of sources) addEdge(src, frontierId, true);
  }

  // Only render lanes that have nodes (keeps actual-only view compact and honest!)
  const visibleLanes = TRACE_LANES.filter((l) => Array.from(nodes.values()).some((n) => n.lane === l.id));
  const laneBuckets = Object.fromEntries(visibleLanes.map((l) => [l.id, []]));
  for (const node of nodes.values()) {
    laneBuckets[node.lane]?.push(node);
  }

  const laneW = 220;
  const laneGap = 48;
  const padX = 14;
  const headerH = 42;
  const nodeW = 200;
  const nodeH = 48;
  const nodeGap = 10;
  const padBottom = 16;

  const maxCount = Math.max(1, ...visibleLanes.map((l) => laneBuckets[l.id].length));
  const contentH = maxCount * nodeH + Math.max(0, maxCount - 1) * nodeGap;
  const svgH = headerH + contentH + padBottom + 10;
  const svgW = padX * 2 + visibleLanes.length * laneW + Math.max(0, visibleLanes.length - 1) * laneGap;

  visibleLanes.forEach((lane, idx) => {
    const bucket = laneBuckets[lane.id];
    const x = padX + idx * (laneW + laneGap);
    const laneContentH = bucket.length * nodeH + Math.max(0, bucket.length - 1) * nodeGap;
    const startY = headerH + Math.max(0, Math.floor((contentH - laneContentH) / 2));
    bucket.forEach((n, row) => {
      n.x = x + 10;
      n.y = startY + row * (nodeH + nodeGap);
      n.w = nodeW;
      n.h = nodeH;
    });
  });

  return { nodes, edges, visibleLanes, laneBuckets, svgW, svgH, laneW, laneGap, padX, hiddenPlannedCount };
}

function renderTraceSvg(graph, instanceId) {
  const { nodes, edges, visibleLanes, laneBuckets, svgW, svgH, laneW, laneGap, padX } = graph;
  if (!nodes.size) {
    return `<div class="empty">No trace nodes available for this wish.</div>`;
  }

  const laneBgs = visibleLanes
    .map((lane, idx) => {
      const x = padX + idx * (laneW + laneGap);
      const cnt = laneBuckets[lane.id].length;
      return `
        <g>
          <rect class="trace-lane-bg" x="${x}" y="6" width="${laneW}" height="${svgH - 12}" />
          <rect x="${x}" y="6" width="${laneW}" height="3" fill="${lane.color}" rx="2" opacity="0.85" />
          <text class="trace-lane-title" x="${x + 10}" y="25">${esc(lane.label)}</text>
          <text class="trace-lane-sub" x="${x + laneW - 10}" y="25" text-anchor="end">${cnt}</text>
        </g>`;
    })
    .join("");

  const edgePaths = edges
    .map((e) => {
      const a = nodes.get(e.from);
      const b = nodes.get(e.to);
      if (!a || !b) return "";
      const x1 = a.x + a.w;
      const y1 = a.y + a.h / 2;
      const x2 = b.x;
      const y2 = b.y + b.h / 2;
      const dx = Math.max(24, (x2 - x1) * 0.45);
      const d = `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
      return `<path class="trace-edge ${e.pending ? "is-pending" : ""}" data-from="${esc(e.from)}" data-to="${esc(e.to)}" d="${d}" />`;
    })
    .join("");

  const nodeEls = Array.from(nodes.values())
    .map((n) => {
      const title = shortLabel(n.title, 20);
      const sub = shortLabel(n.sub, 27);
      const tag = shortLabel(n.tag, 10);
      return `
        <g class="trace-node ${n.pending ? "is-pending" : ""}" data-node-id="${esc(n.id)}" transform="translate(${n.x}, ${n.y})">
          <title>${esc(n.title)}\n${esc(n.sub)}</title>
          <rect class="node-box" width="${n.w}" height="${n.h}" />
          <rect class="node-bar" x="1" y="6" width="3.5" height="${n.h - 12}" fill="${n.color}" />
          <text class="node-title" x="11" y="19">${esc(title)}</text>
          <text class="node-sub" x="11" y="36">${esc(sub)}</text>
          <text class="node-tag" x="${n.w - 8}" y="19" text-anchor="end" opacity="0.78">${esc(tag)}</text>
        </g>`;
    })
    .join("");

  return `
    <svg class="trace-svg" data-trace-svg="${esc(instanceId)}" width="${svgW}" height="${svgH}" viewBox="0 0 ${svgW} ${svgH}" role="img" aria-label="Wish State and Traceability Flow Graph">
      ${laneBgs}
      <g class="trace-edges">${edgePaths}</g>
      <g class="trace-nodes">${nodeEls}</g>
    </svg>`;
}

function connectedClosure(graph, startId) {
  const fwd = new Map();
  const rev = new Map();
  for (const e of graph.edges) {
    if (!fwd.has(e.from)) fwd.set(e.from, []);
    if (!rev.has(e.to)) rev.set(e.to, []);
    fwd.get(e.from).push(e.to);
    rev.get(e.to).push(e.from);
  }
  const visited = new Set([startId]);
  const bfs = (adj) => {
    const q = [startId];
    while (q.length) {
      const cur = q.shift();
      for (const nxt of adj.get(cur) || []) {
        if (!visited.has(nxt)) {
          visited.add(nxt);
          q.push(nxt);
        }
      }
    }
  };
  bfs(fwd);
  bfs(rev);
  return visited;
}

function renderTraceInspector(graph, nodeId) {
  const n = nodeId ? graph.nodes.get(nodeId) : null;
  if (!n) {
    return `
      <div class="trace-inspector__head">
        <strong>State &amp; Trace Inspector</strong>
        <span class="section__sub">Solid = actually reached · Dashed = planned SysML blueprint (not yet passed/implemented). Hover or click any node to inspect.</span>
      </div>`;
  }
  const m = n.meta || {};
  let details = "";
  let actions = "";
  if (m.type === "wish") {
    details = `<div>${esc(m.doc || "No SysML doc summary.")}</div>`;
    if (m.file) actions = `<button class="btn btn--ghost btn--sm mono" type="button" data-open-sysml="${esc(m.file)}">${esc(m.file)}</button>`;
  } else if (m.type === "frontier") {
    details = `<div style="color:var(--amber)">Current gate frontier: stage <code>${esc(m.stage)}</code> has not passed yet. ${m.plannedCount} planned downstream SysML link(s) are hidden until reached (enable "Overlay Planned SysML Blueprint" to preview).</div>`;
  } else if (m.type === "requirement") {
    const r = m.req;
    details = `
      <div><strong>Rationale:</strong> ${esc(r.rationale || "—")}</div>
      ${r.acceptance_criterion ? `<div><strong>Acceptance:</strong> ${esc(r.acceptance_criterion)}</div>` : ""}
      ${r.doc_section ? `<div class="trace-inspector__meta"><span>Doc: <code>${esc(r.doc_section.document)}#${esc(r.doc_section.section)}</code></span></div>` : ""}`;
    if (r.file) actions = `<button class="btn btn--ghost btn--sm mono" type="button" data-open-sysml="${esc(r.file)}">${esc(r.file)}:${r.line}</button>`;
  } else if (m.type === "target") {
    const t = m.target;
    details = `<div><strong>Summary:</strong> ${esc(t.summary)}</div><div class="trace-inspector__meta"><span><strong>Observability:</strong> ${esc(t.observability_method)}</span></div>`;
  } else if (m.type === "component") {
    const c = m.comp;
    details = `<div>${m.planned ? `${badge("planned only", "badge--pending")} ` : ""}${esc(c?.doc || m.qualified)}</div>`;
    if (c?.file) actions = `<button class="btn btn--ghost btn--sm mono" type="button" data-open-sysml="${esc(c.file)}">${esc(c.file)}:${c.line}</button>`;
  } else if (m.type === "code") {
    const b = m.binding;
    details = `<div class="trace-inspector__meta"><span><strong>Path:</strong> <code>${esc(b.path)}</code></span><span>·</span><span><strong>Symbols:</strong> <code>${esc(b.symbols || "—")}</code></span></div>`;
  } else if (m.type === "code-pending") {
    details = `<div style="color:var(--amber)">No implemented <code>@CodeBinding</code> authored for <code>${esc(m.component)}</code> yet.</div>`;
  } else if (m.type === "verification") {
    const v = m.ver;
    details = `<div>${m.planned ? `${badge("planned only", "badge--pending")} ` : ""}${esc(v?.doc || m.qualified)}</div>`;
    if (v?.file) actions = `<button class="btn btn--ghost btn--sm mono" type="button" data-open-sysml="${esc(v.file)}">${esc(v.file)}:${v.line}</button>`;
  } else if (m.type === "test") {
    const b = m.binding;
    details = `<div class="trace-inspector__meta"><span><strong>Path:</strong> <code>${esc(b.path)}</code></span><span>·</span><span><strong>Level:</strong> ${badge(b.level)}</span></div>`;
  } else if (m.type === "test-pending") {
    details = `<div style="color:var(--amber)">No <code>@TestBinding</code> executed for <code>${esc(m.verification)}</code> yet.</div>`;
  }

  return `
    <div class="trace-inspector__head">
      <div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
        <strong class="mono">${esc(n.title)}</strong>
        ${badge(n.pending ? "planned / unreached" : "actual", n.pending ? "badge--pending" : "badge--passed")}
        ${badge(n.tag)}
      </div>
      <div style="display:flex;gap:6px;flex-wrap:wrap">${actions}</div>
    </div>
    <div style="font-size:12.5px;color:var(--muted)">${details}</div>`;
}

function bindTraceSvg(container, graph, inspectorEl) {
  const svg = container.querySelector(".trace-svg");
  if (!svg) return;
  const nodeEls = Array.from(svg.querySelectorAll(".trace-node"));
  const edgeEls = Array.from(svg.querySelectorAll(".trace-edge"));
  let pinnedId = null;

  const applyHighlight = (focusId) => {
    if (!focusId) {
      nodeEls.forEach((el) => el.classList.remove("is-dim", "is-lit", "is-selected"));
      edgeEls.forEach((el) => el.classList.remove("is-dim", "is-lit"));
      return;
    }
    const lit = connectedClosure(graph, focusId);
    nodeEls.forEach((el) => {
      const id = el.dataset.nodeId;
      const isLit = lit.has(id);
      el.classList.toggle("is-lit", isLit);
      el.classList.toggle("is-dim", !isLit);
      el.classList.toggle("is-selected", id === pinnedId);
    });
    edgeEls.forEach((el) => {
      const isLit = lit.has(el.dataset.from) && lit.has(el.dataset.to);
      el.classList.toggle("is-lit", isLit);
      el.classList.toggle("is-dim", !isLit);
    });
  };

  const refreshInspector = (focusId) => {
    if (!inspectorEl) return;
    inspectorEl.innerHTML = renderTraceInspector(graph, focusId);
    inspectorEl.querySelectorAll("[data-open-sysml]").forEach((btn) => {
      btn.addEventListener("click", () => openSysmlFileDrawer(btn.dataset.openSysml));
    });
  };

  nodeEls.forEach((el) => {
    const id = el.dataset.nodeId;
    el.addEventListener("mouseenter", () => {
      if (!pinnedId) { applyHighlight(id); refreshInspector(id); }
    });
    el.addEventListener("mouseleave", () => {
      if (!pinnedId) { applyHighlight(null); refreshInspector(null); }
    });
    el.addEventListener("click", (e) => {
      e.stopPropagation();
      pinnedId = pinnedId === id ? null : id;
      applyHighlight(pinnedId);
      refreshInspector(pinnedId);
    });
  });

  svg.addEventListener("click", () => {
    if (pinnedId) {
      pinnedId = null;
      applyHighlight(null);
      refreshInspector(null);
    }
  });

  refreshInspector(null);
}

function renderSysmlView() {
  const sysml = state.sysml || {};
  const targets = sysml.delivery_targets || [];
  const reqs = sysml.requirements || [];
  const comps = sysml.components || [];
  const vers = sysml.verifications || [];
  const files = sysml.model_files || [];
  const compMap = new Map(comps.map((c) => [c.name, c]));
  const verMap = new Map(vers.map((v) => [v.name, v]));

  const q = state.rtmSearch.trim().toLowerCase();
  const filteredReqs = reqs.filter((r) => {
    if (state.rtmFilter === "unsatisfied" && (r.satisfied_by || []).length > 0) return false;
    if (state.rtmFilter === "unverified" && (r.verified_by || []).length > 0) return false;
    if (state.rtmFilter === "bound") {
      const hasCb = (r.satisfied_by || []).some((s) => {
        const leaf = s.split("::").pop().split(".").pop();
        return (compMap.get(leaf)?.code_bindings || []).length > 0;
      });
      if (!hasCb) return false;
    }
    if (!q) return true;
    const hay = [r.name, r.rationale, r.acceptance_criterion, ...(r.satisfied_by || []), ...(r.verified_by || []), ...(r.derived_by_wishes || [])]
      .join(" ")
      .toLowerCase();
    return hay.includes(q);
  });

  const targetCards = targets.length
    ? `<div class="grid-cards">${targets
        .map(
          (t) => `
        <div class="info-card">
          <div class="info-card__head">
            <strong class="mono">${esc(t.target_id)} · ${esc(t.symbol)}</strong>
            ${badge(t.human_approved ? "human approved" : "pending human freeze", t.human_approved ? "badge--approved" : "badge--pending")}
          </div>
          <div>${esc(t.summary)}</div>
          <div class="info-card__kv"><strong>Metric:</strong> ${esc(t.metric)}</div>
          <div class="info-card__kv"><strong>Threshold:</strong> ${esc(t.threshold)}</div>
          <div class="info-card__kv"><strong>Observability:</strong> ${esc(t.observability_method)}</div>
          ${t.correctness_guard ? `<div class="info-card__kv"><strong>Correctness guard:</strong> ${esc(t.correctness_guard)}</div>` : ""}
        </div>`,
        )
        .join("")}</div>`
    : `<div class="empty">No <code>DeliveryTarget</code> items declared in <code>mbse/model/</code>.</div>`;

  const rtmRows = filteredReqs.length
    ? filteredReqs
        .map((r) => {
          const cbCells = [];
          for (const s of r.satisfied_by || []) {
            const leaf = s.split("::").pop().split(".").pop();
            for (const cb of compMap.get(leaf)?.code_bindings || []) {
              cbCells.push(`<code>${esc(cb.path)}</code> ${badge(cb.status)}`);
            }
          }
          const tbCells = [];
          for (const v of r.verified_by || []) {
            const leaf = v.split("::").pop().split(".").pop();
            for (const tb of verMap.get(leaf)?.test_bindings || []) {
              tbCells.push(`<code>${esc(tb.path)}</code> ${badge(tb.level)}`);
            }
          }
          const wishLinks = (r.derived_by_wishes || [])
            .map((wid) => `<button class="link-btn" type="button" data-open-wish="${esc(wid)}">${esc(wid)}</button>`)
            .join(", ");
          const docCell = r.doc_section ? `<code>${esc(r.doc_section.document)}#${esc(r.doc_section.section)}</code>` : "—";
          return `
            <tr>
              <td>
                <div class="mono" style="font-weight:600">${esc(r.name)}</div>
                <div style="color:var(--muted);font-size:11.5px;margin-top:3px">${esc(r.rationale || r.doc || "—")}</div>
              </td>
              <td>${wishLinks || "—"}</td>
              <td>${(r.satisfied_by || []).map((s) => `<div><code>${esc(s)}</code></div>`).join("") || badge("unsatisfied", "badge--blocked")}</td>
              <td>${cbCells.join("<br>") || `<span style="color:var(--muted)">pending</span>`}</td>
              <td>${(r.verified_by || []).map((v) => `<div><code>${esc(v)}</code></div>`).join("") || badge("unverified", "badge--pending")}</td>
              <td>${tbCells.join("<br>") || `<span style="color:var(--muted)">planned</span>`}</td>
              <td>${docCell}</td>
            </tr>`;
        })
        .join("")
    : `<tr><td colspan="7" style="text-align:center;color:var(--muted);padding:24px">No matching SysML requirements.</td></tr>`;

  const fileChips = files
    .map(
      (f) =>
        `<button class="btn btn--ghost btn--sm mono" type="button" data-open-sysml="${esc(f.path)}">${esc(f.path)} (${f.lines}L)</button>`,
    )
    .join(" ");

  return `
    <section class="section">
      <div class="section__head">
        <h2 class="section__title">SysML Source Files</h2>
        <div class="section__sub">Click any model file to inspect read-only SysML v2 source</div>
      </div>
      <div style="display:flex;gap:8px;flex-wrap:wrap">${fileChips || `<span class="section__sub">No mbse/model/*.sysml files found.</span>`}</div>
    </section>

    <section class="section">
      <div class="section__head">
        <h2 class="section__title">Delivery Targets (Human Authority)</h2>
        <div class="section__sub">Measurable objectives with observability methods and correctness guards</div>
      </div>
      ${targetCards}
    </section>

    <section class="section">
      <div class="section__head">
        <h2 class="section__title">Live SysML Requirements Traceability Matrix (RTM)</h2>
        <div class="section__sub">Declaration links express design/verification intent, not executed passes</div>
      </div>
      <div class="toolbar">
        <input class="search" id="rtm-search" type="search" placeholder="Filter requirements, components, verifications, wishes…" value="${esc(state.rtmSearch)}" />
        <div class="filter-group">
          ${[
            ["all", `All (${reqs.length})`],
            ["unsatisfied", "Unsatisfied"],
            ["unverified", "Unverified"],
            ["bound", "Has @CodeBinding"],
          ]
            .map(([k, lbl]) => `<button class="pill-btn ${state.rtmFilter === k ? "is-active" : ""}" data-rtm-filter="${k}" type="button">${lbl}</button>`)
            .join("")}
        </div>
      </div>
      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>Requirement &amp; Rationale</th>
              <th>Wish</th>
              <th>Satisfied By (L1/L2)</th>
              <th>@CodeBinding</th>
              <th>Planned Verification</th>
              <th>@TestBinding</th>
              <th>@DocSection</th>
            </tr>
          </thead>
          <tbody>${rtmRows}</tbody>
        </table>
      </div>
    </section>

    <section class="section">
      <div class="section__head">
        <h2 class="section__title">Architecture Components &amp; Planned Verifications</h2>
        <div class="section__sub">${comps.length} definitions · ${vers.length} verification cases</div>
      </div>
      <div class="grid-cards">
        ${comps
          .map(
            (c) => `
          <div class="info-card">
            <div class="info-card__head">
              <strong class="mono">${esc(c.name)}</strong>
              ${badge(c.kind)}
            </div>
            <div style="font-size:12px;color:var(--muted)">${esc(c.doc || "—")}</div>
            <div class="info-card__kv">
              <button class="link-btn" type="button" data-open-sysml="${esc(c.file)}">${esc(c.file)}:${c.line}</button>
            </div>
          </div>`,
          )
          .join("")}
      </div>
    </section>
  `;
}

function renderRulesView() {
  const syntactic = state.checkpoints.filter((c) => c.kind === "syntactic");
  const semantic = state.checkpoints.filter((c) => c.kind === "semantic");

  const renderCard = (c) => `
    <div class="info-card">
      <div class="info-card__head">
        <strong class="mono">${esc(c.checkpoint_id)}</strong>
        <span>
          ${badge(c.kind, c.kind === "syntactic" ? "badge--syntactic" : "badge--semantic")}
          ${c.builtin ? badge("built-in") : badge("project", "badge--passed")}
        </span>
      </div>
      <div>${esc(c.title)}</div>
      <div class="info-card__kv">
        ${
          c.kind === "syntactic"
            ? `<strong>Script executor:</strong> <code>${esc(c.executor?.command_uri || "—")}</code> · ${c.rule_count ?? 0} deterministic rule(s)`
            : `<strong>Criteria:</strong> ${c.criteria_count ?? 0} explicit semantic criterion(s)`
        }
      </div>
    </div>`;

  const flowCards = state.flows
    .map(
      (f) => `
      <div class="info-card">
        <div class="info-card__head">
          <strong>${esc(f.title || f.flow_id)}</strong>
          ${badge(f.flow_id)}
        </div>
        <div style="font-size:12px;color:var(--muted)">${esc(f.summary || "")}</div>
        <div class="trace-chain" style="margin-top:4px">
          ${(f.stages || []).map((st) => badge(st.stage_id, "badge--active")).join('<span class="arrow">→</span>')}
        </div>
      </div>`,
    )
    .join("");

  return `
    <section class="section">
      <div class="section__head">
        <h2 class="section__title">Declared Flows</h2>
        <div class="section__sub">Selectable workflow topologies (read-only)</div>
      </div>
      <div class="grid-cards">${flowCards}</div>
    </section>

    <section class="section">
      <div class="section__head">
        <h2 class="section__title">Experience + Discipline: Syntactic &amp; Semantic Checkpoints</h2>
        <div class="section__sub">Authored in Git (<code>checkpoints/library.json</code>); frozen into each wish at initialization</div>
      </div>
      <div class="two-col">
        <div>
          <h3 style="margin:0 0 10px;font-size:14px">Discipline · Syntactic Rules (${syntactic.length})</h3>
          <div style="display:flex;flex-direction:column;gap:10px">${syntactic.map(renderCard).join("")}</div>
        </div>
        <div>
          <h3 style="margin:0 0 10px;font-size:14px">Experience · Semantic Rules (${semantic.length})</h3>
          <div style="display:flex;flex-direction:column;gap:10px">${semantic.map(renderCard).join("")}</div>
        </div>
      </div>
    </section>
  `;
}

function renderAuthView() {
  const keysData = state.authKeys || {};
  const auditData = state.authAudit || {};
  const keys = keysData.keys || [];
  const entries = auditData.entries || [];
  const signedMode = keysData.auth_mode === "signed_required";
  const verified = auditData.verified !== false;
  const findings = auditData.findings || [];

  const keyRows = keys.length
    ? keys
        .map(
          (k) => `
        <tr>
          <td>
            <div style="font-weight:600">${esc(k.display_name)}</div>
            <div class="mono" style="color:var(--muted);font-size:11.5px">@${esc(k.handle)} · ${esc(k.device)}</div>
          </td>
          <td>${badge(k.role, k.role === "owner" ? "badge--semantic" : "badge--syntactic")}</td>
          <td>${badge(k.principal_kind || "human")}</td>
          <td><code class="mono">${esc(k.key_id)}</code></td>
          <td><code class="mono">${esc(k.alg)}</code></td>
          <td>${badge(k.status, k.status === "active" ? "badge--passed" : "badge--blocked")}</td>
          <td class="mono" style="font-size:11.5px">${esc(k.added_at || "—")}</td>
        </tr>`,
        )
        .join("")
    : `<tr><td colspan="7" style="text-align:center;color:var(--muted);padding:20px">No registered public keys yet (project is in local unsigned mode).</td></tr>`;

  const auditRows = entries.length
    ? entries
        .map(
          (e) => `
        <tr>
          <td class="mono">#${esc(e.seq)}</td>
          <td>${badge(e.action, "badge--syntactic")}</td>
          <td class="mono">${esc(e.target)}</td>
          <td>
            <span style="font-weight:600">@${esc(e.actor_handle)}</span>
            ${badge(e.role)}
            ${badge(e.principal_kind || "human")}
          </td>
          <td class="mono" style="font-size:11.5px">${esc(e.envelope?.key_id || "—")}</td>
          <td>${badge(e.outcome, statusClass(e.outcome === "accepted" ? "passed" : e.outcome))}</td>
          <td class="mono" style="font-size:11.5px">${esc(e.envelope?.signed_at || "—")}</td>
          <td class="mono" style="font-size:11.5px" title="${esc(e.entry_sha256 || "")}">${esc((e.entry_sha256 || "").slice(0, 12))}…</td>
        </tr>`,
        )
        .join("")
    : `<tr><td colspan="8" style="text-align:center;color:var(--muted);padding:20px">No signed write audit entries recorded yet.</td></tr>`;

  return `
    <section class="section">
      <div class="section__head">
        <h2 class="section__title">Write Authentication &amp; Audit Chain</h2>
        <div class="section__sub">Reads stay open; writes require an Ed25519 signature from a registered key when enabled</div>
      </div>
      <div class="grid-cards">
        <div class="info-card">
          <div class="info-card__head">
            <strong>Policy Mode</strong>
            ${badge(signedMode ? "signed_required" : "local_unsigned", signedMode ? "badge--passed" : "badge--pending")}
          </div>
          <div class="info-card__kv"><strong>Store ID:</strong> <code class="mono">${esc(keysData.store_id || "not initialized")}</code></div>
          <div class="info-card__kv"><strong>Algorithm:</strong> <code class="mono">xdesign-ed25519-v1</code></div>
          <div class="info-card__kv"><strong>Roles:</strong> <code>owner</code> (key admin + writes) · <code>member</code> (writes)</div>
        </div>
        <div class="info-card">
          <div class="info-card__head">
            <strong>Cryptographic Audit Integrity</strong>
            ${badge(verified ? "chain verified" : `${findings.length} finding(s)`, verified ? "badge--passed" : "badge--blocked")}
          </div>
          <div class="info-card__kv"><strong>Registry revisions:</strong> ${esc(auditData.registry_revisions ?? 0)}</div>
          <div class="info-card__kv"><strong>Signed mutations:</strong> ${esc(auditData.audit_entries ?? 0)}</div>
          <div class="info-card__kv"><strong>Offline verify:</strong> <code>xdesign audit verify</code></div>
        </div>
        <div class="info-card">
          <div class="info-card__head">
            <strong>Member Onboarding (CLI)</strong>
            ${badge("manual key approval", "badge--syntactic")}
          </div>
          <div class="info-card__kv"><strong>1. Member:</strong> <code>xdesign identity init --handle alice --name "Alice"</code></div>
          <div class="info-card__kv"><strong>2. Owner:</strong> <code>xdesign key add --token "xdreg1:..." --role member</code></div>
          <div class="info-card__kv"><strong>3. Verify:</strong> <code>xdesign target set hole --url http://127.0.0.1:7788 &amp;&amp; xdesign whoami --target hole</code></div>
        </div>
      </div>
    </section>

    <section class="section">
      <div class="section__head">
        <h2 class="section__title">Registered Public Keys (${keys.length})</h2>
        <div class="section__sub">Revoked keys remain retained so historical audit signatures stay verifiable</div>
      </div>
      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>Member &amp; Device</th>
              <th>Role</th>
              <th>Kind</th>
              <th>Key ID</th>
              <th>Algorithm</th>
              <th>Status</th>
              <th>Added At (UTC)</th>
            </tr>
          </thead>
          <tbody>${keyRows}</tbody>
        </table>
      </div>
    </section>

    <section class="section">
      <div class="section__head">
        <h2 class="section__title">Signed Mutation Audit Trail (${entries.length})</h2>
        <div class="section__sub">Hash-chained, Ed25519-signed record of every authenticated project write</div>
      </div>
      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              <th>Seq</th>
              <th>Action</th>
              <th>Target</th>
              <th>Signed By</th>
              <th>Key ID</th>
              <th>Outcome</th>
              <th>Signed At (UTC)</th>
              <th>Entry Hash</th>
            </tr>
          </thead>
          <tbody>${auditRows}</tbody>
        </table>
      </div>
    </section>
  `;
}

function render() {
  updateChrome();
  const root = document.getElementById("view");
  if (!root) return;
  if (state.tab === "sysml") root.innerHTML = renderSysmlView();
  else if (state.tab === "rules") root.innerHTML = renderRulesView();
  else if (state.tab === "auth") root.innerHTML = renderAuthView();
  else root.innerHTML = renderBoardView();
  bindViewEvents(root);
}

function bindViewEvents(root) {
  const bSearch = root.querySelector("#board-search");
  if (bSearch) {
    bSearch.addEventListener("input", (e) => {
      state.boardSearch = e.target.value;
      render();
      const el = document.getElementById("board-search");
      if (el) { el.focus(); el.setSelectionRange(el.value.length, el.value.length); }
    });
  }
  const rSearch = root.querySelector("#rtm-search");
  if (rSearch) {
    rSearch.addEventListener("input", (e) => {
      state.rtmSearch = e.target.value;
      render();
      const el = document.getElementById("rtm-search");
      if (el) { el.focus(); el.setSelectionRange(el.value.length, el.value.length); }
    });
  }
  root.querySelectorAll("[data-board-status]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.boardStatus = btn.dataset.boardStatus;
      render();
    });
  });
  root.querySelectorAll("[data-rtm-filter]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.rtmFilter = btn.dataset.rtmFilter;
      render();
    });
  });
  root.querySelectorAll("[data-open-wish]").forEach((btn) => {
    btn.addEventListener("click", () => openWishDrawer(btn.dataset.openWish));
    btn.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        openWishDrawer(btn.dataset.openWish);
      }
    });
  });
  root.querySelectorAll("[data-open-sysml]").forEach((btn) => {
    btn.addEventListener("click", () => openSysmlFileDrawer(btn.dataset.openSysml));
  });
}

function showDrawer(kicker, title, bodyHtml) {
  document.getElementById("drawer-kicker").textContent = kicker;
  document.getElementById("drawer-title").textContent = title;
  const body = document.getElementById("drawer-body");
  body.innerHTML = bodyHtml;
  document.getElementById("drawer-backdrop").hidden = false;
  const drawer = document.getElementById("drawer");
  drawer.classList.add("is-open");
  drawer.setAttribute("aria-hidden", "false");
  body.querySelectorAll("[data-open-sysml]").forEach((btn) => {
    btn.addEventListener("click", () => openSysmlFileDrawer(btn.dataset.openSysml));
  });
  body.querySelectorAll("[data-open-material]").forEach((btn) => {
    btn.addEventListener("click", () => openMaterialDrawer(btn.dataset.wishId, btn.dataset.openMaterial));
  });
}

function closeDrawer() {
  state.openWishId = null;
  document.getElementById("drawer-backdrop").hidden = true;
  const drawer = document.getElementById("drawer");
  drawer.classList.remove("is-open");
  drawer.setAttribute("aria-hidden", "true");
}

async function openSysmlFileDrawer(relPath) {
  showDrawer("SysML Source (read-only)", relPath, `<div class="loading">Loading ${esc(relPath)}…</div>`);
  try {
    const file = await getJson(`/api/sysml/file?path=${encodeURIComponent(relPath)}`);
    const numbered = file.content
      .split("\n")
      .map((line, i) => `${String(i + 1).padStart(4, " ")} | ${line}`)
      .join("\n");
    showDrawer(
      `SysML Source · ${file.package || "package"} · ${file.lines} lines`,
      file.path,
      `<pre class="code-block">${esc(numbered)}</pre>`,
    );
  } catch (err) {
    showDrawer("SysML Source", relPath, `<div class="error-box">${esc(err.message)}</div>`);
  }
}

async function openMaterialDrawer(wishId, uri) {
  showDrawer(`Retained Material · ${wishId}`, uri, `<div class="loading">Loading material…</div>`);
  try {
    const data = await getJson(`/api/wishes/${encodeURIComponent(wishId)}/material?uri=${encodeURIComponent(uri)}`);
    const text = data.text ?? data.content ?? JSON.stringify(data, null, 2);
    showDrawer(`Retained Material · ${wishId}`, uri, `<pre class="code-block">${esc(text)}</pre>`);
  } catch (err) {
    showDrawer(`Retained Material · ${wishId}`, uri, `<div class="error-box">${esc(err.message)}</div>`);
  }
}

async function openWishDrawer(wishId) {
  state.openWishId = wishId;
  showDrawer("Wish SysML Trace (read-only)", wishId, `<div class="loading">Loading ${esc(wishId)}…</div>`);
  try {
    const detail = await getJson(`/api/wishes/${encodeURIComponent(wishId)}`);
    const sw = sysmlWishById(wishId);
    const comps = new Map((state.sysml?.components || []).map((c) => [c.name, c]));
    const vers = new Map((state.sysml?.verifications || []).map((v) => [v.name, v]));

    // 1. Stage & Gate Progression
    const stages = detail.stages || [];
    const stageHtml = stages
      .map((st) => {
        const isCurrent = st.stage_id === detail.current_stage && detail.status !== "delivered";
        const isDone = st.status === "completed";
        const gates = (st.checkpoints || [])
          .map((cp) => {
            const outcome = cp.latest_assessment?.outcome || "unevaluated";
            const kindCls = cp.kind === "syntactic" ? "badge--syntactic" : "badge--semantic";
            const evLinks = (cp.latest_assessment?.evidence_uris || [])
              .map(
                (uri) =>
                  `<button class="link-btn" type="button" data-wish-id="${esc(wishId)}" data-open-material="${esc(uri)}">${esc(uri)}</button>`,
              )
              .join(", ");
            return `
              <div style="margin-top:6px;padding-top:6px;border-top:1px solid var(--border)">
                <div style="display:flex;gap:5px;flex-wrap:wrap;align-items:center">
                  <code style="font-weight:600">${esc(cp.checkpoint_id)}</code>
                  ${badge(cp.kind, kindCls)}
                  ${badge(outcome, statusClass(outcome))}
                </div>
                ${cp.latest_assessment?.rationale ? `<div style="font-size:11.5px;color:var(--muted);margin-top:3px">${esc(cp.latest_assessment.rationale)}</div>` : ""}
                ${evLinks ? `<div style="font-size:11px;margin-top:3px">Evidence: ${evLinks}</div>` : ""}
              </div>`;
          })
          .join("");
        return `
          <div class="stage-box ${isCurrent ? "is-current" : ""} ${isDone ? "is-done" : ""}">
            <div class="stage-box__name">${esc(st.stage_id)} ${badge(st.status || "pending", statusClass(st.status))}</div>
            <div style="font-size:11px;color:var(--muted)">rev ${st.artifact_revision ?? 0}</div>
            ${gates}
          </div>`;
      })
      .join("");

    // 2. Vertical SysML Trace Slice
    const derives = sw?.derives || [];
    const sliceHtml = derives.length
      ? derives
          .map((item) => {
            const req = reqByName(item);
            if (req) {
              const sats = req.satisfied_by || [];
              const verList = req.verified_by || [];
              const cbs = sats.flatMap((s) => comps.get(s.split("::").pop().split(".").pop())?.code_bindings || []);
              const tbs = verList.flatMap((v) => vers.get(v.split("::").pop().split(".").pop())?.test_bindings || []);
              return `
                <div class="trace-item">
                  <div class="trace-chain">
                    ${badge(req.name, "badge--syntactic")}
                    <span class="arrow">→</span>
                    ${sats.length ? sats.map((s) => `<code>${esc(s)}</code>`).join(", ") : badge("unsatisfied", "badge--blocked")}
                    <span class="arrow">→</span>
                    ${verList.length ? verList.map((v) => `<code>${esc(v)}</code>`).join(", ") : badge("unverified", "badge--pending")}
                  </div>
                  <div style="font-size:12px;color:var(--muted)"><strong>Rationale:</strong> ${esc(req.rationale || "—")}</div>
                  ${req.acceptance_criterion ? `<div style="font-size:12px;color:var(--muted)"><strong>Acceptance:</strong> ${esc(req.acceptance_criterion)}</div>` : ""}
                  <div class="trace-chain" style="font-size:11.5px;color:var(--muted)">
                    <span>@CodeBinding: ${cbs.length ? cbs.map((b) => `<code>${esc(b.path)}</code> (${esc(b.status)})`).join(", ") : "pending"}</span>
                    <span>·</span>
                    <span>@TestBinding: ${tbs.length ? tbs.map((b) => `<code>${esc(b.path)}</code> [${esc(b.level)}]`).join(", ") : "planned"}</span>
                    ${req.doc_section ? `<span>·</span><span>@DocSection: <code>${esc(req.doc_section.document)}#${esc(req.doc_section.section)}</code></span>` : ""}
                  </div>
                </div>`;
            }
            const dt = targetBySymbol(item);
            if (dt) {
              return `
                <div class="trace-item">
                  <div class="trace-chain">
                    ${badge(dt.target_id, "badge--semantic")}
                    <strong>${esc(dt.summary)}</strong>
                  </div>
                  <div style="font-size:12px;color:var(--muted)"><strong>Observability:</strong> ${esc(dt.observability_method)}</div>
                </div>`;
            }
            return `<div class="trace-item"><code class="mono">${esc(item)}</code></div>`;
          })
          .join("")
      : `<div class="empty" style="padding:14px">No SysML dependency links parsed from <code>mbse/wishes/${esc(wishId)}.sysml</code>.</div>`;

    // 3. Audit Timeline
    const events = detail.events || [];
    const timelineHtml = events.length
      ? `<div class="table-wrap"><table><thead><tr><th>Kind</th><th>Stage</th><th>Summary</th><th>Time</th></tr></thead><tbody>${events
          .slice()
          .reverse()
          .slice(0, 20)
          .map(
            (ev) =>
              `<tr><td>${badge(ev.kind || "event")}</td><td class="mono">${esc(ev.stage_id || "—")}</td><td>${esc(ev.summary || ev.description || "—")}</td><td class="mono">${esc(ev.timestamp || ev.at || "—")}</td></tr>`,
          )
          .join("")}</tbody></table></div>`
      : `<div class="section__sub">No recorded events yet.</div>`;

    const wishAudits = (state.authAudit?.entries || []).filter((e) => e.target === wishId);
    const signedAuditHtml = wishAudits.length
      ? `<div class="table-wrap"><table><thead><tr><th>Seq</th><th>Action</th><th>Signed By</th><th>Key ID</th><th>Outcome</th><th>Signed At</th></tr></thead><tbody>${wishAudits
          .map(
            (e) =>
              `<tr><td class="mono">#${esc(e.seq)}</td><td>${badge(e.action, "badge--syntactic")}</td><td>@${esc(e.actor_handle)} ${badge(e.role)}</td><td class="mono" style="font-size:11.5px">${esc(e.envelope?.key_id || "—")}</td><td>${badge(e.outcome, statusClass(e.outcome === "accepted" ? "passed" : e.outcome))}</td><td class="mono">${esc(e.envelope?.signed_at || "—")}</td></tr>`,
          )
          .join("")}</tbody></table></div>`
      : "";

    const traceGraph = buildWishTraceGraph(wishId, detail, { showPlanned: state.drawerShowPlanned });
    const traceGraphHtml = `
      <div>
        <div style="display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-bottom:8px">
          <div>
            <h3 style="margin:0;font-size:14px">State &amp; Trace Flow Graph</h3>
            <div class="section__sub">Solid = actually reached · Dashed = planned SysML blueprint (not yet passed/implemented)</div>
          </div>
          <label class="trace-toggle">
            <input type="checkbox" id="drawer-show-planned" ${state.drawerShowPlanned ? "checked" : ""} />
            Overlay Planned SysML Blueprint
          </label>
        </div>
        <div class="trace-panel">
          <div class="trace-canvas-wrap trace-canvas-wrap--mini" id="drawer-trace-canvas">
            ${renderTraceSvg(traceGraph, `drawer-${wishId}`)}
          </div>
          <div class="trace-inspector" id="drawer-trace-inspector"></div>
        </div>
      </div>`;

    const bodyHtml = `
      <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center">
        ${badge(detail.status, statusClass(detail.status))}
        ${badge(detail.flow_id)}
        ${badge(`stage: ${detail.current_stage || "—"}`)}
        ${badge(`rev ${detail.head_revision ?? 0}`)}
        ${sw ? `<button class="btn btn--ghost btn--sm mono" type="button" data-open-sysml="${esc(sw.file)}">View ${esc(sw.file)}</button>` : ""}
      </div>
      ${sw?.doc ? `<div style="font-size:13px;color:var(--muted)">${esc(sw.doc)}</div>` : ""}

      ${traceGraphHtml}

      <div>
        <h3 style="margin:0 0 8px;font-size:14px">Stage &amp; Gate Compliance</h3>
        <div class="stage-row">${stageHtml}</div>
      </div>

      <div>
        <h3 style="margin:0 0 8px;font-size:14px">SysML Vertical Trace Slice (${derives.length})</h3>
        <div style="display:flex;flex-direction:column;gap:8px">${sliceHtml}</div>
      </div>

      ${
        signedAuditHtml
          ? `<div><h3 style="margin:0 0 8px;font-size:14px">Signed Write Audit (${wishAudits.length})</h3>${signedAuditHtml}</div>`
          : ""
      }

      <div>
        <h3 style="margin:0 0 8px;font-size:14px">Revision &amp; Assessment History</h3>
        ${timelineHtml}
      </div>
    `;
    showDrawer(`Wish State & Trace · ${detail.flow_id}`, wishId, bodyHtml);

    const mountDrawerGraph = () => {
      const dCanvas = document.getElementById("drawer-trace-canvas");
      const dInsp = document.getElementById("drawer-trace-inspector");
      if (!dCanvas) return;
      const g = buildWishTraceGraph(wishId, detail, { showPlanned: state.drawerShowPlanned });
      dCanvas.innerHTML = renderTraceSvg(g, `drawer-${wishId}`);
      bindTraceSvg(dCanvas, g, dInsp);
    };
    mountDrawerGraph();
    const toggle = document.getElementById("drawer-show-planned");
    if (toggle) {
      toggle.addEventListener("change", (e) => {
        state.drawerShowPlanned = e.target.checked;
        mountDrawerGraph();
      });
    }
  } catch (err) {
    showDrawer("Wish SysML Trace", wishId, `<div class="error-box">${esc(err.message)}</div>`);
  }
}

async function handleRoute() {
  const { tab, param } = parseRoute();
  state.tab = tab;
  render();
  if (param) openWishDrawer(param);
}

async function boot() {
  document.getElementById("drawer-close").addEventListener("click", closeDrawer);
  document.getElementById("drawer-backdrop").addEventListener("click", closeDrawer);
  document.getElementById("refresh-btn").addEventListener("click", async () => {
    await fetchAll();
    render();
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") closeDrawer();
    if (e.key === "r" && !e.metaKey && !e.ctrlKey && !["INPUT", "TEXTAREA"].includes(document.activeElement?.tagName)) {
      fetchAll().then(render).catch(() => {});
    }
  });
  window.addEventListener("hashchange", handleRoute);

  try {
    await fetchAll();
    await handleRoute();
  } catch (err) {
    document.getElementById("view").innerHTML = `<div class="error-box">Failed to connect to xdesign web server: ${esc(err.message)}</div>`;
  }

  setInterval(async () => {
    if (document.hidden) return;
    if (["INPUT", "TEXTAREA"].includes(document.activeElement?.tagName)) return;
    try {
      await fetchAll();
      render();
    } catch {
      /* ignore transient poll failures */
    }
  }, POLL_MS);
}

boot();
