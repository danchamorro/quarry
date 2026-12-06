import { initSpeedRace } from "./race.js";
import {
  initHeroReplica,
  initQueryDiorama,
  initPinTintDiorama,
  initInspectorDiorama,
  initPaletteDiorama,
  initThemeSyncDiorama,
  initSectionRuler,
} from "./dioramas.js";

const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
const isMac = /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || "");

// Update platform-aware modifier labels (⌘ on Mac, Ctrl+ elsewhere)
document.querySelectorAll("[data-mod-kbd]").forEach((el) => {
  const key = el.dataset.modKbd;
  el.textContent = isMac ? `⌘${key}` : `Ctrl+${key}`;
});

// 1. Hero replica + entrance
const heroReplica = document.querySelector("[data-hero-replica]");
if (heroReplica) initHeroReplica(heroReplica, { reducedMotion });

document.documentElement.classList.add("hero-entered");

// 2. Speed Race (authored moment 2)
const raceRoot = document.querySelector("[data-speed-race]");
const raceApi = initSpeedRace(raceRoot, { reducedMotion });

// 3. Six interactive dioramas
const d1Api = initQueryDiorama(document.querySelector("[data-d1]"), { reducedMotion });
initPinTintDiorama(document.querySelector("[data-d2]"));
initInspectorDiorama(document.querySelector("[data-d3]"));
initPaletteDiorama(document.querySelector("[data-d4]"));
initThemeSyncDiorama(document.querySelector("[data-d5]"), { reducedMotion });
initSectionRuler(document.querySelector("[data-d6]"));

// 4. Shared IntersectionObserver:
//    - Observe .race-shell (not entire #speed) at 0.4 so phones trigger reliably
//    - Observe .memory-band at 0.25 so the 1,131-square fill plays when scrolled into view
//    - Observe D1 and auto-play videos
const raceShell = document.querySelector(".race-shell");
const memBand = document.querySelector(".memory-band");
const d1Root = document.querySelector("[data-d1]");

if (typeof IntersectionObserver !== "undefined") {
  const io = new IntersectionObserver(
    (entries) => {
      for (const entry of entries) {
        const el = entry.target;
        if (el === raceShell && entry.isIntersecting && entry.intersectionRatio >= 0.4) {
          raceApi?.triggerAutoRun();
          io.unobserve(el);
        } else if (el === memBand && entry.isIntersecting && entry.intersectionRatio >= 0.2) {
          raceApi?.triggerMemoryReveal();
          io.unobserve(el);
        } else if (el === d1Root && entry.isIntersecting) {
          d1Api?.startTypingDemo();
          io.unobserve(el);
        } else if (el.matches("video[data-auto-video]")) {
          if (reducedMotion) continue;
          if (entry.isIntersecting) {
            el.play().catch(() => {});
          } else {
            el.pause();
          }
        }
      }
    },
    { threshold: [0.15, 0.25, 0.4] }
  );

  if (raceShell) io.observe(raceShell);
  if (memBand) io.observe(memBand);
  if (d1Root) io.observe(d1Root);
  document.querySelectorAll("video[data-auto-video]").forEach((v) => io.observe(v));
} else {
  raceApi?.triggerAutoRun();
  raceApi?.triggerMemoryReveal();
  d1Api?.startTypingDemo();
}

// 5. Copy buttons with accessible status announcement
const copyStatus = document.getElementById("copy-status");
const copyResetTimers = new WeakMap();
document.querySelectorAll("[data-copy-target]").forEach((btn) => {
  btn.dataset.origLabel = btn.textContent;
  btn.addEventListener("click", async () => {
    const target = document.getElementById(btn.dataset.copyTarget);
    if (!target) return;
    const text = target.textContent.trim();
    let copied = false;
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      try {
        await navigator.clipboard.writeText(text);
        copied = true;
      } catch {
        copied = false;
      }
    }
    if (!copied) {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.setAttribute("readonly", "");
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try {
        copied = document.execCommand("copy");
      } catch {
        copied = false;
      }
      ta.remove();
    }

    const prevTimer = copyResetTimers.get(btn);
    if (prevTimer) clearTimeout(prevTimer);

    if (copied) {
      btn.textContent = "Copied";
      btn.dataset.copied = "true";
      if (copyStatus) copyStatus.textContent = "Command copied to clipboard.";
    } else {
      btn.textContent = "Copy failed";
      delete btn.dataset.copied;
      if (copyStatus) copyStatus.textContent = "Unable to copy automatically. Select the command to copy.";
    }
    copyResetTimers.set(
      btn,
      setTimeout(() => {
        btn.textContent = btn.dataset.origLabel || "Copy";
        delete btn.dataset.copied;
      }, 1600)
    );
  });
});

// 6. Install OS tabs (with hash support so Linux CTA opens the Linux tab directly)
const installTabs = document.querySelectorAll("[data-install-tab]");
const installPanels = document.querySelectorAll("[data-install-panel]");

function activateInstallTab(key) {
  let matched = false;
  installTabs.forEach((t) => {
    const active = t.dataset.installTab === key;
    if (active) matched = true;
    t.setAttribute("aria-selected", String(active));
  });
  if (!matched) return false;
  installPanels.forEach((p) => {
    p.hidden = p.dataset.installPanel !== key;
  });
  return true;
}

installTabs.forEach((tab) => {
  tab.addEventListener("click", () => {
    activateInstallTab(tab.dataset.installTab);
  });
});

function syncInstallTabFromHash() {
  const hash = window.location.hash.replace(/^#/, "").toLowerCase();
  const map = {
    "install-macos": "macos",
    "install-mac": "macos",
    "install-linux": "omarchy",
    "install-omarchy": "omarchy",
    "install-ubuntu": "ubuntu",
    "install-debian": "ubuntu",
  };
  const targetTab = map[hash];
  if (targetTab && activateInstallTab(targetTab)) {
    const installSection = document.getElementById("install");
    if (installSection) installSection.scrollIntoView({ behavior: reducedMotion ? "auto" : "smooth" });
  }
}

if (installTabs.length > 0) {
  syncInstallTabFromHash();
  window.addEventListener("hashchange", syncInstallTabFromHash);
}

// 8. Dark/Light appearance switcher on /macos/
document.querySelectorAll("[data-stage]").forEach((stage) => {
  const buttons = stage.querySelectorAll("[data-stage-target]");
  const panels = stage.querySelectorAll("[data-stage-panel]");
  const meta = stage.querySelector("[data-stage-meta]");
  buttons.forEach((btn) => {
    btn.addEventListener("click", () => {
      const target = btn.dataset.stageTarget;
      buttons.forEach((b) => b.setAttribute("aria-pressed", String(b === btn)));
      panels.forEach((p) => {
        p.hidden = p.dataset.stagePanel !== target;
      });
      if (meta && btn.dataset.stageLabel) {
        meta.textContent = btn.dataset.stageLabel;
      }
    });
  });
});

// 7. 40-Second Showcase Film: Inline Player + Hero Theater <dialog>
const inlineVideo = document.querySelector("[data-inline-film]");
const inlineOverlay = document.querySelector("[data-inline-film-overlay]");
const inlinePlayBtn = document.querySelector("[data-inline-film-play]");
const filmDialog = document.querySelector("[data-film-dialog]");
const filmDialogVideo = document.querySelector("[data-film-dialog-video]");
const filmOpenBtns = document.querySelectorAll("[data-film-open]");
const filmCloseBtn = document.querySelector("[data-film-close]");

if (inlinePlayBtn && inlineVideo && inlineOverlay) {
  inlinePlayBtn.addEventListener("click", () => {
    if (filmDialogVideo && !filmDialogVideo.paused) filmDialogVideo.pause();
    inlineVideo.controls = true;
    inlineOverlay.classList.add("is-hidden");
    inlineVideo.play().catch(() => {});
  });
  inlineVideo.addEventListener("ended", () => {
    inlineOverlay.classList.remove("is-hidden");
  });
}

if (filmDialog && filmDialogVideo) {
  const closeFilm = () => {
    filmDialogVideo.pause();
    if (filmDialog.open) filmDialog.close();
  };

  filmOpenBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      if (inlineVideo && !inlineVideo.paused) inlineVideo.pause();
      if (!filmDialog.open) filmDialog.showModal();
      filmDialogVideo.play().catch(() => {});
    });
  });

  if (filmCloseBtn) filmCloseBtn.addEventListener("click", closeFilm);
  filmDialog.addEventListener("close", () => filmDialogVideo.pause());
  filmDialog.addEventListener("click", (event) => {
    // Clicking the backdrop outside the dialog box closes it cleanly
    if (event.target === filmDialog) closeFilm();
  });
}
