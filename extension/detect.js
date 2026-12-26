// Runs in the page. Reads only what the page itself links to: video sources,
// direct file links and subtitle tracks. It does not watch network traffic.
(() => {
  const FILE = /\.(mp4|m4v|mkv|webm|mov|avi|mpe?g|ogv|m3u8)$/i;
  const found = new Map(), subtitles = [];
  let playerOnly = false;
  const decode = (s) => { try { return decodeURIComponent(s); } catch { return s; } };
  const add = (raw, label) => {
    let u;
    try { u = new URL(raw, document.baseURI); } catch { return; }
    if (!/^https?:$/.test(u.protocol)) return;
    if (!found.has(u.href)) found.set(u.href, { url: u.href, label: (label || "").trim().slice(0, 120) || decode(u.pathname.split("/").pop()) });
  };
  for (const v of document.querySelectorAll("video")) {
    const sources = [v.currentSrc || v.src, ...[...v.querySelectorAll("source")].map((s) => s.src)].filter(Boolean);
    const direct = sources.filter((s) => /^https?:/.test(s));
    direct.forEach((s) => add(s));
    if (!direct.length && (v.mediaKeys || sources.length)) playerOnly = true;
    for (const t of v.querySelectorAll("track[src]")) if (/^https?:/.test(t.src)) subtitles.push({ url: t.src, language: t.srclang || "und", name: t.label || t.srclang || "Subtitles" });
  }
  for (const a of document.querySelectorAll("a[href]")) {
    try { if (FILE.test(new URL(a.href).pathname)) add(a.href, a.textContent); } catch { /* not a link */ }
  }
  const meta = document.querySelector('meta[property="og:title"]')?.content || document.title || "";
  const title = meta.split(/\s[|–—·-]\s/)[0].replace(/\b(watch|stream|online|free|full movie|in hd|hd)\b/gi, " ").replace(/\s+/g, " ").trim();
  const year = (meta + " " + location.pathname).match(/\b(19|20)\d\d\b/)?.[0];
  return { title: year && !title.includes(year) ? `${title} (${year})` : title, media: [...found.values()].slice(0, 50), subtitles, playerOnly, page: location.href };
})();
