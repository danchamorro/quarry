import {
  SHIPMENTS_COLUMNS,
  SHIPMENTS_ROWS,
  EVENTS_COLUMNS,
  EVENTS_ROWS,
} from "../data/shipments.js";
import { createQuarryGrid, renderPrettyJsonInto } from "./grid.js";
import { compileQuery } from "./query-parser.js";

const IS_MAC = /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || "");
const MOD_LABEL = IS_MAC ? "⌘" : "Ctrl+";

function shellSingleQuoteEscape(str) {
  return str.replace(/'/g, "'\\''");
}

// =========================================================================
// Hero Interactive Window Replica
// =========================================================================
export function initHeroReplica(root, { reducedMotion = false } = {}) {
  if (!root) return;

  const gridEl = root.querySelector("[data-hero-grid]");
  const tabs = root.querySelectorAll("[data-hero-tab]");
  const queryBtn = root.querySelector('[data-hero-action="query"]');
  const pinBtn = root.querySelector('[data-hero-action="pin"]');
  const tintBtn = root.querySelector('[data-hero-action="tint"]');
  const inspectBtn = root.querySelector('[data-hero-action="inspect"]');
  const queryStrip = root.querySelector("[data-hero-query-strip]");
  const queryInput = root.querySelector("[data-hero-query-input]");
  const queryErr = root.querySelector("[data-hero-query-error]");
  const drawer = root.querySelector("[data-hero-inspector]");
  const drawerCode = root.querySelector("[data-hero-inspector-code]");
  const drawerTitle = root.querySelector("[data-hero-inspector-title]");
  const drawerClose = root.querySelector("[data-hero-inspector-close]");
  const statusLeft = root.querySelector("[data-hero-status-left]");
  const hudStatus = root.querySelector("[data-hero-hud-status]");
  const hudDot = root.querySelector(".hud-ok-dot");

  let activeDataset = "shipments";
  let pinned = 1;
  let tinted = true;
  let inspectOpen = false;
  let queryOpen = false;

  const currentCols = () => (activeDataset === "shipments" ? SHIPMENTS_COLUMNS : EVENTS_COLUMNS);
  const currentRows = () => (activeDataset === "shipments" ? SHIPMENTS_ROWS : EVENTS_ROWS);

  // Accessibility: inert closed drawer so Close button cannot receive focus when hidden
  if (drawer) drawer.inert = true;

  function updateInspector({ row, col, rowIndex }) {
    if (!drawerCode) return;
    if (!row || !col) {
      drawerTitle.textContent = "No matching rows";
      drawerCode.textContent = "Clear or relax the query filter to inspect a cell.";
      return;
    }
    const val = String(row[col.key] ?? "");
    drawerTitle.textContent = `Row ${rowIndex + 1} · ${col.label}`;
    if (val.startsWith("{") || val.startsWith("[")) {
      renderPrettyJsonInto(drawerCode, val);
    } else {
      drawerCode.textContent = val;
    }
  }

  const grid = createQuarryGrid(gridEl, {
    columns: SHIPMENTS_COLUMNS,
    rows: SHIPMENTS_ROWS,
    maxVisibleRows: 9,
    pinnedCount: pinned,
    tinted,
    selectedRow: 0,
    selectedCol: 4,
    onSelect(sel) {
      updateInspector(sel);
    },
  });

  function syncStatus(shownCount) {
    const total = currentRows().length;
    const sizeLabel = activeDataset === "shipments" ? "24.1 KB" : "5.8 KB";
    const rowPart = shownCount === total ? `${total} rows` : `${shownCount} of ${total} rows`;
    statusLeft.textContent = `${rowPart} · ${sizeLabel} · 8/8 columns · UTF-8`;
  }

  function applyFilter() {
    const expr = queryInput ? queryInput.value : "";
    const colNames = currentCols().map((c) => c.key);
    const { predicate, error } = compileQuery(expr, colNames);
    if (error) {
      queryInput.classList.add("is-error");
      queryErr.textContent = error;
      queryErr.hidden = false;
      return;
    }
    queryInput.classList.remove("is-error");
    queryErr.hidden = true;
    const filtered = currentRows().filter(predicate);
    grid.setRows(filtered);
    syncStatus(filtered.length);
    const cols = currentCols();
    const selRowIdx = grid.state.selectedRow;
    const selColIdx = Math.max(0, Math.min(grid.state.selectedCol, cols.length - 1));
    updateInspector({
      row: filtered[selRowIdx] || null,
      col: cols[selColIdx] || null,
      rowIndex: selRowIdx,
    });
  }

  function toggleQuery(force) {
    queryOpen = typeof force === "boolean" ? force : !queryOpen;
    queryBtn.setAttribute("aria-pressed", String(queryOpen));
    queryStrip.hidden = !queryOpen;
    if (queryOpen) {
      queryInput.focus();
    } else {
      queryInput.value = "";
      applyFilter();
    }
  }

  function toggleInspect(force) {
    inspectOpen = typeof force === "boolean" ? force : !inspectOpen;
    inspectBtn.setAttribute("aria-pressed", String(inspectOpen));
    drawer.classList.toggle("is-open", inspectOpen);
    drawer.setAttribute("aria-hidden", String(!inspectOpen));
    drawer.inert = !inspectOpen;
    if (inspectOpen) {
      const cols = currentCols();
      const jsonIdx = cols.findIndex((c) => c.type === "json");
      if (jsonIdx >= 0) {
        grid.selectCell(grid.state.selectedRow, jsonIdx, { scrollCol: true });
      }
    }
  }

  tabs.forEach((tab) => {
    tab.addEventListener("click", () => {
      activeDataset = tab.dataset.heroTab;
      tabs.forEach((t) => t.setAttribute("aria-selected", String(t === tab)));
      if (queryInput) queryInput.value = "";
      grid.setColumnsAndRows(currentCols(), currentRows());
      grid.setPinned(pinned);
      syncStatus(currentRows().length);
      updateInspector({
        row: currentRows()[0],
        col: currentCols()[currentCols().length - 1],
        rowIndex: 0,
      });
    });
  });

  queryBtn.addEventListener("click", () => toggleQuery());
  pinBtn.addEventListener("click", () => {
    pinned = pinned === 0 ? 2 : 0;
    pinBtn.setAttribute("aria-pressed", String(pinned > 0));
    pinBtn.textContent = pinned > 0 ? `Pin (${pinned})` : "Pin";
    grid.setPinned(pinned);
  });
  tintBtn.addEventListener("click", () => {
    tinted = !tinted;
    tintBtn.setAttribute("aria-pressed", String(tinted));
    tintBtn.textContent = tinted ? "Tint: On" : "Tint: Off";
    grid.setTinted(tinted);
  });
  inspectBtn.addEventListener("click", () => toggleInspect());
  drawerClose.addEventListener("click", () => toggleInspect(false));
  queryInput.addEventListener("input", applyFilter);

  // Scoped keyboard shortcuts ONLY while focus is inside the hero replica.
  root.addEventListener("keydown", (event) => {
    const inInput = event.target.matches("input, textarea");
    if (event.key === "/" && !inInput && !event.metaKey && !event.ctrlKey) {
      event.preventDefault();
      toggleQuery(true);
    } else if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "i") {
      event.preventDefault();
      toggleInspect();
    } else if (event.key === "Escape") {
      if (inspectOpen) toggleInspect(false);
      else if (queryOpen) toggleQuery(false);
    }
  });

  syncStatus(SHIPMENTS_ROWS.length);
  updateInspector({ row: SHIPMENTS_ROWS[0], col: SHIPMENTS_COLUMNS[7], rowIndex: 0 });

  // Authored beat after tilt-in: status goes "Indexing…" -> "Indexed" over exact 311 ms benchmark duration
  if (!reducedMotion && hudStatus) {
    hudStatus.textContent = "Indexing… · 14.2 MiB · 2 tabs";
    setTimeout(() => {
      hudStatus.textContent = "Indexed · 14.2 MiB · 2 tabs";
      if (hudDot) {
        hudDot.classList.add("is-pulsing");
      }
    }, 1050 + 311);
  }
}

// =========================================================================
// D1. Query Bar Diorama
// =========================================================================
export function initQueryDiorama(root, { reducedMotion = false } = {}) {
  if (!root) return null;

  const input = root.querySelector("[data-d1-input]");
  const clearBtn = root.querySelector("[data-d1-clear]");
  const errorEl = root.querySelector("[data-d1-error]");
  const countEl = root.querySelector("[data-d1-count]");
  const cliEl = root.querySelector("[data-d1-cli]");
  const gridEl = root.querySelector("[data-d1-grid]");
  const presets = root.querySelectorAll("[data-d1-preset]");

  const colNames = SHIPMENTS_COLUMNS.map((c) => c.key);
  const grid = createQuarryGrid(gridEl, {
    columns: SHIPMENTS_COLUMNS,
    rows: SHIPMENTS_ROWS,
    maxVisibleRows: 8,
    pinnedCount: 1,
    tinted: true,
    selectedRow: 0,
    selectedCol: 2,
  });

  let typingTimer = null;
  let userTookOver = false;
  let hasTypedOnce = false;
  let lastCount = SHIPMENTS_ROWS.length;

  function stopTyping() {
    userTookOver = true;
    if (typingTimer !== null) {
      clearTimeout(typingTimer);
      typingTimer = null;
    }
  }

  function flashCount() {
    if (!countEl || reducedMotion) return;
    countEl.classList.remove("is-flashing");
    void countEl.offsetWidth;
    countEl.classList.add("is-flashing");
  }

  function evaluate(expr, { quietInvalid = false } = {}) {
    const { predicate, error } = compileQuery(expr, colNames);
    const trimmed = expr.trim();
    if (!quietInvalid || !error) {
      const escaped = shellSingleQuoteEscape(trimmed);
      cliEl.textContent = trimmed
        ? `quarry filter shipments.csv --header first-row --where '${escaped}'`
        : `quarry open shipments.csv --rows 100`;
    }

    if (error) {
      if (quietInvalid) return false;
      input.classList.add("is-error");
      errorEl.textContent = error;
      errorEl.hidden = false;
      return false;
    }
    input.classList.remove("is-error");
    errorEl.hidden = true;
    const matches = SHIPMENTS_ROWS.filter(predicate);
    grid.setRows(matches);
    countEl.textContent = `Showing ${matches.length} of ${SHIPMENTS_ROWS.length} rows`;
    if (matches.length !== lastCount) {
      lastCount = matches.length;
      flashCount();
    }
    return true;
  }

  input.addEventListener("focus", stopTyping);
  input.addEventListener("input", () => {
    stopTyping();
    evaluate(input.value);
  });

  clearBtn.addEventListener("click", () => {
    stopTyping();
    input.value = "";
    presets.forEach((p) => p.setAttribute("aria-pressed", "false"));
    evaluate("");
    input.focus();
  });

  presets.forEach((chip) => {
    chip.addEventListener("click", () => {
      stopTyping();
      input.value = chip.dataset.d1Preset;
      presets.forEach((p) => p.setAttribute("aria-pressed", String(p === chip)));
      evaluate(input.value);
    });
  });

  evaluate(presets[0]?.dataset.d1Preset || "");
  if (reducedMotion && presets[0]) {
    input.value = presets[0].dataset.d1Preset;
    evaluate(input.value);
  }

  return {
    startTypingDemo() {
      if (reducedMotion || userTookOver || hasTypedOnce) return;
      hasTypedOnce = true;
      const target = presets[0]?.dataset.d1Preset || 'region == "Europe" AND total_usd >= 10000';
      input.value = "";
      evaluate("");
      let idx = 0;
      const step = () => {
        if (userTookOver) return;
        idx += 1;
        const partial = target.slice(0, idx);
        input.value = partial;
        if (idx === target.length) {
          evaluate(partial);
          typingTimer = null;
          return;
        }
        // Quietly evaluate every valid prefix so rows & count narrow live without flashing syntax errors
        evaluate(partial, { quietInvalid: true });
        typingTimer = setTimeout(step, 38);
      };
      typingTimer = setTimeout(step, 180);
    },
  };
}

// =========================================================================
// D2. Pinned Columns + Semantic Value Tinting
// =========================================================================
export function initPinTintDiorama(root) {
  if (!root) return;

  const gridEl = root.querySelector("[data-d2-grid]");
  const decBtn = root.querySelector("[data-d2-pin-dec]");
  const incBtn = root.querySelector("[data-d2-pin-inc]");
  const pinCountEl = root.querySelector("[data-d2-pin-count]");
  const tintBtn = root.querySelector("[data-d2-tint]");
  const chips = root.querySelectorAll("[data-d2-legend]");

  let pinned = 2;
  let tinted = true;

  function renderPinReadout(effective) {
    pinCountEl.textContent = effective < pinned ? `${effective} (max for width)` : String(effective);
    decBtn.disabled = pinned <= 0;
    incBtn.disabled = pinned >= 8 || effective < pinned;
  }

  const grid = createQuarryGrid(gridEl, {
    columns: SHIPMENTS_COLUMNS,
    rows: SHIPMENTS_ROWS.slice(0, 14),
    maxVisibleRows: 10,
    pinnedCount: pinned,
    tinted,
    selectedRow: 0,
    selectedCol: 4,
    onPinChange({ effective }) {
      renderPinReadout(effective);
    },
  });

  function syncPin() {
    grid.setPinned(pinned);
    renderPinReadout(grid.getEffectivePinnedCount());
  }

  decBtn.addEventListener("click", () => {
    pinned = Math.max(0, pinned - 1);
    syncPin();
  });

  incBtn.addEventListener("click", () => {
    pinned = Math.min(8, pinned + 1);
    syncPin();
  });

  tintBtn.addEventListener("click", () => {
    tinted = !tinted;
    tintBtn.setAttribute("aria-pressed", String(tinted));
    tintBtn.textContent = tinted ? "Tint: On" : "Tint: Off";
    grid.setTinted(tinted);
  });

  chips.forEach((chip) => {
    const sem = chip.dataset.d2Legend;
    const enter = () => {
      if (!tinted) return;
      grid.setDimExcept(sem);
    };
    const leave = () => grid.setDimExcept(null);
    chip.addEventListener("mouseenter", enter);
    chip.addEventListener("mouseleave", leave);
    chip.addEventListener("focus", enter);
    chip.addEventListener("blur", leave);
  });

  syncPin();
}

// =========================================================================
// D3. Cell Inspector, Pretty JSON
// =========================================================================
export function initInspectorDiorama(root) {
  if (!root) return;

  const listEl = root.querySelector("[data-d3-rows]");
  const drawerEl = root.querySelector("[data-d3-drawer]");
  const codeEl = root.querySelector("[data-d3-code]");
  const metaEl = root.querySelector("[data-d3-meta]");

  const sampleRows = SHIPMENTS_ROWS.slice(0, 6);
  let selectedIdx = 0;

  function selectRow(idx) {
    selectedIdx = Math.max(0, Math.min(sampleRows.length - 1, idx));
    const row = sampleRows[selectedIdx];
    listEl.querySelectorAll(".d3-row-btn").forEach((btn, i) => {
      btn.setAttribute("aria-selected", String(i === selectedIdx));
    });
    metaEl.textContent = `Row ${selectedIdx + 1} · col 8 (payload) · ${row.payload.length} bytes`;
    drawerEl.classList.remove("is-open");
    void drawerEl.offsetWidth;
    renderPrettyJsonInto(codeEl, row.payload);
    drawerEl.classList.add("is-open");
  }

  sampleRows.forEach((row, idx) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "d3-row-btn";
    btn.setAttribute("role", "option");
    btn.setAttribute("aria-selected", String(idx === 0));
    btn.innerHTML = `<span class="d3-row-num">${idx + 1}</span><span class="d3-row-id">${row.id}</span><span class="d3-row-payload"></span>`;
    btn.querySelector(".d3-row-payload").textContent = row.payload;
    btn.addEventListener("click", () => selectRow(idx));
    listEl.appendChild(btn);
  });

  listEl.addEventListener("keydown", (event) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      selectRow(selectedIdx + 1);
      listEl.children[selectedIdx]?.focus();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      selectRow(selectedIdx - 1);
      listEl.children[selectedIdx]?.focus();
    }
  });

  selectRow(0);
}

// =========================================================================
// D4. Command Palette Diorama (Platform-aware keycaps + physical keydown press)
// =========================================================================
export function initPaletteDiorama(root) {
  if (!root) return;

  const keyTrigger = root.querySelector("[data-d4-trigger]");
  const modKeycapText = root.querySelector("[data-d4-mod-glyph]");
  const dialog = root.querySelector("[data-d4-dialog]");
  const input = root.querySelector("[data-d4-input]");
  const listEl = root.querySelector("[data-d4-list]");
  const feedbackEl = root.querySelector("[data-d4-feedback]");
  const gridEl = root.querySelector("[data-d4-grid]");
  const miniInspector = root.querySelector("[data-d4-mini-inspector]");
  const miniInspectorCode = root.querySelector("[data-d4-mini-inspector-code]");

  if (modKeycapText) {
    modKeycapText.textContent = IS_MAC ? "⌘" : "Ctrl";
    if (!IS_MAC) modKeycapText.setAttribute("font-size", "17");
  }

  let tinted = true;
  let wrapped = false;
  let inspectorOpen = false;

  const grid = createQuarryGrid(gridEl, {
    columns: SHIPMENTS_COLUMNS.slice(0, 6),
    rows: SHIPMENTS_ROWS.slice(0, 10),
    maxVisibleRows: 9,
    pinnedCount: 1,
    tinted,
    wrap: wrapped,
    selectedRow: 0,
    selectedCol: 2,
  });

  const COMMANDS = [
    {
      name: "Toggle Semantic Value Tinting",
      shortcut: "Tint",
      runnable: true,
      run() {
        tinted = !tinted;
        grid.setTinted(tinted);
        return `Semantic Value Tinting: ${tinted ? "On" : "Off"}`;
      },
    },
    {
      name: "Toggle Word Wrap",
      shortcut: "Wrap",
      runnable: true,
      run() {
        wrapped = !wrapped;
        grid.setWrap(wrapped);
        return `Word Wrap: ${wrapped ? "On (2 lines)" : "Off"}`;
      },
    },
    {
      name: "Toggle Cell Inspector",
      shortcut: `${MOD_LABEL}I`,
      runnable: true,
      run() {
        inspectorOpen = !inspectorOpen;
        miniInspector.hidden = !inspectorOpen;
        if (inspectorOpen) {
          renderPrettyJsonInto(miniInspectorCode, SHIPMENTS_ROWS[grid.state.selectedRow].payload);
        }
        return `Cell Inspector: ${inspectorOpen ? "Open" : "Closed"}`;
      },
    },
    { name: "Toggle Vim Motions", shortcut: "Vim", runnable: false },
    { name: "Toggle Live Watch", shortcut: IS_MAC ? "⌘⇧L" : "Ctrl+Shift+L", runnable: false },
    { name: "Pause / Resume Indexing", shortcut: "Index", runnable: false },
    { name: "Export Filtered Rows…", shortcut: IS_MAC ? "⌘⇧E" : "Ctrl+Shift+E", runnable: false },
    { name: "Split File…", shortcut: "File", runnable: false },
    { name: "Theme: Custom Themes…", shortcut: "Theme", runnable: false },
  ];

  let activeIdx = 0;

  function pulseKeycaps() {
    keyTrigger.classList.add("is-pressed");
    setTimeout(() => keyTrigger.classList.remove("is-pressed"), 140);
  }

  function getFiltered(query) {
    const q = query.trim();
    if (q.startsWith("#")) {
      const colQuery = q.slice(1).toLowerCase();
      return SHIPMENTS_COLUMNS.slice(0, 6)
        .filter((c) => !colQuery || c.label.toLowerCase().includes(colQuery))
        .map((c) => ({
          name: `Jump to column #${c.label}`,
          shortcut: "Column",
          runnable: true,
          run() {
            const jumped = grid.jumpToColumn(c.label);
            return jumped ? `Jumped to column "${jumped}"` : "Column not found";
          },
        }));
    }
    const lower = q.toLowerCase();
    return COMMANDS.filter((c) => !lower || c.name.toLowerCase().includes(lower));
  }

  function findRunnableIndex(items, start, delta) {
    if (items.length === 0) return -1;
    for (let step = 0; step < items.length; step += 1) {
      const idx = ((start + step * delta) % items.length + items.length) % items.length;
      if (items[idx].runnable) return idx;
    }
    return -1;
  }

  function closePalette() {
    if (dialog.open) dialog.close();
    input.setAttribute("aria-expanded", "false");
    input.removeAttribute("aria-activedescendant");
    keyTrigger.classList.remove("is-pressed");
    keyTrigger.focus();
  }

  function renderList() {
    const items = getFiltered(input.value);
    if (activeIdx < 0 || activeIdx >= items.length || !items[activeIdx]?.runnable) {
      activeIdx = findRunnableIndex(items, 0, 1);
    }
    listEl.textContent = "";

    if (items.length === 0) {
      input.removeAttribute("aria-activedescendant");
      const empty = document.createElement("div");
      empty.className = "palette-empty";
      empty.textContent = "No matching commands. Try #total or tint.";
      listEl.appendChild(empty);
      return;
    }

    items.forEach((cmd, idx) => {
      const btn = document.createElement("button");
      const optId = `d4-palette-opt-${idx}`;
      btn.id = optId;
      btn.type = "button";
      btn.className = "palette-item";
      btn.setAttribute("role", "option");
      if (!cmd.runnable) btn.classList.add("is-desktop-only");
      btn.setAttribute("aria-selected", String(idx === activeIdx));
      btn.disabled = !cmd.runnable;
      btn.innerHTML = `<span class="palette-item-name"></span><span class="palette-item-meta"></span>`;
      btn.querySelector(".palette-item-name").textContent = cmd.name;
      btn.querySelector(".palette-item-meta").textContent = cmd.runnable ? cmd.shortcut : "Desktop only";
      if (cmd.runnable) {
        btn.addEventListener("click", () => {
          const msg = cmd.run();
          feedbackEl.textContent = msg;
          closePalette();
        });
      }
      listEl.appendChild(btn);
    });

    if (dialog.open && activeIdx >= 0) {
      input.setAttribute("aria-activedescendant", `d4-palette-opt-${activeIdx}`);
    } else {
      input.removeAttribute("aria-activedescendant");
    }
  }

  function openPalette() {
    pulseKeycaps();
    input.value = "";
    activeIdx = 0;
    if (!dialog.open) dialog.show();
    input.setAttribute("aria-expanded", "true");
    renderList();
    input.focus();
  }

  keyTrigger.addEventListener("click", () => {
    if (dialog.open) closePalette();
    else openPalette();
  });

  input.addEventListener("input", () => {
    activeIdx = 0;
    renderList();
  });

  input.addEventListener("keydown", (event) => {
    const items = getFiltered(input.value);
    if (event.key === "Escape") {
      event.preventDefault();
      closePalette();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      if (items.length > 0) {
        const nextStart = activeIdx >= 0 ? activeIdx + 1 : 0;
        activeIdx = findRunnableIndex(items, nextStart, 1);
      }
      renderList();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      if (items.length > 0) {
        const prevStart = activeIdx >= 0 ? activeIdx - 1 : items.length - 1;
        activeIdx = findRunnableIndex(items, prevStart, -1);
      }
      renderList();
    } else if (event.key === "Enter") {
      event.preventDefault();
      const target = items[activeIdx];
      if (target && target.runnable) {
        feedbackEl.textContent = target.run();
        closePalette();
      }
    }
  });

  // Scoped Cmd/Ctrl+K inside the D4 section with physical keycap press animation
  root.addEventListener("keydown", (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
      event.preventDefault();
      openPalette();
    }
  });

  renderList();
}

// =========================================================================
// D5. Omarchy Theme Sync (Verified Tokyo Night from theme.rs + Quarry Dark)
// =========================================================================
// Chrome, zebra, and selection follow exact theme.rs:2466+ color-mix ratios in styles.css.
const OMARCHY_THEMES = {
  "tokyo-night": {
    label: "Tokyo Night (verified)",
    file: "tokyo-night/colors.toml",
    canvas: "#1a1b26",
    text: "#c0caf5",
    muted: "#a9b1d6",
    accent: "#7aa2f7",
    line: "#292e42",
    num: "#7aa2f7",
    bool: "#9ece6a",
    time: "#bb9af7",
  },
  "quarry-dark": {
    label: "Quarry Dark",
    file: "built-in Dark",
    canvas: "#131417",
    text: "#ecebe7",
    muted: "#a8a6a0",
    accent: "#e9c46a",
    line: "#25272c",
    num: "#86bcf0",
    bool: "#72ceb8",
    time: "#c2a6f0",
  },
};

export function initThemeSyncDiorama(root, { reducedMotion = false } = {}) {
  if (!root) return;

  const preview = root.querySelector("[data-d5-preview]");
  const labelEl = root.querySelector("[data-d5-theme-label]");
  const swatches = root.querySelectorAll("[data-d5-swatch]");
  const video = root.querySelector("[data-d5-video]");
  const videoToggle = root.querySelector("[data-d5-video-toggle]");

  function applyTheme(key) {
    const t = OMARCHY_THEMES[key] || OMARCHY_THEMES["tokyo-night"];
    preview.style.setProperty("--ot-canvas", t.canvas);
    preview.style.setProperty("--ot-text", t.text);
    preview.style.setProperty("--ot-muted", t.muted);
    preview.style.setProperty("--ot-accent", t.accent);
    preview.style.setProperty("--ot-line", t.line);
    preview.style.setProperty("--ot-num", t.num);
    preview.style.setProperty("--ot-bool", t.bool);
    preview.style.setProperty("--ot-time", t.time);
    labelEl.textContent = `${t.label} · ${t.file}`;
    swatches.forEach((btn) => btn.setAttribute("aria-pressed", String(btn.dataset.d5Swatch === key)));
  }

  swatches.forEach((btn) => {
    btn.addEventListener("click", () => applyTheme(btn.dataset.d5Swatch));
  });

  if (video && videoToggle) {
    if (reducedMotion) {
      videoToggle.textContent = "Play video";
    }
    videoToggle.addEventListener("click", () => {
      if (video.paused) {
        video.play().catch(() => {});
        videoToggle.textContent = "Pause video";
      } else {
        video.pause();
        videoToggle.textContent = "Play video";
      }
    });
  }

  applyTheme("tokyo-night");
}

// =========================================================================
// D6. Open Section, the 20 TiB Ruler (Exact byte offsets + Speculative -> Verify Boundary)
// =========================================================================
export function initSectionRuler(root) {
  if (!root) return;

  const track = root.querySelector("[data-d6-track]");
  const band = root.querySelector("[data-d6-band]");
  const fromHandle = root.querySelector('[data-d6-handle="from"]');
  const toHandle = root.querySelector('[data-d6-handle="to"]');
  const badgeEl = root.querySelector("[data-d6-badge]");
  const verifyBtn = root.querySelector("[data-d6-verify]");
  const smallPresetBtn = root.querySelector("[data-d6-small]");
  const fromReadout = root.querySelector("[data-d6-from]");
  const toReadout = root.querySelector("[data-d6-to]");
  const sizeReadout = root.querySelector("[data-d6-size]");
  const exactBytesEl = root.querySelector("[data-d6-bytes]");

  const MAX_TIB = 20;
  const TIB_BYTES = 1099511627776; // 2^40
  const SYNC_SCAN_LIMIT_BYTES = 16 * 1024 * 1024; // 16 MiB synchronous checkpoint scan limit
  const SMALL_PRESET_BYTES = 12 * 1024 * 1024; // 12 MiB slice from byte 0 (within 16 MiB sync scan cap)
  let fromPct = 18;
  let toPct = 34;
  let exactRangeBytes = null; // When set (e.g. small <=16 MiB preset), overrides coarse slider percentages
  let startSnapBackBytes = 214;
  let endSnapFwdBytes = 96;
  let verified = false;
  let verifying = false;
  let verifyTimer = null;

  function formatSize(bytes) {
    if (bytes === 0) return "0 B";
    if (bytes >= TIB_BYTES) return `${(bytes / TIB_BYTES).toFixed(2)} TiB`;
    const gib = bytes / 1024 ** 3;
    if (gib >= 1) return `${gib.toFixed(1)} GiB`;
    return `${Math.round(bytes / 1024 ** 2)} MiB`;
  }

  function render() {
    band.style.left = `${fromPct}%`;
    band.style.width = `${Math.max(2, toPct - fromPct)}%`;
    fromHandle.style.left = `${fromPct}%`;
    toHandle.style.left = `${toPct}%`;

    const maxBytes = MAX_TIB * TIB_BYTES;
    const rawFromBytes = exactRangeBytes ? exactRangeBytes.from : Math.round((fromPct / 100) * maxBytes);
    // Per USER_GUIDE.md: Open Section snaps boundaries OUTWARD (start backward to prev LF, end forward to next LF)
    const snappedFromBytes = Math.max(0, rawFromBytes - startSnapBackBytes);
    const rawToBytes = exactRangeBytes ? exactRangeBytes.to : Math.round((toPct / 100) * maxBytes);
    const snappedToBytes = Math.min(maxBytes, Math.max(snappedFromBytes + 1024, rawToBytes + endSnapFwdBytes));
    const spanBytes = Math.max(0, snappedToBytes - snappedFromBytes);

    const fromText = formatSize(snappedFromBytes);
    const toText = formatSize(snappedToBytes);

    fromHandle.setAttribute("aria-valuenow", String(Math.round(fromPct)));
    toHandle.setAttribute("aria-valuenow", String(Math.round(toPct)));
    fromHandle.setAttribute("aria-valuetext", fromText);
    toHandle.setAttribute("aria-valuetext", toText);

    fromReadout.textContent = fromText;
    toReadout.textContent = toText;
    sizeReadout.textContent = formatSize(spanBytes);

    // Per USER_GUIDE.md: starting at byte 0 only auto-verifies when the end offset is within the 16 MiB
    // synchronous scan limit (without a parent index); multi-TiB ranges stay Speculative until Verify Boundary runs.
    const autoVerified = snappedFromBytes === 0 && snappedToBytes <= SYNC_SCAN_LIMIT_BYTES;
    const isVerifiedNow = autoVerified || verified;

    if (smallPresetBtn) {
      smallPresetBtn.setAttribute("aria-pressed", String(Boolean(exactRangeBytes)));
    }

    if (exactBytesEl) {
      const byteStr = snappedFromBytes.toLocaleString("en-US");
      if (snappedFromBytes === 0) {
        exactBytesEl.textContent = autoVerified
          ? `Start offset: 0 B · End ${snappedToBytes.toLocaleString("en-US")} B (<= 16 MiB sync scan — auto-verified)`
          : isVerifiedNow
            ? `Start offset: 0 B · End snapped +${endSnapFwdBytes} B → next LF (verified through end)`
            : `Start offset: 0 B · End exceeds 16 MiB sync scan cap — run Verify Boundary`;
      } else {
        exactBytesEl.textContent = `Start offset: ${byteStr} B (-${startSnapBackBytes} B → prev LF; end +${endSnapFwdBytes} B → next LF)`;
      }
    }

    if (verifying) {
      badgeEl.textContent = "Verifying boundary (simulated)…";
      badgeEl.classList.add("is-speculative");
      badgeEl.classList.remove("is-verified");
      if (verifyBtn) verifyBtn.hidden = true;
    } else if (isVerifiedNow) {
      badgeEl.textContent = "Verified · CoW splice-save ready";
      badgeEl.classList.remove("is-speculative");
      badgeEl.classList.add("is-verified");
      if (verifyBtn) verifyBtn.hidden = true;
    } else {
      badgeEl.textContent = "Speculative · splice-save blocked";
      badgeEl.classList.add("is-speculative");
      badgeEl.classList.remove("is-verified");
      if (verifyBtn) verifyBtn.hidden = false;
    }
  }

  function onMoved() {
    clearTimeout(verifyTimer);
    exactRangeBytes = null;
    verifying = false;
    verified = false;
    // Realistic outward byte-level newline snap deltas (64..340 bytes)
    startSnapBackBytes = fromPct === 0 ? 0 : 64 + Math.round((fromPct * 7919) % 276);
    endSnapFwdBytes = toPct === 100 ? 0 : 48 + Math.round((toPct * 6271) % 220);
    render();
  }

  if (smallPresetBtn) {
    smallPresetBtn.addEventListener("click", () => {
      clearTimeout(verifyTimer);
      verifying = false;
      verified = false;
      if (exactRangeBytes) {
        exactRangeBytes = null;
        fromPct = 18;
        toPct = 34;
        startSnapBackBytes = 214;
        endSnapFwdBytes = 96;
      } else {
        fromPct = 0;
        toPct = 0.05;
        exactRangeBytes = { from: 0, to: SMALL_PRESET_BYTES };
        startSnapBackBytes = 0;
        endSnapFwdBytes = 64;
      }
      render();
    });
  }

  if (verifyBtn) {
    verifyBtn.addEventListener("click", () => {
      clearTimeout(verifyTimer);
      verifying = true;
      render();
      verifyTimer = setTimeout(() => {
        verifying = false;
        verified = true;
        render();
      }, 420);
    });
  }

  function moveHandle(which, rawPct) {
    const pct = Math.max(0, Math.min(100, rawPct));
    const prevFrom = fromPct;
    const prevTo = toPct;

    if (which === "from") {
      if (exactRangeBytes) {
        const nextFrom = Math.max(0, Math.min(98, pct));
        if (nextFrom === prevFrom) return;
        fromPct = nextFrom;
        toPct = Math.max(toPct, Math.min(100, fromPct + 2));
      } else {
        const nextFrom = Math.max(0, Math.min(pct, Math.max(0, toPct - 2)));
        if (nextFrom === prevFrom) return;
        fromPct = nextFrom;
      }
    } else {
      if (exactRangeBytes && pct <= prevTo) return;
      const nextTo = Math.max(Math.min(100, fromPct + 2), Math.min(100, pct));
      if (nextTo === prevTo) return;
      toPct = nextTo;
    }
    onMoved();
  }

  function startDrag(which, initialEvent) {
    const targetEl = which === "from" ? fromHandle : toHandle;
    initialEvent.preventDefault();
    targetEl.focus();

    const onPointerMove = (event) => {
      const rect = track.getBoundingClientRect();
      const raw = ((event.clientX - rect.left) / rect.width) * 100;
      moveHandle(which, raw);
    };

    const cleanup = () => {
      window.removeEventListener("pointermove", onPointerMove);
      window.removeEventListener("pointerup", cleanup);
      window.removeEventListener("pointercancel", cleanup);
    };

    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", cleanup);
    window.addEventListener("pointercancel", cleanup);
  }

  function pickHandleForPointer(clientX) {
    const fromRect = fromHandle.getBoundingClientRect();
    const toRect = toHandle.getBoundingClientRect();
    const fromCenter = fromRect.left + fromRect.width / 2;
    const toCenter = toRect.left + toRect.width / 2;
    // Prefer From on exact tie or when pointer is at/left of the midpoint between centers
    return Math.abs(clientX - fromCenter) <= Math.abs(clientX - toCenter) ? "from" : "to";
  }

  function bindHandle(el, which) {
    el.addEventListener("pointerdown", (event) => {
      startDrag(pickHandleForPointer(event.clientX), event);
    });

    el.addEventListener("keydown", (event) => {
      const step = event.shiftKey ? 5 : 0.5;
      if (event.key === "ArrowRight") {
        event.preventDefault();
        moveHandle(which, (which === "from" ? fromPct : toPct) + step);
      } else if (event.key === "ArrowLeft") {
        event.preventDefault();
        moveHandle(which, (which === "from" ? fromPct : toPct) - step);
      }
    });
  }

  bindHandle(fromHandle, "from");
  bindHandle(toHandle, "to");
  render();
}
