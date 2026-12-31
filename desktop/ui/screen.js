"use strict";
const { invoke, Channel } = window.__TAURI__.core, { listen } = window.__TAURI__.event;
const $ = (i) => document.getElementById(i);
const view = $("view"), pen = view.getContext("2d", { alpha: false, desynchronized: true });
const S = { state: "asking", control: false, keys: false, dark: true, whole: false, w: 0, h: 0, drawn: 0, first: 0 };
window.__S = S;

let noteTimer;
function note(t, ms = 6000) { $("note").textContent = t; $("note").hidden = false; clearTimeout(noteTimer); noteTimer = setTimeout(() => ($("note").hidden = true), ms); }

// ---- the picture ----

let dec = null, codec = "", waitKey = true;
/** Which kind of H.264 this is stands in the stream itself, right after the first header. */
function kind(b) {
  for (let i = 0; i + 7 < Math.min(b.length, 200); i++) if (!b[i] && !b[i + 1] && b[i + 2] === 1 && (b[i + 3] & 31) === 7) return "avc1." + [b[i + 4], b[i + 5], b[i + 6]].map((x) => x.toString(16).padStart(2, "0")).join("");
  return null;
}
function paint(f) {
  if (view.width !== f.displayWidth || view.height !== f.displayHeight) { view.width = f.displayWidth; view.height = f.displayHeight; fit(); }
  pen.drawImage(f, 0, 0); f.close();
  S.drawn++; if (!S.first) { S.first = performance.now(); setTimeout(isWhole, 1500); }
  if (S.state === "on" && !$("say").hidden) words();
}
function fresh() { try { dec?.close(); } catch { /* it closed itself */ } dec = new VideoDecoder({ output: paint, error: (e) => { invoke("screen_said", { text: "decoder: " + e.message }); waitKey = true; dec = null; codec = ""; } }); codec = ""; }
function picture(a) {
  const b = new Uint8Array(a), key = b[0] === 1, data = b.subarray(5);
  if (!key && waitKey) return;
  if (key) {
    const k = kind(data);
    if (!k) return;
    const now = k + b[1] + "." + b[2] + "." + b[3] + "." + b[4];
    if (!dec || dec.state === "closed") fresh();
    if (now !== codec) { codec = now; dec.configure({ codec: k, optimizeForLatency: true }); }
    waitKey = false;
  }
  // This laptop can't keep up. Skip to the next complete picture instead of falling behind.
  if (!key && dec.decodeQueueSize > 8) { waitKey = true; invoke("screen_said", { text: "drawing fell behind" }); return; }
  dec.decode(new EncodedVideoChunk({ type: key ? "key" : "delta", timestamp: performance.now() * 1000, data }));
}
function fit() {
  const W = innerWidth, H = innerHeight - 44, f = Math.min(W / view.width, H / view.height);
  view.style.width = view.width * f + "px"; view.style.height = view.height * f + "px";
  view.style.left = (W - view.width * f) / 2 + "px"; view.style.top = (H - view.height * f) / 2 + "px";
}
addEventListener("resize", fit);

/** The black cover shows up in the picture only if the whole screen was picked. Then it has to go. */
let looked = 0;
function isWhole() {
  if (!S.control || !S.dark || S.whole || S.state !== "on") return;
  const c = new OffscreenCanvas(48, 96), p = c.getContext("2d", { willReadFrequently: true });
  p.drawImage(view, 0, 0, 48, 96);
  const d = p.getImageData(0, 0, 48, 96).data;
  let light = 0; for (let i = 0; i < d.length; i += 4) if (d[i] + d[i + 1] + d[i + 2] > 120) light++;
  if (light / (48 * 96) > 0.03) { looked = 0; return; }
  if (++looked < 3) return void setTimeout(isWhole, 500);
  S.whole = true; invoke("screen_dark", { on: false, keep: false }); buttons();
  invoke("screen_said", { text: "whole screen shared, so no cover" });
  note("You're showing the whole screen, so the phone stays lit. If your phone offers to share one app, press Another app and pick that to darken it.", 10000);
}

// ---- the mouse. The wheel is a finger that drags and lets go ----

const at = (e) => { const r = view.getBoundingClientRect(); return { x: Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)), y: Math.max(0, Math.min(1, (e.clientY - r.top) / r.height)) }; };
const send = (m) => invoke("screen_in", { m });
let down = false, wheel = null, hinted = false;
function able() {
  if (S.state !== "on") return false;
  if (!S.control && !hinted) { hinted = true; note("To click and type here, open Yeet on your phone and press Turn on under Use this phone from the laptop.", 9000); }
  return S.control;
}
view.addEventListener("pointerdown", (e) => {
  $("keys").focus({ preventScroll: true }); e.preventDefault();
  if (!able()) return;
  if (e.button === 2) return send({ k: "back" });
  if (e.button !== 0) return;
  letGo(); view.setPointerCapture(e.pointerId); down = true; send({ k: "d", ...at(e) });
});
let next = null;
view.addEventListener("pointermove", (e) => {
  if (!down) return;
  if (!next) requestAnimationFrame(() => { if (down && next) send({ k: "m", ...next }); next = null; });
  next = at(e);
});
const up = (e) => { if (!down) return; down = false; next = null; send({ k: "u", ...at(e) }); };
view.addEventListener("pointerup", up); view.addEventListener("pointercancel", up);
addEventListener("contextmenu", (e) => e.preventDefault());
function letGo() { if (!wheel) return; clearTimeout(wheel.t); send({ k: "u", x: wheel.x, y: wheel.y }); wheel = null; }
view.addEventListener("wheel", (e) => {
  e.preventDefault(); if (down || !able()) return;
  const r = view.getBoundingClientRect(), step = e.deltaMode === 1 ? 32 : 1;
  if (!wheel) { wheel = at(e); send({ k: "d", x: wheel.x, y: wheel.y }); }
  wheel.x -= (e.deltaX * step) / r.width; wheel.y -= (e.deltaY * step * 0.8) / r.height;
  clearTimeout(wheel.t);
  // Out of room: lift the finger and put it down again on the next turn of the wheel.
  if (wheel.x < 0.02 || wheel.x > 0.98 || wheel.y < 0.04 || wheel.y > 0.96) { wheel.x = Math.max(0.02, Math.min(0.98, wheel.x)); wheel.y = Math.max(0.04, Math.min(0.96, wheel.y)); send({ k: "m", x: wheel.x, y: wheel.y }); return letGo(); }
  send({ k: "m", x: wheel.x, y: wheel.y }); wheel.t = setTimeout(letGo, 140);
}, { passive: false });

// ---- the keys. Words come from a text box, so every keyboard and language works ----

const KEYS = { Enter: 66, Backspace: 67, Delete: 112, Tab: 61, ArrowUp: 19, ArrowDown: 20, ArrowLeft: 21, ArrowRight: 22, Home: 122, End: 123, PageUp: 92, PageDown: 93 };
const MENU = { a: "all", c: "copy", x: "cut", v: "paste", z: "undo" };
const box = $("keys");
let busy = false;
function typing() { if (!able()) return false; if (!S.keys) { note("Typing from the laptop needs Android 13 or newer on the phone."); return false; } return true; }
box.addEventListener("keydown", (e) => {
  if (busy || e.isComposing) return;
  if (e.key === "Escape") { e.preventDefault(); if (able()) send({ k: "back" }); return; }
  const ctrl = e.ctrlKey && !e.altKey;
  if (ctrl && MENU[e.key.toLowerCase()]) { e.preventDefault(); if (typing()) send({ k: "menu", act: MENU[e.key.toLowerCase()] }); return; }
  if (KEYS[e.key]) { e.preventDefault(); if (typing()) send({ k: "key", code: KEYS[e.key], meta: (e.shiftKey ? 1 : 0) | (ctrl ? 4096 : 0) }); }
});
box.addEventListener("compositionstart", () => (busy = true));
box.addEventListener("compositionend", () => { busy = false; flush(); });
const flush = () => { if (busy) return; const t = box.value; box.value = ""; if (t && typing()) send({ k: "text", t }); };
box.addEventListener("input", flush);
addEventListener("focus", () => box.focus({ preventScroll: true }));

// ---- words and buttons ----

const SAY = {
  asking: ["Look at your phone", "Choose to share one app, pick it, and confirm. It opens there and shows up here."],
  tap: ["Look at your phone", "Tap Yeet's notification, choose to share one app, pick it, and confirm."],
  unlock: ["Unlock your phone", "Android only shows an app while the phone is unlocked."],
  hidden: ["Nothing to show", "The app you picked isn't in front on your phone any more. Open it there again, or pick another."],
  lost: ["Lost your phone", "The window picks up again if it comes back soon."],
  off: ["That's over", ""],
};
function words() {
  const on = S.state === "on" && S.first > 0, [h, t] = SAY[S.state] || SAY.asking;
  $("say").hidden = on;
  $("head").textContent = S.state === "on" ? "One moment" : h;
  $("text").textContent = S.state === "on" ? "The first picture is on its way." : S.state === "off" && S.why ? S.why + "." : t;
  $("again").hidden = !["off", "hidden", "lost"].includes(S.state);
}
function buttons() {
  $("dark").setAttribute("aria-pressed", S.dark && !S.whole); $("dark").hidden = !S.control;
  $("back").hidden = !S.control;
  $("home").hidden = $("recents").hidden = !(S.control && S.whole);
}
function heard(m) {
  if (!m?.state) return;
  if (m.state === "asking" || m.state === "tap" || m.state === "unlock") { S.first = 0; S.whole = false; looked = 0; waitKey = true; }
  if (m.state === "on" && S.control !== m.control && m.control && S.first) setTimeout(isWhole, 1500);
  S.state = m.state; S.why = m.why || "";
  if ("control" in m) { S.control = m.control; S.keys = m.keys; }
  words(); buttons();
}
const ask = () => invoke("show").catch((e) => note(String(e)));
$("again").onclick = $("other").onclick = ask;
$("back").onclick = () => able() && send({ k: "back" });
$("home").onclick = () => able() && send({ k: "home" });
$("recents").onclick = () => able() && send({ k: "recents" });
$("dark").onclick = () => {
  if (S.whole) return note("That only works while you show one app. Press Another app and pick one.");
  S.dark = !S.dark; invoke("screen_dark", { on: S.dark, keep: true }); buttons();
  if (S.dark) { looked = 0; setTimeout(isWhole, 1500); }
};

(async () => {
  fit(); words(); buttons();
  await listen("screen", (e) => heard(e.payload));
  if (!("VideoDecoder" in window)) { note("This Windows is missing the part that shows video. Update Microsoft Edge WebView2 and try again.", 60000); invoke("screen_said", { text: "no VideoDecoder" }); return; }
  const pipe = new Channel(); pipe.onmessage = picture;
  const r = await invoke("screen_ready", { pipe });
  S.dark = r.dark; heard(r.now); buttons(); box.focus({ preventScroll: true });
})();
