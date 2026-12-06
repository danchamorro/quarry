// Speed Race instrument ("Played at real speed.") + 1,131-square Peak Memory Field.
// All values match verified docs/benchmarks/ reports (checked by scripts/check-claims.mjs).

const FRAME_BUDGET_MS = 16.667; // 60 Hz display frame

const WORKLOADS = [
  {
    id: "index",
    label: "Index 9.10 GiB",
    subtitle: "Full SIMD structural index of 131,985,330 rows (cold sidecar miss)",
    scaleCaption: "Played back at real speed · 132 segments (1M rows each)",
    dotCount: 132,
    singleLane: {
      name: "Quarry (NEON SIMD, 8 workers)",
      durationMs: 311,
      formatTimer: (ms) => `${(ms / 1000).toFixed(3)} s`,
      finalCounter: "131,985,330 rows · 29.22 GiB/s",
      counterTick: (p) => `${Math.round(p * 131985330).toLocaleString("en-US")} rows`,
    },
    announcement: "Index 9.10 GiB finished in 0.311 seconds at 29.22 gigabytes per second across 131,985,330 rows.",
  },
  {
    id: "first100",
    label: "First 100 rows",
    subtitle: "Headless CLI bootstrap to first 100 parsed rows on 9.10 GiB Weather CSV",
    scaleCaption: "Played back at true real speed · completes inside one 60 Hz display frame",
    dotCount: 40,
    frameBudget: {
      label: "0.787 ms: 4.7% of one 16.7 ms display frame",
      pct: (0.787 / FRAME_BUDGET_MS) * 100,
    },
    singleLane: {
      name: "Quarry (headless CLI bootstrap)",
      durationMs: 0.787,
      formatTimer: () => "0.787 ms",
      finalCounter: "100 rows ready · headless CLI bootstrap",
      counterTick: () => "100 / 100 rows",
    },
    announcement: "First 100 rows headless CLI bootstrap finished in 0.787 milliseconds — 4.7 percent of a single 60 Hz display frame.",
  },
  {
    id: "seek100m",
    label: "Jump to row 100M",
    subtitle: "Sidecar cache hit + seek directly to row 100,000,000 (5.1 MiB RSS)",
    scaleCaption: "Played back at true real speed · 19.1 ms total wall time",
    dotCount: 48,
    frameBudget: {
      label: "19.1 ms: just over one 16.7 ms display frame (1.15 frames)",
      pct: 100,
      overflowLabel: "+2.4 ms",
    },
    singleLane: {
      name: "Quarry (sidecar hit + seek)",
      durationMs: 19.1,
      formatTimer: (ms, done) => (done ? "19.1 ms" : `${Math.min(19.1, ms).toFixed(1)} ms`),
      finalCounter: "Row 100,000,000 · 4.4 ms cache load",
      counterTick: (p) => `Row ${Math.round(p * 100000000).toLocaleString("en-US")}`,
    },
    announcement: "Jump to row 100 million completed in 19.1 milliseconds.",
  },
  {
    id: "find",
    label: "Find (absent)",
    subtitle: "Full-file literal scan across 9.10 GiB with zero false hits",
    scaleCaption: "Played back at real speed · one dot = 5 ms",
    dotCount: 60,
    singleLane: {
      name: "Quarry (parallel scan)",
      durationMs: 303,
      formatTimer: (ms) => `${(ms / 1000).toFixed(3)} s`,
      finalCounter: "9.10 GiB scanned · 0 matches",
      counterTick: (p) => `${(p * 9.1).toFixed(2)} / 9.10 GiB`,
    },
    announcement: "Absent literal scan across 9.10 gigabytes finished in 0.303 seconds.",
  },
  {
    id: "filter",
    label: "AND filter",
    subtitle: "Multi-column AND filter across 131,985,330 rows",
    scaleCaption: "Played back at real speed · one dot = 18 ms",
    dotCount: 60,
    singleLane: {
      name: "Quarry (parallel predicate filter)",
      durationMs: 1086,
      formatTimer: (ms) => `${(ms / 1000).toFixed(3)} s`,
      finalCounter: "131,985,330 rows evaluated",
      counterTick: (p) => `${Math.round(p * 131985330).toLocaleString("en-US")} rows`,
    },
    announcement: "Multi-column AND filter finished in 1.086 seconds.",
  },
  {
    id: "join18",
    label: "18 GiB join",
    subtitle: "18 GiB Left Join: Quarry partitioned hash-join vs. Quarry sort-merge baseline (16.30 MiB peak RSS)",
    supportsSpeedToggle: true,
    dotCount: 60,
    dualLanes: {
      fast: {
        name: "Partitioned hash-join (Quarry)",
        realMs: 19401,
        finalText: "19.40 s",
        ratio: "4.99× faster",
      },
      slow: {
        name: "Sort-merge baseline (Quarry)",
        realMs: 96740,
        finalText: "96.74 s",
      },
    },
    announcement: "18 GiB Left Join: partitioned hash-join finished in 19.40 seconds versus 96.74 seconds for the sort-merge baseline, a 4.99x speedup.",
  },
];

export function initSpeedRace(root, { reducedMotion = false } = {}) {
  if (!root) return null;

  const tabsEl = root.querySelector("[data-race-tabs]");
  const runBtn = root.querySelector("[data-race-run]");
  const speedToggle = root.querySelector("[data-race-speed]");
  const skipBtn = root.querySelector("[data-race-skip]");
  const subtitleEl = root.querySelector("[data-race-subtitle]");
  const scaleEl = root.querySelector("[data-race-scale]");
  const lanesEl = root.querySelector("[data-race-lanes]");
  const readoutEl = root.querySelector("[data-race-readout]");
  const liveEl = root.querySelector("[data-race-live]");
  const fieldEl = root.querySelector("[data-memory-field]");
  const memBandEl = root.querySelector(".memory-band");

  let activeId = "index";
  let joinSpeed = 10; // 10x by default for 18 GiB join
  let rafId = null;
  let hasAutoRun = false;
  let fieldBuilt = false;
  let fieldRevealed = false;

  // Build segmented buttons
  WORKLOADS.forEach((w) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "race-seg-btn";
    btn.dataset.workload = w.id;
    btn.setAttribute("aria-pressed", w.id === activeId ? "true" : "false");
    btn.textContent = w.label;
    btn.addEventListener("click", () => {
      hasAutoRun = true;
      activeId = w.id;
      tabsEl.querySelectorAll(".race-seg-btn").forEach((b) => {
        b.setAttribute("aria-pressed", b.dataset.workload === activeId ? "true" : "false");
      });
      startRace({ instant: reducedMotion });
    });
    tabsEl.appendChild(btn);
  });

  function buildDotRow(count, variant) {
    const track = document.createElement("div");
    track.className = count >= 100 ? `dot-track dot-track--${variant} dot-track--dense` : `dot-track dot-track--${variant}`;
    track.style.setProperty("--dots", String(count));
    const dots = [];
    for (let i = 0; i < count; i += 1) {
      const dot = document.createElement("span");
      dot.className = "race-dot";
      track.appendChild(dot);
      dots.push(dot);
    }
    return { track, dots };
  }

  function buildFrameBudgetBar(fb) {
    const wrap = document.createElement("div");
    wrap.className = "frame-budget";
    const clampedPct = Math.max(1.5, Math.min(100, fb.pct));

    const meta = document.createElement("div");
    meta.className = "frame-budget-meta";
    const leftSpan = document.createElement("span");
    leftSpan.textContent = fb.label;
    const rightSpan = document.createElement("span");
    rightSpan.textContent = "16.7 ms = 1 frame @ 60 Hz";
    meta.append(leftSpan, rightSpan);

    const track = document.createElement("div");
    track.className = "frame-budget-track";
    track.setAttribute("aria-hidden", "true");
    const fill = document.createElement("div");
    fill.className = "frame-budget-fill";
    fill.style.width = `${clampedPct.toFixed(1)}%`;
    track.appendChild(fill);

    wrap.append(meta, track);
    return wrap;
  }

  function stopAnim() {
    if (rafId !== null) {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
  }

  function renderInstant(w) {
    stopAnim();
    skipBtn.hidden = true;
    subtitleEl.textContent = w.subtitle;
    speedToggle.hidden = !w.supportsSpeedToggle;

    lanesEl.textContent = "";
    if (w.singleLane) {
      scaleEl.textContent = w.scaleCaption;
      const lane = document.createElement("div");
      lane.className = "race-lane race-lane--accent";
      lane.innerHTML = `
        <div class="race-lane-meta">
          <span class="race-lane-name">${w.singleLane.name}</span>
          <span class="race-lane-counter">${w.singleLane.finalCounter}</span>
        </div>
      `;
      const { track, dots } = buildDotRow(w.dotCount, "accent");
      dots.forEach((d) => d.classList.add("is-lit"));
      lane.appendChild(track);
      if (w.frameBudget) lane.appendChild(buildFrameBudgetBar(w.frameBudget));
      lanesEl.appendChild(lane);
      readoutEl.textContent = w.singleLane.formatTimer(w.singleLane.durationMs, true);
    } else {
      const { fast, slow } = w.dualLanes;
      scaleEl.textContent =
        joinSpeed === 10
          ? "Played back at 10× speed · one dot ≈ 1.6 s"
          : "Played back at real speed · one dot ≈ 1.6 s";
      const fastLane = document.createElement("div");
      fastLane.className = "race-lane race-lane--accent";
      fastLane.innerHTML = `
        <div class="race-lane-meta">
          <span class="race-lane-name">${fast.name} <span class="race-ratio-badge">${fast.ratio}</span></span>
          <span class="race-lane-counter">${fast.finalText}</span>
        </div>
      `;
      const fDots = buildDotRow(w.dotCount, "accent");
      const fastCount = Math.round((fast.realMs / slow.realMs) * w.dotCount);
      fDots.dots.forEach((d, idx) => {
        if (idx < fastCount) d.classList.add("is-lit");
      });
      fastLane.appendChild(fDots.track);

      const slowLane = document.createElement("div");
      slowLane.className = "race-lane race-lane--muted";
      slowLane.innerHTML = `
        <div class="race-lane-meta">
          <span class="race-lane-name">${slow.name}</span>
          <span class="race-lane-counter">${slow.finalText}</span>
        </div>
      `;
      const sDots = buildDotRow(w.dotCount, "muted");
      sDots.dots.forEach((d) => d.classList.add("is-lit"));
      slowLane.appendChild(sDots.track);

      lanesEl.append(fastLane, slowLane);
      readoutEl.textContent = fast.finalText;
    }
  }

  function startRace({ instant = false } = {}) {
    const w = WORKLOADS.find((x) => x.id === activeId) || WORKLOADS[0];
    if (instant) {
      renderInstant(w);
      return;
    }

    stopAnim();
    skipBtn.hidden = true;
    subtitleEl.textContent = w.subtitle;
    speedToggle.hidden = !w.supportsSpeedToggle;
    speedToggle.textContent = joinSpeed === 10 ? "Speed: 10×" : "Speed: Real";

    lanesEl.textContent = "";

    if (w.singleLane) {
      scaleEl.textContent = w.scaleCaption;
      const lane = document.createElement("div");
      lane.className = "race-lane race-lane--accent";
      const meta = document.createElement("div");
      meta.className = "race-lane-meta";
      const nameEl = document.createElement("span");
      nameEl.className = "race-lane-name";
      nameEl.textContent = w.singleLane.name;
      const counterEl = document.createElement("span");
      counterEl.className = "race-lane-counter";
      counterEl.textContent = "0";
      meta.append(nameEl, counterEl);
      const { track, dots } = buildDotRow(w.dotCount, "accent");
      lane.append(meta, track);
      if (w.frameBudget) lane.appendChild(buildFrameBudgetBar(w.frameBudget));
      lanesEl.appendChild(lane);

      // True real-time playback: sub-frame workloads finish on the very first animation frame
      if (w.singleLane.durationMs < FRAME_BUDGET_MS) {
        rafId = requestAnimationFrame(() => {
          dots.forEach((d) => d.classList.add("is-lit"));
          readoutEl.textContent = w.singleLane.formatTimer(w.singleLane.durationMs, true);
          counterEl.textContent = w.singleLane.finalCounter;
          rafId = null;
          if (liveEl) liveEl.textContent = w.announcement;
        });
        return;
      }

      const start = performance.now();
      const dur = w.singleLane.durationMs;

      const tick = (now) => {
        const elapsed = now - start;
        const p = Math.min(1, elapsed / dur);
        const lit = Math.round(p * dots.length);
        for (let i = 0; i < dots.length; i += 1) {
          dots[i].classList.toggle("is-lit", i < lit);
        }
        const done = p >= 1;
        readoutEl.textContent = w.singleLane.formatTimer(done ? dur : elapsed, done);
        counterEl.textContent = done ? w.singleLane.finalCounter : w.singleLane.counterTick(p);

        if (!done) {
          rafId = requestAnimationFrame(tick);
        } else {
          rafId = null;
          if (liveEl) liveEl.textContent = w.announcement;
        }
      };

      rafId = requestAnimationFrame(tick);
      return;
    }

    // Dual lane (18 GiB Left Join)
    const { fast, slow } = w.dualLanes;
    const factor = joinSpeed;
    scaleEl.textContent =
      factor === 10
        ? "Played back at 10× speed · one dot ≈ 1.6 s"
        : "Played back at real speed · one dot ≈ 1.6 s";

    const fastLane = document.createElement("div");
    fastLane.className = "race-lane race-lane--accent";
    const fastMeta = document.createElement("div");
    fastMeta.className = "race-lane-meta";
    const fastName = document.createElement("span");
    fastName.className = "race-lane-name";
    fastName.textContent = fast.name;
    const ratioBadge = document.createElement("span");
    ratioBadge.className = "race-ratio-badge";
    ratioBadge.textContent = fast.ratio;
    ratioBadge.hidden = true;
    fastName.append(" ", ratioBadge);
    const fastCounter = document.createElement("span");
    fastCounter.className = "race-lane-counter";
    fastCounter.textContent = "0.00 s";
    fastMeta.append(fastName, fastCounter);
    const fDots = buildDotRow(w.dotCount, "accent");
    fastLane.append(fastMeta, fDots.track);

    const slowLane = document.createElement("div");
    slowLane.className = "race-lane race-lane--muted";
    const slowMeta = document.createElement("div");
    slowMeta.className = "race-lane-meta";
    const slowName = document.createElement("span");
    slowName.className = "race-lane-name";
    slowName.textContent = slow.name;
    const slowCounter = document.createElement("span");
    slowCounter.className = "race-lane-counter";
    slowCounter.textContent = "0.00 s";
    slowMeta.append(slowName, slowCounter);
    const sDots = buildDotRow(w.dotCount, "muted");
    slowLane.append(slowMeta, sDots.track);

    lanesEl.append(fastLane, slowLane);

    const start = performance.now();
    const fastPlayMs = fast.realMs / factor;
    const slowPlayMs = slow.realMs / factor;
    const fastDotCap = Math.round((fast.realMs / slow.realMs) * w.dotCount);

    const tick = (now) => {
      const elapsed = now - start;
      if (elapsed >= 3000) skipBtn.hidden = false;

      const pFast = Math.min(1, elapsed / fastPlayMs);
      const pSlow = Math.min(1, elapsed / slowPlayMs);

      const litFast = Math.round(pFast * fastDotCap);
      const litSlow = Math.round(pSlow * w.dotCount);

      for (let i = 0; i < w.dotCount; i += 1) {
        fDots.dots[i].classList.toggle("is-lit", i < litFast);
        sDots.dots[i].classList.toggle("is-lit", i < litSlow);
      }

      const simFastS = Math.min(fast.realMs, elapsed * factor) / 1000;
      const simSlowS = Math.min(slow.realMs, elapsed * factor) / 1000;

      fastCounter.textContent = pFast >= 1 ? fast.finalText : `${simFastS.toFixed(2)} s`;
      slowCounter.textContent = pSlow >= 1 ? slow.finalText : `${simSlowS.toFixed(2)} s`;
      readoutEl.textContent = fastCounter.textContent;

      if (pFast >= 1) ratioBadge.hidden = false;

      if (pSlow < 1) {
        rafId = requestAnimationFrame(tick);
      } else {
        rafId = null;
        skipBtn.hidden = true;
        if (liveEl) liveEl.textContent = w.announcement;
      }
    };

    rafId = requestAnimationFrame(tick);
  }

  // 39 x 29 = 1,131 squares (18.0 GiB / 16.30 MiB); amber square is last (index 1130)
  function buildMemoryField() {
    if (!fieldEl || fieldBuilt) return;
    fieldBuilt = true;
    const TOTAL = 1131;
    const frag = document.createDocumentFragment();
    for (let i = 0; i < TOTAL; i += 1) {
      const sq = document.createElement("span");
      const isLast = i === TOTAL - 1;
      sq.className = isLast ? "mem-sq mem-sq--amber" : "mem-sq";
      if (!reducedMotion) {
        const row = Math.floor(i / 39);
        const delay = isLast ? 900 : Math.round((row / 29) * 750);
        sq.style.setProperty("--row-delay", `${delay}ms`);
      }
      frag.appendChild(sq);
    }
    fieldEl.textContent = "";
    fieldEl.appendChild(frag);
    if (reducedMotion) {
      fieldRevealed = true;
      fieldEl.classList.add("is-revealed");
      memBandEl?.classList.add("is-revealed");
    }
  }

  runBtn.addEventListener("click", () => {
    hasAutoRun = true;
    startRace({ instant: false });
  });
  skipBtn.addEventListener("click", () => {
    hasAutoRun = true;
    const w = WORKLOADS.find((x) => x.id === activeId) || WORKLOADS[0];
    renderInstant(w);
  });
  speedToggle.addEventListener("click", () => {
    hasAutoRun = true;
    joinSpeed = joinSpeed === 10 ? 1 : 10;
    speedToggle.textContent = joinSpeed === 10 ? "Speed: 10×" : "Speed: Real";
    if (!reducedMotion || rafId !== null) {
      startRace({ instant: false });
    } else {
      const w = WORKLOADS.find((x) => x.id === activeId) || WORKLOADS[0];
      renderInstant(w);
    }
  });

  // Render static final state initially so layout is stable before scroll-in
  renderInstant(WORKLOADS[0]);
  buildMemoryField();

  return {
    triggerAutoRun() {
      if (hasAutoRun) return;
      hasAutoRun = true;
      if (!reducedMotion) {
        startRace({ instant: false });
      }
    },
    triggerMemoryReveal() {
      if (fieldRevealed || !fieldEl) return;
      fieldRevealed = true;
      requestAnimationFrame(() => {
        fieldEl.classList.add("is-revealed");
        memBandEl?.classList.add("is-revealed");
      });
    },
  };
}
