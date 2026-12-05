(() => {
  const supportsPopover = "popover" in HTMLElement.prototype;
  const header = document.querySelector(".site-header");
  const inner = header?.querySelector(".header-inner");
  const menu = document.getElementById("site-menu");
  const menuButton = header?.querySelector(".menu-button");

  if (header && inner && menu) {
    let lastWidth = 0;

    const setFallbackOpen = (open) => {
      menu.classList.toggle(":popover-open", open);
      if (menuButton) {
        menuButton.setAttribute("aria-expanded", String(open));
      }
    };

    if (!supportsPopover && menuButton) {
      menuButton.setAttribute("aria-expanded", "false");
      menuButton.addEventListener("click", () => {
        setFallbackOpen(!menu.classList.contains(":popover-open"));
      });
      document.addEventListener("keydown", (event) => {
        if (event.key === "Escape" && menu.classList.contains(":popover-open")) {
          setFallbackOpen(false);
          menuButton.focus();
        }
      });
    }

    const updateNavLayout = (force = false) => {
      const currentWidth = header.clientWidth;
      const isWide = header.classList.contains("is-wide");

      if (!force && !isWide && currentWidth <= lastWidth) {
        lastWidth = currentWidth;
        return;
      }
      lastWidth = currentWidth;

      const wasOpen =
        !isWide &&
        (supportsPopover
          ? menu.matches(":popover-open")
          : menu.classList.contains(":popover-open"));
      header.classList.add("is-measuring");
      header.classList.add("is-wide");
      menu.removeAttribute("popover");
      if (!supportsPopover) {
        setFallbackOpen(false);
      }

      const fits = inner.scrollWidth <= inner.clientWidth + 1;

      if (!fits) {
        header.classList.remove("is-wide");
        menu.setAttribute("popover", "auto");
        if (wasOpen) {
          if (supportsPopover && typeof menu.showPopover === "function") {
            try {
              menu.showPopover();
            } catch {
              /* ignore if top layer unavailable */
            }
          } else {
            setFallbackOpen(true);
          }
        } else if (!supportsPopover) {
          setFallbackOpen(false);
        }
      }

      requestAnimationFrame(() => {
        header.classList.remove("is-measuring");
      });
    };

    menu.addEventListener("click", (event) => {
      const link = event.target instanceof Element ? event.target.closest('a[href^="#"]') : null;
      if (!link || header.classList.contains("is-wide")) return;
      if (supportsPopover && menu.matches(":popover-open") && typeof menu.hidePopover === "function") {
        try {
          menu.hidePopover();
        } catch {
          /* ignore if already closed */
        }
      } else if (!supportsPopover) {
        setFallbackOpen(false);
      }
    });

    if ("ResizeObserver" in window) {
      const ro = new ResizeObserver(() => updateNavLayout(false));
      ro.observe(header);
      ro.observe(menu);
    } else {
      window.addEventListener("resize", () => updateNavLayout(false));
    }
    window.addEventListener("load", () => updateNavLayout(true));
    if (document.fonts?.ready) {
      document.fonts.ready.then(() => updateNavLayout(true));
    }
    updateNavLayout(true);
  }

  // Screenshot stage switcher (progressive enhancement)
  const stages = document.querySelectorAll("[data-stage]");
  stages.forEach((stage) => {
    const buttons = stage.querySelectorAll("[data-stage-target]");
    const panels = stage.querySelectorAll("[data-stage-panel]");
    const meta = stage.querySelector("[data-stage-meta]");

    buttons.forEach((btn) => {
      btn.addEventListener("click", () => {
        const target = btn.getAttribute("data-stage-target");
        buttons.forEach((b) => {
          b.setAttribute("aria-pressed", String(b === btn));
        });
        panels.forEach((panel) => {
          const active = panel.getAttribute("data-stage-panel") === target;
          panel.hidden = !active;
        });
        const label = btn.getAttribute("data-stage-label");
        if (meta && label) {
          meta.textContent = label;
        }
      });
    });
  });

  // Accessible copy-to-clipboard buttons with live region announcement
  const liveRegion = document.getElementById("copy-status");
  document.querySelectorAll("[data-copy-target]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const targetId = btn.getAttribute("data-copy-target");
      const source = targetId ? document.getElementById(targetId) : null;
      if (!source) return;

      const text = source.textContent?.trim() || "";
      if (!text) return;

      try {
        await navigator.clipboard.writeText(text);
        const original = btn.dataset.originalLabel || btn.textContent.trim();
        btn.dataset.originalLabel = original;
        btn.textContent = "Copied";
        btn.setAttribute("data-copied", "true");
        if (liveRegion) {
          liveRegion.textContent = "Command copied to clipboard.";
        }
        window.setTimeout(() => {
          btn.textContent = original;
          btn.removeAttribute("data-copied");
        }, 2000);
      } catch {
        if (liveRegion) {
          liveRegion.textContent = "Copy failed. Select the command text manually.";
        }
      }
    });
  });
})();
