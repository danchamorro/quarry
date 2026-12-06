if (!window.matchMedia("(prefers-reduced-motion: reduce)").matches) {
  document.documentElement.classList.add("motion");
  setTimeout(function () {
    document.documentElement.classList.add("hero-entered");
  }, 1200);
}
