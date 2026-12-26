// Floating button on sites where the user turned it on.
(() => {
  if (window.top !== window || document.getElementById("cinevault-button")) return;
  const host = document.createElement("div");
  host.id = "cinevault-button";
  const root = host.attachShadow({ mode: "closed" });
  const b = document.createElement("button");
  b.style.cssText = "all:initial;position:fixed;right:20px;bottom:20px;z-index:2147483647;background:#6d3df0;color:#fff;font:600 14px system-ui;padding:11px 16px;border-radius:12px;cursor:pointer;box-shadow:0 4px 18px #0008";
  root.append(b);
  let count = 0;
  const check = () => chrome.runtime.sendMessage({ type: "scan" }, (r) => {
    if (chrome.runtime.lastError || !r) return;
    count = r.count;
    b.textContent = `Download with CineVault (${count})`;
    if (count && !host.isConnected) document.documentElement.append(host);
    if (!count) host.remove();
  });
  b.addEventListener("click", (e) => { if (e.isTrusted) chrome.runtime.sendMessage({ type: "open" }); });
  check();
  // Pages often add the player late.
  let timer;
  new MutationObserver(() => { clearTimeout(timer); timer = setTimeout(check, 1500); }).observe(document.documentElement, { childList: true, subtree: true });
})();
