import { api } from "./api.js";

const scan = async (tabId) => (await chrome.scripting.executeScript({ target: { tabId }, files: ["detect.js"] }))[0]?.result;

chrome.runtime.onMessage.addListener((m, sender, reply) => {
  if (sender.id !== chrome.runtime.id || !sender.tab) return;
  if (m.type === "scan") {
    scan(sender.tab.id).then((r) => reply({ count: r?.media.length || 0 }), () => reply(null));
    return true;
  }
  if (m.type === "open") chrome.windows.create({ url: `popup.html?tab=${sender.tab.id}`, type: "popup", width: 420, height: 640 });
});

// Tells the user when downloads finish or fail.
chrome.alarms.create("poll", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(async () => {
  let jobs;
  try { jobs = await api("/downloads"); } catch { return; }
  const active = jobs.filter((j) => j.status === "running").length;
  chrome.action.setBadgeBackgroundColor({ color: "#6d3df0" });
  chrome.action.setBadgeText({ text: active ? String(active) : "" });
  const { seen } = await chrome.storage.local.get("seen");
  const now = Object.fromEntries(jobs.map((j) => [j.id, j.status]));
  // The first poll only records what already exists.
  if (seen) for (const j of jobs) {
    if (seen[j.id] === j.status || !["done", "failed"].includes(j.status)) continue;
    chrome.notifications.create({ type: "basic", iconUrl: "icon128.png", title: j.status === "done" ? "Download finished" : "Download failed", message: [j.title || "Video", j.error].filter(Boolean).join(": ") });
  }
  await chrome.storage.local.set({ seen: now });
});
