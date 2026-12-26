const $ = (id) => document.getElementById(id);
const main = $("main"), dialog = $("dialog");

// Builds elements from text and properties only. Catalog text is never parsed as HTML.
function h(tag, props, ...kids) {
  const [name, ...cls] = tag.split(".");
  const el = document.createElement(name);
  if (cls.length) el.className = cls.join(" ");
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k in el && !k.startsWith("aria")) el[k] = v;
    else el.setAttribute(k, v);
  }
  el.append(...kids.flat(Infinity).filter((k) => k != null && k !== false && k !== ""));
  return el;
}
const web = (u) => (/^https?:\/\//i.test(u || "") ? u : null);
const link = (u, text) => web(u) && h("a", { href: u, target: "_blank", rel: "noopener noreferrer" }, text);

// --- connection ---
const start = new URLSearchParams(location.hash.slice(1));
// Opens the dashboard with a single-use code, so the token never appears in a URL.
async function signIn() {
  if (!start.has("code")) return;
  history.replaceState(null, "", "#" + (start.get("go") || "home"));
  try { localStorage.token = (await api("/login", { code: start.get("code") })).token; }
  catch { /* an already connected dashboard keeps working; others ask for the token */ }
}
const decode = (s) => { try { return decodeURIComponent(s); } catch { return s; } };
async function api(path, body, method) {
  let r;
  try {
    r = await fetch("/api" + path, {
      method: method || (body ? "POST" : "GET"),
      headers: { Authorization: "Bearer " + (localStorage.token || ""), ...(body && { "Content-Type": "application/json" }) },
      body: body && JSON.stringify(body),
    });
  } catch { throw new Error("CineVault is not running. Start the desktop app and try again"); }
  const data = await r.json().catch(() => ({ error: "The request was not understood" }));
  if (!r.ok) throw Object.assign(new Error(data.error), data, { code: r.status });
  return data;
}

// --- helpers ---
let toastTimer;
function toast(msg) {
  $("toast").textContent = msg;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => ($("toast").textContent = ""), 5000);
}
const run = (fn) => async (e) => {
  e?.preventDefault?.();
  const b = e?.submitter || e?.currentTarget;
  if (b) b.disabled = true;
  try { await fn(e); } catch (err) { toast(err.message); } finally { if (b) b.disabled = false; }
};
function size(n) {
  if (n == null) return "Unknown size";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1000 && i < 4) { n /= 1000; i++; }
  return n.toFixed(i > 1 && n < 100 ? 1 : 0) + " " + u[i];
}
const time = (s) => s >= 3600 ? `${Math.floor(s / 3600)} h ${Math.floor(s / 60) % 60} min` : s >= 60 ? `${Math.floor(s / 60)} min` : `${s} s`;
const quality = (p) => ({ 4320: "8K (4320p)", 2160: "4K (2160p)", 1440: "1440p QHD", 1080: "1080p Full HD", 720: "720p HD" })[p] || (p ? p + "p" : "Unknown resolution");
const langNames = new Intl.DisplayNames(["en"], { type: "language" });
function lang(c) {
  if (!c || c === "und") return "Unknown language";
  try { return langNames.of(c); } catch { return c; }
}
const empty = (t) => h("p.dim", {}, t);
const field = (label, input) => h("label.field", {}, h("span", {}, label), input);
const check = (label, value, checked) => { const i = h("input", { type: "checkbox", value, checked }); return { i, el: h("label.opt", {}, i, h("span", {}, label)) }; };
const go = (...p) => (location.hash = p.map(encodeURIComponent).join("/"));

function poster(i) {
  const blank = () => h("div.poster", {}, i.title);
  if (!web(i.poster)) return blank();
  const img = h("img.poster", { src: i.poster, alt: "", loading: "lazy" });
  img.addEventListener("error", () => img.replaceWith(blank()));
  return img;
}
const tile = (i) => h("a.tile", { href: `#title/${encodeURIComponent(i.provider)}/${encodeURIComponent(i.id)}`, title: i.title },
  poster(i), h("h3", {}, i.title),
  h("div.small.dim", {}, [i.year, i.rating && `★ ${i.rating}`].filter(Boolean).join(" · ")),
  i.reason && h("div.small.dim", {}, i.reason));
const shelf = (g, cls = "div.strip") => [h("h2", {}, g.name), g.error ? h("p.bad", {}, g.error) : g.items.length ? h(cls, {}, g.items.map(tile)) : empty("Nothing found.")];
const needKey = () => h("p.dim", {}, "Add a free TMDB key in ", h("a", { href: "#settings" }, "Settings"), " to see current films and where to watch them.");
const askForm = () => {
  const q = h("input.grow", { placeholder: "Movies similar to Inception, best mystery after 2020…", "aria-label": "Ask the movie assistant", required: true, maxLength: 500 });
  return h("form.row", { onsubmit: (e) => { e.preventDefault(); go("ask", q.value); } }, q, h("button.main", {}, "Ask"));
};

// --- downloads ---
let watch = null;
function jobCard(j, reload) {
  const act = (label, action, cls = "") => h("button" + cls, { onclick: run(async () => { await api(`/downloads/${j.id}/${action}`, {}); await reload(); }) }, label);
  const later = j.status === "queued" && j.start_at * 1000 > Date.now();
  const label = later ? "Scheduled for " + new Date(j.start_at * 1000).toLocaleString()
    : { queued: "Waiting", running: j.stage || "Starting", paused: "Paused", done: j.file_exists ? "Finished" : "File moved or deleted", failed: "Failed", canceled: "Canceled" }[j.status];
  const pct = j.total ? Math.min(100, (j.downloaded / j.total) * 100) : 0;
  const v = j.media?.tracks.find((t) => t.kind === "video");
  const audio = [...new Set((j.media?.tracks || []).filter((t) => t.kind === "audio" && t.language).map((t) => lang(t.language)))];
  const facts = j.status === "done"
    ? [size(j.downloaded), v && `${v.width}×${v.height} ${v.codec}`, v?.hdr && "HDR", audio.length > 1 ? "Dual audio: " + audio.join(", ") : audio[0]]
    : [size(j.downloaded) + (j.total ? " of " + size(j.total) : ""), j.speed > 0 && size(j.speed) + "/s", j.eta != null && time(j.eta) + " left"];
  return h("div.card", {},
    h("div.row", {}, h("h3.grow", {}, j.title || decode(j.url.split("/").pop().split("?")[0]), j.year ? ` (${j.year})` : "", j.episode ? ` S${j.season ?? 1}E${j.episode}` : ""),
      h("span.small." + ({ failed: "bad", done: "good" }[j.status] || "dim"), {}, label)),
    ["running", "paused"].includes(j.status) && h("progress", { max: 100, "aria-label": "Progress", ...(j.total ? { value: pct } : {}) }),
    h("p.small.dim", {}, facts.filter(Boolean).join(" · ")),
    j.error && h("p.small.bad", {}, j.error), j.warnings.map((w) => h("p.small.bad", {}, w)),
    h("div.row", {},
      j.status === "done" && j.file_exists && [act("Play", "open", ".main"), h("button", { onclick: () => preview(j) }, "Preview here"), act("Show in folder", "folder")],
      ["queued", "running"].includes(j.status) && act("Pause", "pause"),
      j.status === "paused" && act("Resume", "resume", ".main"),
      later && h("button", { onclick: run(async () => { await api(`/downloads/${j.id}/pause`, {}); await api(`/downloads/${j.id}/resume`, {}); await reload(); }) }, "Start now"),
      ["failed", "canceled"].includes(j.status) && act("Retry", "resume", ".main"),
      ["queued", "running", "paused", "failed"].includes(j.status) && act("Cancel", "cancel"),
      ["done", "failed", "canceled"].includes(j.status) && act("Remove from list", "remove")));
}
function preview(j) {
  const v = h("video", { controls: true, autoplay: true, src: `/api/files/${j.id}?token=${encodeURIComponent(localStorage.token)}` });
  const note = h("p.small.dim", {}, "Browsers cannot play every format. If this stays black, use Play.");
  open(h("h2", {}, j.title), v, note);
  dialog.addEventListener("close", () => { v.pause(); v.removeAttribute("src"); v.load(); }, { once: true });
}
function open(...kids) {
  dialog.replaceChildren(...kids.filter(Boolean), h("div.row", {}, h("button", { onclick: () => dialog.close() }, "Close")));
  if (!dialog.open) dialog.showModal();
}

// Shows what a link really contains, then starts the download.
async function choose(base, subs = [], page) {
  open(h("h2", {}, "Reading the file…"));
  let info;
  try { info = await api("/inspect", { url: base.url, page_url: page }); }
  catch (e) {
    const host = (() => { try { return new URL(base.url).hostname; } catch { return ""; } })();
    const state = host && await api("/sources/" + encodeURIComponent(host)).catch(() => null);
    return open(h("h2", {}, "This can't be downloaded yet"), h("p", {}, e.message + "."),
      state && !state.blocked && !state.authorized && authorize(host, () => choose(base, subs, page)));
  }
  const rel = info.release || {};
  const title = h("input", { value: base.title || rel.title || "", required: true });
  const year = h("input", { type: "number", min: 1870, max: 2100, value: base.year || rel.year || "" });
  const season = h("input", { type: "number", min: 0, max: 99, value: rel.season ?? "" });
  const episode = h("input", { type: "number", min: 0, max: 999, value: rel.episode ?? "" });
  const when = h("input", { type: "datetime-local" });
  const tracks = info.media?.tracks || [];
  const video = tracks.find((t) => t.kind === "video");
  const audio = info.kind === "stream" ? info.audio : tracks.filter((t) => t.kind === "audio");
  const langs = [...new Set(audio.map((a) => a.language).filter(Boolean))];
  const audioBoxes = langs.length > 1 ? langs.map((l) => check(lang(l), l, true)) : [];
  const subBoxes = subs.map((s) => check(`${lang(s.language)} (${s.name})`, s.url, true));
  const variants = (info.variants || []).map((v, n) => {
    const i = h("input", { type: "radio", name: "q", value: v.height ?? "", checked: n === 0 });
    const facts = [quality(v.height), "about " + size(v.estimated_size), v.fps && v.fps + " fps", v.hdr && "HDR", v.codecs];
    return { i, el: h("label.opt", {}, i, h("span", {}, facts.filter(Boolean).join(" · "))) };
  });
  const send = async (force) => {
    const picked = audioBoxes.filter((b) => b.i.checked).map((b) => b.i.value);
    if (audioBoxes.length && !picked.length) throw new Error("Choose at least one audio language");
    const n = (i) => (i.value === "" ? null : Number(i.value));
    await api("/downloads", {
      url: base.url, page_url: page, sha1: base.sha1, poster: base.poster, title: title.value, year: n(year), season: n(season), episode: n(episode),
      height: Number(variants.find((v) => v.i.checked)?.i.value) || null,
      audio: picked.length === langs.length ? [] : picked,
      subtitles: subs.filter((_, k) => subBoxes[k].i.checked).map((s) => ({ url: s.url, language: s.language })),
      start_at: when.value ? Math.floor(new Date(when.value) / 1000) : null, force,
    });
    dialog.close(); toast("Added to downloads"); badge();
  };
  open(h("form", { onsubmit: run(async () => {
      try { await send(false); } catch (e) { if (e.duplicate && confirm("You already have this download. Download another copy?")) await send(true); else throw e; }
    }) },
    h("h2", {}, "Download"),
    info.kind === "file" && h("p.dim", {}, [size(info.size), video && `${video.width}×${video.height}`, video?.codec, video?.fps && video.fps + " fps", video?.hdr && "HDR", info.media?.dual_audio && "Dual audio", !info.resumable && "Cannot be paused and resumed"].filter(Boolean).join(" · ")),
    info.note && h("p.small.dim", {}, "Track details are not available: " + info.note),
    variants.length > 0 && h("fieldset", {}, h("legend", {}, "Quality"), variants.map((v) => v.el)),
    audioBoxes.length ? h("fieldset", {}, h("legend", {}, "Audio to keep"), audioBoxes.map((b) => b.el)) : audio.length > 0 && h("p.dim", {}, "Audio: " + (langs.map(lang).join(", ") || "language not labeled")),
    tracks.some((t) => t.kind === "subtitle") && h("p.dim", {}, "Built-in subtitles: " + tracks.filter((t) => t.kind === "subtitle").map((t) => lang(t.language)).join(", ")),
    subBoxes.length > 0 && h("fieldset", {}, h("legend", {}, "Subtitle files"), subBoxes.map((b) => b.el)),
    field("Title", title), h("div.row", {}, field("Year", year), field("Season (shows only)", season), field("Episode", episode)),
    field("Start later (optional)", when),
    h("p", {}, h("button.main", {}, "Download"))));
}
function authorize(host, then) {
  const c = check(`I have the right to download from ${host}`, "", false);
  return h("form", { onsubmit: run(async () => { await api("/sources", { host, rights_confirmed: c.i.checked }); toast(host + " was added"); await then(); }) }, c.el, h("p", {}, h("button.main", {}, "Add this site")));
}
const linkForm = () => {
  const u = h("input.grow", { type: "url", required: true, placeholder: "Paste a video or .m3u8 link", "aria-label": "Video link" });
  return h("form.row", { onsubmit: run(() => choose({ url: u.value.trim() })) }, u, h("button.main", {}, "Check link"));
};
// Redraws when something changed, and puts keyboard focus back where it was.
function live(box, draw) {
  let last;
  const tick = async () => {
    const jobs = await api("/downloads"), now = JSON.stringify(jobs);
    if (now === last) return;
    last = now;
    const at = [...box.querySelectorAll("button")].indexOf(document.activeElement);
    box.replaceChildren(...[draw(jobs, tick)].flat(Infinity).filter(Boolean));
    if (at >= 0) box.querySelectorAll("button")[at]?.focus();
  };
  watch = tick;
  return tick();
}

// --- pages ---
const pages = {
  async home(root) {
    const stats = h("div.stats"), box = h("div"), rec = h("div", {}, empty("Loading…"));
    root.append(h("h1", {}, "Home"), stats, askForm(), h("h2", {}, "Active downloads"), box, rec);
    const s = await api("/status");
    if (!s.ffmpeg) stats.before(h("p.bad", {}, "FFmpeg is not installed. Track details, audio selection and stream downloads need it."));
    await live(box, (jobs, f) => {
      const on = jobs.filter((j) => ["running", "queued", "paused"].includes(j.status)), done = jobs.filter((j) => j.status === "done");
      const stat = (n, l) => h("div.card", {}, h("b", {}, n), h("span.dim", {}, l));
      stats.replaceChildren(stat(jobs.filter((j) => j.status === "running").length, "Active downloads"), stat(size(jobs.reduce((a, j) => a + j.speed, 0)) + "/s", "Speed"), stat(done.length, "Finished"), stat(size(done.reduce((a, j) => a + j.downloaded, 0)), "Total downloaded"));
      return on.length ? on.map((j) => jobCard(j, f)) : empty("No active downloads.");
    });
    const [saved, forYou] = await Promise.all([api("/saved"), api("/recommend").catch(() => [])]);
    rec.replaceChildren(...[forYou.length && shelf({ name: "Recommended for you", items: forYou }), saved.length ? shelf({ name: "Saved", items: saved.map((x) => x.item) }) : [h("h2", {}, "Saved"), empty("Films you save appear here and shape your recommendations.")]].flat(Infinity).filter(Boolean));
  },
  async discover(root) {
    root.append(h("h1", {}, "Discover"));
    const wait = empty("Loading…"); root.append(wait);
    const d = await api("/discover");
    wait.replaceWith(...[!d.tmdb && needKey(), d.rows.map((r) => shelf(r))].flat(Infinity).filter(Boolean));
  },
  async search(root, q = "") {
    const i = h("input.grow", { value: q, placeholder: "Movie or show title", "aria-label": "Title", required: true });
    root.append(h("h1", {}, "Search"), h("form.row", { onsubmit: (e) => { e.preventDefault(); go("search", i.value); } }, i, h("button.main", {}, "Search")));
    if (!q) return i.focus();
    const wait = empty("Searching…"); root.append(wait);
    const r = await api("/search?q=" + encodeURIComponent(q));
    wait.replaceWith(...[!r.tmdb && needKey(), r.groups.map((g) => shelf(g, "div.grid")), h("p", {}, link("https://www.justwatch.com/us/search?q=" + encodeURIComponent(q), "Search JustWatch for this title"))].flat(Infinity).filter(Boolean));
  },
  async title(root, provider, id) {
    const wait = empty("Loading…"); root.append(wait);
    const d = await api(`/title/${encodeURIComponent(provider)}/${encodeURIComponent(id)}`);
    const item = Object.fromEntries(["provider", "id", "title", "year", "overview", "poster", "genres", "rating", "language", "reason"].map((k) => [k, d[k]]));
    const s = { watch_later: false, favorite: false, watched: false, ...d.saved, item };
    const mark = (k, label) => h("button", { "aria-pressed": String(s[k]), onclick: async (e) => {
      const b = e.currentTarget; s[k] = !s[k];
      try { await api("/saved", s); b.setAttribute("aria-pressed", String(s[k])); } catch (err) { s[k] = !s[k]; toast(err.message); }
    } }, label);
    const rows = d.sources.map((x) => h("tr", {}, h("td", {}, x.provider), h("td", {}, x.availability), h("td", {}, x.quality || "Not reported"), h("td", {}, x.audio || "Not reported"), h("td", {}, x.subtitles || "Not reported"),
      h("td", {}, x.open ? h("a", { href: `#title/${x.open.provider}/${encodeURIComponent(x.open.id)}` }, "Open") : link(x.link, "Visit"))));
    wait.replaceWith(h("div.detail", {}, poster(d), h("div", {},
      h("h1", {}, d.title, d.year ? ` (${d.year})` : ""),
      h("p.dim", {}, [d.rating && `★ ${d.rating} on TMDB`, d.runtime, d.genres.join(", "), d.language && "Language: " + lang(d.language)].filter(Boolean).join(" · ")),
      h("p", {}, d.overview), d.people.length > 0 && h("p.dim", {}, d.people.join(", ")),
      d.license && h("p.dim", {}, "License: ", link(d.license, d.license) || d.license),
      h("div.row", {}, mark("watch_later", "Watch later"), mark("favorite", "Favorite"), mark("watched", "Watched"), link(d.trailer, "Trailer"), link(d.link, "Source page")),
      h("h2", {}, "Where to get it", provider === "tmdb" ? ` in ${d.region}` : ""),
      rows.length ? h("div.scroll", {}, h("table", {}, h("thead", {}, h("tr", {}, ["Provider", "Availability", "Quality", "Audio", "Subtitles", ""].map((t) => h("th", {}, t)))), h("tbody", {}, rows))) : empty("No provider is listed for your region. You can change the region in Settings."),
      provider === "tmdb" && h("p.small.dim", {}, "Availability data from JustWatch. This product uses the TMDB API but is not endorsed or certified by TMDB."),
      d.files.length > 0 && [h("h2", {}, "Download"), h("p.small.dim", {}, "Check the license or the source page if you are unsure of the film's rights in your country."), d.files.map((f) => h("div.card", {}, h("div.row", {},
        h("div.grow", {}, h("h3", {}, quality(f.height)), h("div.small.dim", {}, [f.format, size(f.size), f.original && "Original upload"].filter(Boolean).join(" · "))),
        h("button.main", { onclick: run(() => choose({ url: f.url, title: d.title, year: d.year, sha1: f.sha1, poster: d.poster }, d.subtitles)) }, "Download"))))],
      d.similar.length > 0 && shelf({ name: "Similar", items: d.similar }))));
  },
  async downloads(root) {
    const box = h("div");
    root.append(h("h1", {}, "Downloads"), linkForm(), h("h2", {}, "Queue and history"), box);
    await live(box, (jobs, f) => (jobs.length ? jobs.map((j) => jobCard(j, f)) : empty("Nothing here yet. Paste a link above, or find a film in Discover.")));
  },
  async library(root, tab = "movies") {
    const tabs = { movies: "Movies", shows: "TV shows", active: "Downloading", watch_later: "Watch later", favorite: "Favorites", watched: "Watched", failed: "Failed" };
    const box = h("div");
    root.append(h("h1", {}, "Movie library"), h("p.row", {}, Object.entries(tabs).map(([k, l]) => h("button", { "aria-pressed": String(k === tab), onclick: () => go("library", k) }, l))), box);
    if (["watch_later", "favorite", "watched"].includes(tab)) {
      const items = (await api("/saved")).filter((s) => s[tab]).map((s) => s.item);
      return box.append(items.length ? h("div.grid", {}, items.map(tile)) : empty("Open a title and mark it to add it here."));
    }
    const pick = { movies: (j) => j.status === "done" && j.episode == null, shows: (j) => j.status === "done" && j.episode != null, active: (j) => ["running", "queued", "paused"].includes(j.status), failed: (j) => j.status === "failed" }[tab] || (() => false);
    await live(box, (jobs, f) => { const l = jobs.filter(pick); return l.length ? l.map((j) => jobCard(j, f)) : empty("Nothing here yet."); });
  },
  async subtitles(root, id) {
    root.append(h("h1", {}, "Subtitles"));
    const jobs = (await api("/downloads")).filter((j) => j.status === "done" && j.file_exists);
    if (!jobs.length) return root.append(empty("Download a film first. Its subtitles can then be managed here."));
    const j = jobs.find((x) => x.id == id) || jobs[0];
    root.append(field("Film", h("select", { onchange: (e) => go("subtitles", e.target.value) }, jobs.map((x) => h("option", { value: x.id, selected: x === j }, x.title + (x.episode ? ` S${x.season}E${x.episode}` : ""))))));
    const box = h("div"); root.append(box);
    const edit = (body, msg) => run(async () => { draw(await api("/subtitles/" + j.id, body())); toast(msg); });
    const draw = (s) => box.replaceChildren(
      h("h2", {}, "Files"), ...(s.files.length ? s.files.map((f) => {
        const ms = h("input", { type: "number", step: 0.1, value: 0, "aria-label": "Delay in seconds" });
        return h("div.card", {}, h("h3", {}, f), h("p.small.dim", {}, "Positive numbers show subtitles later, negative ones earlier."), h("div.row", {}, ms, "seconds",
          h("button", { onclick: edit(() => ({ action: "shift", file: f, ms: Math.round(ms.value * 1000) }), "Timing changed") }, "Change timing"),
          ["srt", "vtt"].filter((x) => !f.endsWith(x)).map((x) => h("button", { onclick: edit(() => ({ action: "convert", file: f, to: x }), "Converted") }, "Save as " + x.toUpperCase()))));
      }) : [empty("No subtitle files next to this film.")]),
      h("h2", {}, "Inside the video"), ...(s.embedded.length ? s.embedded.map((t) => h("div.card.row", {}, h("span.grow", {}, `${lang(t.language)} (${t.codec})`),
        h("button", { onclick: edit(() => ({ action: "extract", track: t.index, language: t.language }), "Saved as a file") }, "Save as file"))) : [empty("This video has no built-in subtitles.")]));
    draw(await api("/subtitles/" + j.id));
    const q = h("input.grow", { value: j.title, "aria-label": "Title", required: true }), out = h("div");
    root.append(h("h2", {}, "Find on OpenSubtitles"), h("form.row", { onsubmit: run(async () => {
      const p = new URLSearchParams({ q: q.value });
      for (const k of ["year", "season", "episode"]) if (j[k] != null) p.set(k, j[k]);
      const r = await api("/subtitles/search?" + p);
      out.replaceChildren(...(r.length ? r.map((x) => h("div.card.row", {}, h("span.grow", {}, `${lang(x.language)}: ${x.release || "Unnamed"}`),
        h("button", { onclick: edit(() => ({ action: "fetch", file_id: x.file_id, language: x.language || "und" }), "Subtitles saved") }, "Save"))) : [empty("No subtitles found in your languages.")]));
    }) }, q, h("button.main", {}, "Search")), out);
  },
  async recommendations(root) {
    root.append(h("h1", {}, "Recommendations"), askForm(), h("p.row", {}, ["Mind-bending thrillers", "Underrated science-fiction movies", "Best mystery movies after 2020", "Feel-good 90s films", "Free public-domain horror"].map((q) => h("button", { onclick: () => go("ask", q) }, q))));
    const wait = empty("Loading…"); root.append(wait);
    const r = await api("/recommend");
    wait.replaceWith(...(r.length ? shelf({ name: "For you", items: r }, "div.grid") : [empty("Mark films as favorite or watched to get personal suggestions.")]));
  },
  async ask(root, q = "") {
    root.append(h("h1", {}, "Movie assistant"), askForm());
    if (!q) return;
    root.querySelector("form input").value = q;
    const wait = empty("Looking…"); root.append(wait);
    const a = await api("/ask", { q });
    if (a.open) return location.replace(`#title/${a.open.provider}/${encodeURIComponent(a.open.id)}`);
    wait.replaceWith(...[h("h2", {}, a.summary), a.notes.map((n) => h("p.dim", {}, n)), a.items.length ? h("div.grid", {}, a.items.map(tile)) : empty("No titles to show.")].flat());
  },
  async settings(root) {
    const s = await api("/settings");
    const f = {
      download_dir: ["Download folder", { value: s.download_dir }], max_active: ["Downloads at once (1–10)", { type: "number", min: 1, max: 10, value: s.max_active }],
      connections: ["Connections per download (1–16)", { type: "number", min: 1, max: 16, value: s.connections }],
      rate_limit_kib: ["Speed limit in KB/s (0 for none)", { type: "number", min: 0, value: s.rate_limit_kib }], max_retries: ["Retries after an interruption", { type: "number", min: 0, max: 50, value: s.max_retries }],
      region: ["Region for streaming availability (such as US, IN, NP)", { value: s.region, pattern: "[A-Za-z]{2}", maxLength: 2 }], subtitle_languages: ["Subtitle languages, separated by commas (such as en, hi, ne)", { value: s.subtitle_languages.join(", ") }],
      tmdb_key: ["TMDB key" + (s.tmdb_key_set ? " (saved; type to replace)" : ""), { type: "password", autocomplete: "off" }], opensubtitles_key: ["OpenSubtitles key" + (s.opensubtitles_key_set ? " (saved; type to replace)" : ""), { type: "password", autocomplete: "off" }],
    };
    const inputs = Object.fromEntries(Object.entries(f).map(([k, [, p]]) => [k, h("input", p)]));
    const save = run(async () => {
      const out = {};
      for (const [k, i] of Object.entries(inputs)) {
        if (k.endsWith("_key")) { if (i.value) out[k] = i.value; }
        else out[k] = k === "subtitle_languages" ? i.value.split(",").map((x) => x.trim()).filter(Boolean) : i.type === "number" ? Number(i.value) : i.value;
      }
      await api("/settings", out); toast("Settings saved"); render();
    });
    const site = h("input", { placeholder: "example.org", required: true });
    const ok = check("I have the right to download from this site", "", false);
    root.append(h("h1", {}, "Settings"), h("form.card", { onsubmit: save }, Object.entries(f).map(([k, [l]]) => field(l, inputs[k])),
      h("p.small.dim", {}, "Free keys: ", link("https://www.themoviedb.org/settings/api", "TMDB"), " and ", link("https://www.opensubtitles.com/consumers", "OpenSubtitles"), "."), h("button.main", {}, "Save")),
      h("h2", {}, "Authorized sources"), h("div.card", {}, h("p.dim", {}, "Always included: " + s.builtin_hosts.join(", ")),
        s.trusted_hosts.map((x) => h("div.row", {}, h("span.grow", {}, x), h("button", { onclick: run(async () => { await api("/sources/" + encodeURIComponent(x), null, "DELETE"); render(); }) }, "Remove"))),
        h("form", { onsubmit: run(async () => { await api("/sources", { host: site.value, rights_confirmed: ok.i.checked }); render(); }) }, field("Add a site", site), ok.el, h("button.main", {}, "Add"))),
      h("h2", {}, "Browser extension"), h("div.card", {}, h("p.dim", {}, "Paste this access token into the extension's options."), h("button", { onclick: run(async () => { await navigator.clipboard.writeText(localStorage.token); toast("Token copied"); }) }, "Copy access token")),
      h("h2", {}, "Privacy"), h("div.card", {}, h("p.dim", {}, "Your library, history and keys stay on this computer. Searches go to the catalogs shown in the results. Keys are stored unencrypted in a file only your account can read.")));
  },
};
const menu = { home: "Home", discover: "Discover", search: "Search", downloads: "Downloads", library: "Movie library", subtitles: "Subtitles", recommendations: "Recommendations", settings: "Settings" };
async function badge() {
  const el = $("count");
  if (el) try { el.textContent = (await api("/status")).active || ""; } catch { el.textContent = ""; }
}
let turn = 0;
async function render() {
  const [name, ...args] = location.hash.slice(1).split("/").map(decode);
  const page = Object.hasOwn(pages, name) ? name : "home", mine = ++turn;
  watch = null;
  if (dialog.open) dialog.close();
  $("nav").replaceChildren(h("strong", {}, "CineVault"), ...Object.entries(menu).map(([k, l]) => h("a", { href: "#" + k, "aria-current": k === page && "page" }, l, k === "downloads" && h("span", { id: "count" }))));
  document.title = (menu[page] || "CineVault") + " · CineVault";
  const root = h("div");
  main.replaceChildren(root);
  badge();
  try { await pages[page](root, ...args); }
  catch (e) {
    if (mine !== turn) return;
    if (e.code === 401) {
      const t = h("input", { type: "password", required: true });
      return root.replaceChildren(h("h1", {}, "Connect to CineVault"), h("p.dim", {}, "Paste the access token shown in the CineVault window."), h("form", { onsubmit: (ev) => { ev.preventDefault(); localStorage.token = t.value.trim(); render(); } }, field("Access token", t), h("button.main", {}, "Connect")));
    }
    root.append(h("p.bad", {}, e.message), h("button", { onclick: render }, "Try again"));
  }
}
setInterval(async () => {
  if (document.hidden) return;
  const w = watch;
  try { await w?.(); } catch { /* the next tick tries again */ }
}, 1000);
setInterval(() => !document.hidden && badge(), 5000);
addEventListener("hashchange", () => { render(); main.focus(); });
await signIn();
render();
