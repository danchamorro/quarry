// Shared lightweight Quarry grid renderer + raw-token Pretty JSON formatter.
// Used by Hero Replica, D1 Query Bar, D2 Pinned/Tint, D3 Cell Inspector, and D4 Command Palette.
// setTinted toggles only .qgrid--tinted so CSS color transitions animate smoothly;
// setPinned updates sticky offsets in place and slides a single overlay divider via transform.

const GUTTER_WIDTH = 44;
let nextGridInstanceId = 1;

const ISO_TS_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$/;
const NUM_RE = /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/;

export function classifyCell(value, colType) {
  const v = String(value ?? "");
  if (v === "" || v === "NULL" || v === "null") return "null";
  if (colType === "bool" || v === "true" || v === "false") return "bool";
  if (colType === "timestamp" || ISO_TS_RE.test(v)) return "time";
  if (colType === "number" || NUM_RE.test(v)) return "num";
  return "text";
}

// Raw-token JSON pretty-printer that preserves exact decimal formatting (e.g. 1.00)
// AND preserves duplicate keys without collapsing them via JSON.parse().
export function formatJsonTokens(raw) {
  const tokens = [];
  let i = 0;
  const n = raw.length;
  while (i < n) {
    const ch = raw[i];
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if ("{}[]:,".includes(ch)) {
      tokens.push({ type: "punct", value: ch });
      i += 1;
      continue;
    }
    if (ch === '"') {
      let j = i + 1;
      while (j < n) {
        if (raw[j] === "\\") {
          j += 2;
          continue;
        }
        if (raw[j] === '"') {
          j += 1;
          break;
        }
        j += 1;
      }
      tokens.push({ type: "string", value: raw.slice(i, j) });
      i = j;
      continue;
    }
    const numMatch = raw.slice(i).match(/^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/);
    if (numMatch) {
      tokens.push({ type: "number", value: numMatch[0] });
      i += numMatch[0].length;
      continue;
    }
    if (raw.startsWith("true", i)) {
      tokens.push({ type: "bool", value: "true" });
      i += 4;
      continue;
    }
    if (raw.startsWith("false", i)) {
      tokens.push({ type: "bool", value: "false" });
      i += 5;
      continue;
    }
    if (raw.startsWith("null", i)) {
      tokens.push({ type: "null", value: "null" });
      i += 4;
      continue;
    }
    return null;
  }
  return tokens;
}

export function renderPrettyJsonInto(targetEl, raw) {
  const tokens = formatJsonTokens(raw);
  targetEl.textContent = "";
  if (!tokens) {
    targetEl.textContent = raw;
    return;
  }

  const lines = [];
  let current = [];
  let indent = 0;
  const seenKeysStack = [];

  const pushLine = () => {
    lines.push({ indent, parts: current });
    current = [];
  };

  for (let i = 0; i < tokens.length; i += 1) {
    const t = tokens[i];
    const next = tokens[i + 1];

    if (t.type === "punct" && (t.value === "{" || t.value === "[")) {
      current.push({ type: "punct", text: t.value });
      if (t.value === "{") seenKeysStack.push(new Set());
      if (next && next.type === "punct" && (next.value === "}" || next.value === "]")) {
        continue;
      }
      pushLine();
      indent += 1;
    } else if (t.type === "punct" && (t.value === "}" || t.value === "]")) {
      if (t.value === "}") seenKeysStack.pop();
      if (current.length > 0) pushLine();
      indent = Math.max(0, indent - 1);
      current.push({ type: "punct", text: t.value });
    } else if (t.type === "punct" && t.value === ",") {
      current.push({ type: "punct", text: "," });
      pushLine();
    } else if (t.type === "punct" && t.value === ":") {
      current.push({ type: "punct", text: ": " });
    } else if (t.type === "string" && next && next.type === "punct" && next.value === ":") {
      const topSet = seenKeysStack[seenKeysStack.length - 1];
      let isDuplicate = false;
      if (topSet) {
        if (topSet.has(t.value)) isDuplicate = true;
        else topSet.add(t.value);
      }
      current.push({ type: "key", text: t.value, isDuplicate });
    } else {
      current.push({ type: t.type, text: t.value });
    }
  }
  if (current.length > 0) pushLine();

  const frag = document.createDocumentFragment();
  for (const line of lines) {
    const div = document.createElement("div");
    div.className = "json-line";
    if (line.indent > 0) {
      div.appendChild(document.createTextNode("  ".repeat(line.indent)));
    }
    let dupFound = false;
    for (const part of line.parts) {
      const span = document.createElement("span");
      span.className = `json-tok json-tok--${part.type}`;
      span.textContent = part.text;
      div.appendChild(span);
      if (part.isDuplicate) dupFound = true;
    }
    if (dupFound) {
      const note = document.createElement("span");
      note.className = "json-dup-note";
      note.textContent = "duplicate key kept";
      div.appendChild(note);
    }
    frag.appendChild(div);
  }
  targetEl.appendChild(frag);
}

export function createQuarryGrid(container, options) {
  const gridUid = `qgrid-${nextGridInstanceId++}`;
  const state = {
    columns: options.columns || [],
    rows: options.rows || [],
    maxVisibleRows: options.maxVisibleRows || 10,
    pinnedCount: options.pinnedCount ?? 0,
    tinted: options.tinted ?? true,
    wrap: options.wrap ?? false,
    selectedRow: options.selectedRow ?? 0,
    selectedCol: options.selectedCol ?? 0,
    dimExcept: null,
    onSelect: options.onSelect || null,
    onPinChange: options.onPinChange || null,
  };

  let dividerEl = null;
  let scrollerEl = null;
  let lastEffectivePinned = -1;

  function getColWidth(col) {
    const base = col.width || 120;
    const narrow = container.clientWidth > 0 && container.clientWidth < 520;
    if (!narrow) return base;
    // Compact wide timestamp/text columns slightly on phones so pinned + scrolling columns breathe
    if (col.type === "timestamp") return Math.min(base, 146);
    if (col.type === "json") return Math.min(base, 200);
    return Math.min(base, 110);
  }

  function computeLeftOffsets() {
    const offsets = [];
    let left = GUTTER_WIDTH;
    for (const col of state.columns) {
      offsets.push(left);
      left += getColWidth(col);
    }
    return { offsets, totalWidth: left };
  }

  // Never let sticky columns exceed viewport width minus a 72px scrolling slot on narrow phones,
  // preventing sticky columns from stacking/overlapping each other.
  function computeEffectivePinnedCount(offsets) {
    const requested = Math.max(0, Math.min(state.pinnedCount, state.columns.length));
    const viewW = container.clientWidth;
    if (!viewW || requested === 0) return requested;
    const maxStickyW = Math.max(GUTTER_WIDTH + 72, viewW - 72);
    let effective = 0;
    for (let i = 0; i < requested; i += 1) {
      const rightEdge = offsets[i] + getColWidth(state.columns[i]);
      if (i === 0 || rightEdge <= maxStickyW) {
        effective = i + 1;
      } else {
        break;
      }
    }
    return effective;
  }

  function computePinDividerX(offsets, effectivePinned) {
    if (effectivePinned <= 0) return -4;
    const lastIdx = effectivePinned - 1;
    return offsets[lastIdx] + getColWidth(state.columns[lastIdx]) - 2;
  }

  function notifyEffectivePin(effectivePinned) {
    if (effectivePinned !== lastEffectivePinned) {
      lastEffectivePinned = effectivePinned;
      if (state.onPinChange) {
        state.onPinChange({ requested: state.pinnedCount, effective: effectivePinned });
      }
    }
  }

  function syncPinInPlace() {
    const { offsets } = computeLeftOffsets();
    const effectivePinned = computeEffectivePinnedCount(offsets);
    const cells = container.querySelectorAll("[data-col-index]");
    cells.forEach((cell) => {
      const cIdx = Number(cell.dataset.colIndex);
      const isPinned = cIdx < effectivePinned;
      cell.classList.toggle("qgrid-cell--sticky", isPinned);
      cell.style.left = isPinned ? `${offsets[cIdx]}px` : "";
    });

    if (dividerEl) {
      const x = computePinDividerX(offsets, effectivePinned);
      dividerEl.style.opacity = effectivePinned > 0 ? "1" : "0";
      dividerEl.style.transform = `translateX(${Math.max(0, x)}px)`;
    }
    notifyEffectivePin(effectivePinned);
  }

  function render() {
    const { offsets, totalWidth } = computeLeftOffsets();
    const effectivePinned = computeEffectivePinnedCount(offsets);
    const prevScrollLeft = scrollerEl ? scrollerEl.scrollLeft : 0;

    container.classList.toggle("qgrid--tinted", state.tinted);
    container.classList.toggle("qgrid--wrap", state.wrap);
    if (state.dimExcept) {
      container.dataset.dimExcept = state.dimExcept;
    } else {
      delete container.dataset.dimExcept;
    }

    const frag = document.createDocumentFragment();

    // Non-scrolling overlay divider pinned to container coordinates (never drifts over cells on horizontal scroll!)
    dividerEl = document.createElement("div");
    dividerEl.className = "qgrid-pin-divider";
    dividerEl.setAttribute("aria-hidden", "true");
    const initX = computePinDividerX(offsets, effectivePinned);
    dividerEl.style.opacity = effectivePinned > 0 ? "1" : "0";
    dividerEl.style.transform = `translateX(${Math.max(0, initX)}px)`;
    frag.appendChild(dividerEl);

    scrollerEl = document.createElement("div");
    scrollerEl.className = "qgrid-scroller";
    scrollerEl.setAttribute("role", "presentation");

    const inner = document.createElement("div");
    inner.className = "qgrid-inner";
    inner.style.minWidth = `${totalWidth}px`;
    inner.setAttribute("role", "presentation");

    container.setAttribute("role", "grid");
    container.setAttribute("aria-rowcount", String(state.rows.length + 1));
    container.setAttribute("aria-colcount", String(state.columns.length + 1));

    // Header row
    const headerRow = document.createElement("div");
    headerRow.className = "qgrid-row qgrid-row--header";
    headerRow.setAttribute("role", "row");

    const gutterHead = document.createElement("div");
    gutterHead.className = "qgrid-cell qgrid-gutter qgrid-cell--sticky";
    gutterHead.style.width = `${GUTTER_WIDTH}px`;
    gutterHead.style.left = "0px";
    gutterHead.setAttribute("role", "columnheader");
    gutterHead.textContent = "#";
    headerRow.appendChild(gutterHead);

    state.columns.forEach((col, cIdx) => {
      const cell = document.createElement("div");
      const isPinned = cIdx < effectivePinned;
      const isLast = cIdx === state.columns.length - 1;
      cell.className = "qgrid-cell qgrid-head-cell";
      if (col.type === "number") cell.classList.add("qgrid-cell--num");
      if (isPinned) {
        cell.classList.add("qgrid-cell--sticky");
        cell.style.left = `${offsets[cIdx]}px`;
      }
      if (cIdx === state.selectedCol) cell.classList.add("qgrid-head-cell--active");
      if (isLast) {
        cell.style.minWidth = `${getColWidth(col)}px`;
        cell.style.flex = "1 0 auto";
      } else {
        cell.style.width = `${getColWidth(col)}px`;
      }
      cell.dataset.colIndex = String(cIdx);
      cell.setAttribute("role", "columnheader");
      cell.innerHTML = `<span class="qgrid-col-num">${cIdx + 1}</span><span>${col.label}</span>`;
      headerRow.appendChild(cell);
    });
    inner.appendChild(headerRow);

    // Data rows
    const visibleRows = state.rows.slice(0, state.maxVisibleRows);
    if (visibleRows.length === 0) {
      const empty = document.createElement("div");
      empty.className = "qgrid-empty";
      empty.textContent = "No rows match this filter.";
      inner.appendChild(empty);
    } else {
      visibleRows.forEach((rowObj, rIdx) => {
        const rowEl = document.createElement("div");
        rowEl.className = "qgrid-row";
        if (rIdx % 2 === 1) rowEl.classList.add("qgrid-row--zebra");
        rowEl.setAttribute("role", "row");
        rowEl.setAttribute("aria-rowindex", String(rIdx + 2));

        const gutter = document.createElement("div");
        gutter.className = "qgrid-cell qgrid-gutter qgrid-cell--sticky";
        gutter.style.width = `${GUTTER_WIDTH}px`;
        gutter.style.left = "0px";
        gutter.setAttribute("role", "rowheader");
        gutter.textContent = String(rIdx + 1);
        rowEl.appendChild(gutter);

        state.columns.forEach((col, cIdx) => {
          const val = rowObj[col.key] ?? "";
          const sem = classifyCell(val, col.type);
          const cell = document.createElement("div");
          const isPinned = cIdx < effectivePinned;
          const isLast = cIdx === state.columns.length - 1;
          const isSelected = rIdx === state.selectedRow && cIdx === state.selectedCol;

          cell.className = `qgrid-cell qgrid-sem--${sem}`;
          if (col.type === "number") cell.classList.add("qgrid-cell--num");
          if (isPinned) {
            cell.classList.add("qgrid-cell--sticky");
            cell.style.left = `${offsets[cIdx]}px`;
          }
          if (isSelected) cell.classList.add("qgrid-cell--selected");
          if (isLast) {
            cell.style.minWidth = `${getColWidth(col)}px`;
            cell.style.flex = "1 0 auto";
          } else {
            cell.style.width = `${getColWidth(col)}px`;
          }
          cell.id = `${gridUid}-r${rIdx}-c${cIdx}`;
          cell.setAttribute("role", "gridcell");
          cell.setAttribute("aria-selected", isSelected ? "true" : "false");
          cell.dataset.rowIndex = String(rIdx);
          cell.dataset.colIndex = String(cIdx);
          cell.dataset.sem = sem;
          cell.textContent = val;
          rowEl.appendChild(cell);
        });

        inner.appendChild(rowEl);
      });
    }

    scrollerEl.appendChild(inner);
    frag.appendChild(scrollerEl);
    container.textContent = "";
    container.appendChild(frag);
    if (visibleRows.length > 0 && state.columns.length > 0) {
      const clampedR = Math.max(0, Math.min(state.selectedRow, visibleRows.length - 1));
      const clampedC = Math.max(0, Math.min(state.selectedCol, state.columns.length - 1));
      container.setAttribute("aria-activedescendant", `${gridUid}-r${clampedR}-c${clampedC}`);
    } else {
      container.removeAttribute("aria-activedescendant");
    }
    if (prevScrollLeft > 0) scrollerEl.scrollLeft = prevScrollLeft;
    notifyEffectivePin(effectivePinned);
  }

  function selectCell(rIdx, cIdx, { notify = true, scrollCol = false } = {}) {
    const maxR = Math.max(0, Math.min(state.rows.length, state.maxVisibleRows) - 1);
    const maxC = Math.max(0, state.columns.length - 1);
    state.selectedRow = Math.max(0, Math.min(rIdx, maxR));
    state.selectedCol = Math.max(0, Math.min(cIdx, maxC));
    render();
    if (scrollCol && scrollerEl) {
      const { offsets } = computeLeftOffsets();
      const effectivePinned = computeEffectivePinnedCount(offsets);
      // Pinned columns are already fixed in view; only scroll non-pinned columns clear of the sticky edge.
      if (state.selectedCol >= effectivePinned) {
        const stickyEdge =
          effectivePinned > 0
            ? offsets[effectivePinned - 1] + getColWidth(state.columns[effectivePinned - 1])
            : GUTTER_WIDTH;
        const colLeft = offsets[state.selectedCol];
        const colRight = colLeft + getColWidth(state.columns[state.selectedCol]);
        const visibleLeft = scrollerEl.scrollLeft + stickyEdge;
        const visibleRight = scrollerEl.scrollLeft + scrollerEl.clientWidth;

        if (colLeft < visibleLeft) {
          scrollerEl.scrollTo({ left: Math.max(0, colLeft - stickyEdge - 8), behavior: "smooth" });
        } else if (colRight > visibleRight) {
          scrollerEl.scrollTo({
            left: Math.max(0, colRight - scrollerEl.clientWidth + 12),
            behavior: "smooth",
          });
        }
      }
    }
    if (notify && state.onSelect) {
      const row = state.rows[state.selectedRow] || null;
      const col = state.columns[state.selectedCol] || null;
      state.onSelect({ row, col, rowIndex: state.selectedRow, colIndex: state.selectedCol });
    }
  }

  if (typeof ResizeObserver !== "undefined") {
    let lastW = container.clientWidth;
    const ro = new ResizeObserver(() => {
      const nextW = container.clientWidth;
      if (Math.abs(nextW - lastW) > 12) {
        lastW = nextW;
        render();
      }
    });
    ro.observe(container);
  }

  container.addEventListener("click", (event) => {
    const cell = event.target.closest(".qgrid-cell[data-row-index]");
    if (!cell) return;
    const r = Number(cell.dataset.rowIndex);
    const c = Number(cell.dataset.colIndex);
    selectCell(r, c);
  });

  container.addEventListener("keydown", (event) => {
    if (event.target.matches("input, textarea, select")) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      selectCell(state.selectedRow + 1, state.selectedCol);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      selectCell(state.selectedRow - 1, state.selectedCol);
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      selectCell(state.selectedRow, state.selectedCol + 1, { scrollCol: true });
    } else if (event.key === "ArrowLeft") {
      event.preventDefault();
      selectCell(state.selectedRow, state.selectedCol - 1, { scrollCol: true });
    }
  });

  render();

  return {
    state,
    render,
    selectCell,
    getEffectivePinnedCount() {
      const { offsets } = computeLeftOffsets();
      return computeEffectivePinnedCount(offsets);
    },
    setRows(rows) {
      state.rows = rows;
      if (state.selectedRow >= rows.length) state.selectedRow = 0;
      render();
    },
    setColumnsAndRows(columns, rows) {
      state.columns = columns;
      state.rows = rows;
      state.selectedRow = 0;
      state.selectedCol = 0;
      render();
    },
    setPinned(count) {
      state.pinnedCount = Math.max(0, Math.min(8, Math.min(count, state.columns.length)));
      syncPinInPlace();
    },
    setTinted(val) {
      state.tinted = Boolean(val);
      container.classList.toggle("qgrid--tinted", state.tinted);
    },
    setWrap(val) {
      state.wrap = Boolean(val);
      container.classList.toggle("qgrid--wrap", state.wrap);
    },
    setDimExcept(sem) {
      state.dimExcept = sem;
      if (sem) container.dataset.dimExcept = sem;
      else delete container.dataset.dimExcept;
    },
    jumpToColumn(prefix) {
      const q = prefix.toLowerCase();
      const idx = state.columns.findIndex((c) => c.label.toLowerCase().startsWith(q) || c.label.toLowerCase().includes(q));
      if (idx >= 0) {
        selectCell(state.selectedRow, idx, { scrollCol: true });
        return state.columns[idx].label;
      }
      return null;
    },
  };
}
