import { api, config } from "./api.js";
const $ = (id) => document.getElementById(id);
const c = await config();
$("token").value = c.token;
$("port").value = c.port;
$("f").onsubmit = async (e) => {
  e.preventDefault();
  await chrome.storage.local.set({ token: $("token").value.trim(), port: Number($("port").value) });
  try { const s = await api("/status"); $("out").textContent = `Connected to CineVault ${s.version}.`; }
  catch (x) { $("out").textContent = x.message; }
};
