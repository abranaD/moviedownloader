export async function config() {
  const { port = 7878, token = "" } = await chrome.storage.local.get(["port", "token"]);
  return { base: `http://127.0.0.1:${port}`, port, token };
}
export async function api(path, body) {
  const { base, token } = await config();
  if (!token) throw Object.assign(new Error("Connect the extension to the desktop app first"), { setup: true });
  let r;
  try {
    r = await fetch(base + "/api" + path, {
      method: body ? "POST" : "GET",
      headers: { Authorization: "Bearer " + token, ...(body && { "Content-Type": "application/json" }) },
      body: body && JSON.stringify(body),
    });
  } catch { throw new Error("The CineVault desktop app is not running"); }
  const d = await r.json().catch(() => ({ error: "Unexpected answer from the desktop app" }));
  if (!r.ok) throw Object.assign(new Error(d.error), d, { setup: r.status === 401 });
  return d;
}
export async function dashboard(go) {
  const { base } = await config();
  const { code } = await api("/code", {});
  return chrome.tabs.create({ url: `${base}/#code=${code}&go=${encodeURIComponent(go)}` });
}
