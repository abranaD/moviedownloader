import { api, dashboard } from "./api.js";
const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...kids) => { const e = Object.assign(document.createElement(tag), props); e.append(...kids.flat().filter(Boolean)); return e; };
const text = (cls, t) => el("p", { className: cls, textContent: t });
const say = (t, bad) => $("status").replaceChildren(text(bad ? "bad" : "dim", t));
const busy = (fn) => async (e) => { e.preventDefault(); const b = e.submitter || e.currentTarget; b.disabled = true; try { await fn(); } catch (x) { say(x.message, true); } finally { b.disabled = false; } };
const langs = new Intl.DisplayNames(["en"], { type: "language" });
const lang = (c) => { try { return c && c !== "und" ? langs.of(c) : "Unknown language"; } catch { return c; } };
const size = (n) => n == null ? "unknown size" : n >= 1e9 ? (n / 1e9).toFixed(1) + " GB" : (n / 1e6).toFixed(0) + " MB";

$("dash").onclick = () => dashboard("home");
$("opts").onclick = () => chrome.runtime.openOptionsPage();
$("find").onsubmit = (e) => { e.preventDefault(); dashboard("ask/" + encodeURIComponent("Where can I watch " + $("q").value)); };

const wanted = Number(new URLSearchParams(location.search).get("tab"));
const tab = wanted ? await chrome.tabs.get(wanted) : (await chrome.tabs.query({ active: true, currentWindow: true }))[0];

function siteForm(host, then) {
  const ok = el("input", { type: "checkbox", required: true });
  return el("form", { className: "card", onsubmit: busy(async () => { await api("/sources", { host, rights_confirmed: ok.checked }); say(host + " was added"); await then(); }) },
    text("", `${host} is not on your authorized sources list.`), el("label", {}, ok, " I have the right to download from this site"), el("button", { className: "main", textContent: "Add this site" }));
}

async function details(m, page, card) {
  const again = () => details(m, page, card);
  card.replaceChildren(text("dim", "Reading the file…"));
  const host = new URL(m.url).hostname;
  const state = await api("/sources/" + encodeURIComponent(host));
  if (!state.blocked && !state.authorized) return card.replaceChildren(siteForm(host, again));
  let info;
  try { info = await api("/inspect", { url: m.url, page_url: page.page }); }
  catch (e) { return card.replaceChildren(text("", m.label), text("bad", e.message)); }
  const tracks = info.media?.tracks || [], v = tracks.find((t) => t.kind === "video");
  const audio = info.kind === "stream" ? info.audio : tracks.filter((t) => t.kind === "audio");
  const codes = [...new Set(audio.map((a) => a.language).filter(Boolean))];
  const box = (label, value) => { const i = el("input", { type: "checkbox", checked: true, value }); return { i, e: el("label", {}, i, " " + label) }; };
  const a = codes.length > 1 ? codes.map((c) => box("Audio: " + lang(c), c)) : [];
  const s = page.subtitles.map((x) => box("Subtitles: " + lang(x.language), x.url));
  const q = info.variants?.length ? el("select", { ariaLabel: "Quality" }, info.variants.map((x) => el("option", { value: x.height ?? "", textContent: `${x.height ? x.height + "p" : "Unknown resolution"}, about ${size(x.estimated_size)}` }))) : null;
  const title = el("input", { value: page.title || info.release?.title || m.label, required: true });
  const send = (force) => {
    const keep = a.filter((x) => x.i.checked).map((x) => x.i.value);
    if (a.length && !keep.length) throw new Error("Choose at least one audio language");
    return api("/downloads", { url: m.url, page_url: page.page, title: title.value, height: Number(q?.value) || null, audio: keep.length === codes.length ? [] : keep,
      subtitles: page.subtitles.filter((_, i) => s[i].i.checked).map((x) => ({ url: x.url, language: x.language })), force });
  };
  card.replaceChildren(el("form", { onsubmit: busy(async () => {
    try { await send(false); } catch (e) { if (!e.duplicate || !confirm("You already have this download. Download another copy?")) throw e; await send(true); }
    card.replaceChildren(text("", "Added to downloads.")); await jobs();
  }) }, text("dim", info.kind === "stream" ? "Stream" : [v && `${v.width}×${v.height} ${v.codec}`, v?.hdr && "HDR", size(info.size)].filter(Boolean).join(" · ")),
    el("label", {}, "Title", title), q, a.map((x) => x.e), s.map((x) => x.e), el("button", { className: "main", textContent: "Download" })));
}

async function overlayToggle() {
  const u = new URL(tab.url), origin = `${u.protocol}//${u.hostname}/*`, id = "overlay-" + u.hostname;
  const on = (await chrome.scripting.getRegisteredContentScripts({ ids: [id] })).length > 0;
  const c = el("input", { type: "checkbox", checked: on });
  c.onchange = async () => {
    try {
      if (c.checked) {
        if (!await chrome.permissions.request({ origins: [origin] })) return void (c.checked = false);
        await chrome.scripting.registerContentScripts([{ id, matches: [origin], js: ["overlay.js"], runAt: "document_idle" }]);
        await chrome.scripting.executeScript({ target: { tabId: tab.id }, files: ["overlay.js"] });
      } else {
        await chrome.scripting.unregisterContentScripts({ ids: [id] });
        await chrome.permissions.remove({ origins: [origin] });
      }
    } catch (e) { say(e.message, true); }
  };
  return el("label", { className: "dim" }, c, ` Show the download button on ${u.hostname}`);
}

async function jobs() {
  const list = (await api("/downloads")).filter((j) => ["running", "queued", "paused"].includes(j.status)).slice(0, 5);
  $("jobs").replaceChildren(...(list.length ? list.map((j) => {
    const p = el("progress", { max: 100 });
    if (j.total) p.value = j.downloaded / j.total * 100;
    const a = j.status === "paused" ? "resume" : "pause";
    return el("div", { className: "card" }, el("div", { className: "row" }, el("span", { className: "grow", textContent: j.title || "Video" }),
      el("button", { textContent: a === "resume" ? "Resume" : "Pause", onclick: busy(async () => { await api(`/downloads/${j.id}/${a}`, {}); await jobs(); }) })), p, text("dim", j.speed ? size(j.speed) + "/s" : j.status));
  }) : [text("dim", "No active downloads.")]));
}

async function page() {
  if (!/^https?:/.test(tab?.url || "")) return $("media").replaceChildren(text("dim", "This page cannot be checked."));
  const [r] = await chrome.scripting.executeScript({ target: { tabId: tab.id }, files: ["detect.js"] });
  const p = r.result;
  $("q").value = p.title;
  if ((await api("/sources/" + encodeURIComponent(new URL(tab.url).hostname))).blocked) {
    return $("media").replaceChildren(text("", "CineVault does not download from this site. Use “Where to watch” above to find the film on a licensed service."));
  }
  const cards = p.media.map((m) => {
    const c = el("div", { className: "card" });
    c.append(text("", m.label), el("button", { className: "main", textContent: "Choose quality and audio", onclick: busy(() => details(m, p, c)) }));
    return c;
  });
  $("media").replaceChildren(...(cards.length ? cards : [text("dim", p.playerOnly ? "This page plays video through a protected or streaming player, with no file to download." : "No downloadable video found.")]), await overlayToggle());
}

try { await api("/status"); await Promise.all([page(), jobs()]); setInterval(() => jobs().catch(() => {}), 2000); }
catch (e) { say(e.message, true); $("media").replaceChildren(); if (e.setup) $("status").append(el("button", { className: "main", textContent: "Connect", onclick: () => chrome.runtime.openOptionsPage() })); }
