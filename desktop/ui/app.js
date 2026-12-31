"use strict";
const { invoke } = window.__TAURI__.core, { listen } = window.__TAURI__.event;
const $ = (i) => document.getElementById(i);
const el = (t, p = {}, ...kids) => { const e = Object.assign(document.createElement(t), p); e.append(...kids); return e; };
let S = null, tab = "notes", drafts = {}, oopsTimer, all = null, seek = "";

function oops(m) {
  $("oops").textContent = m; $("oops").hidden = false;
  clearTimeout(oopsTimer); oopsTimer = setTimeout(() => ($("oops").hidden = true), 5000);
}
const call = (c, a) => invoke(c, a).catch((e) => oops(String(e)));

const size = (n) => n < 1e3 ? `${n} B` : n < 1e6 ? `${Math.round(n / 1e3)} KB` : n < 1e9 ? `${(n / 1e6).toFixed(n < 1e7 ? 1 : 0)} MB` : `${(n / 1e9).toFixed(2)} GB`;
const ago = (t) => { const m = Math.floor((Date.now() - t) / 6e4); return m < 1 ? "now" : m < 60 ? `${m} min` : m < 1440 ? `${Math.floor(m / 60)} h` : `${Math.floor(m / 1440)} d`; };
const label = (t) => t.files > 1 ? `${t.name} and ${t.files - 1} more` : t.name || "Files";

// ---- court ----

const phone = () => S.peers.find((p) => p.online) || S.peers[0];

function court() {
  const p = phone(), stopped = !S.code && !!S.pair_stopped, pairing = !!S.code || stopped;
  $("court").classList.toggle("away", !p || !p.online);
  $("phone").textContent = p ? p.name : "No phone yet";
  $("phone-line").textContent = !p ? "Pair it once and it stays paired" : !p.online ? "Looking for it on your Wi-Fi" : S.route ? `Files go over the ${S.route}` : p.battery == null ? "Connected" : `${p.battery}% battery${p.charging ? ", charging" : ""}`;
  const tip = p?.online && !S.code && !S.route && (S.tips || []).find(Boolean);
  $("tip").hidden = !tip; $("tip").textContent = tip || "";
  $("ring").hidden = !p?.online;
  $("ring").textContent = S.ringing ? "Stop ringing" : "Ring it";
  const c = !pairing && ring();
  $("home").hidden = pairing || !!c; $("pairing").hidden = !pairing; $("call").hidden = !c;
  $("choose").disabled = $("clip").disabled = !p?.online;
  $("drop").textContent = p?.online ? "Drop files here" : p ? "Waiting" : "";
  $("cancel").hidden = !p;
  $("again").hidden = !stopped;
  for (const i of ["qr", "pair-or", "digits", "pair-error"]) $(i).toggleAttribute("hidden", stopped);
  $("pair-say").textContent = stopped ? "Too many wrong codes, so Yeet stopped showing them. If that wasn't you, someone nearby may be guessing." : "Open Yeet on your phone and scan this.";
  if (S.code) {
    $("digits").textContent = S.code.code.replace(/(...)(...)/, "$1 $2");
    $("pair-error").textContent = S.pair_error === "wrong code" ? "Wrong code. Try this one." : S.pair_error || "";
    const q = S.code.qr;
    if (q && $("qr").dataset.d !== q.d) {
      $("qr").dataset.d = q.d; $("qr").setAttribute("viewBox", `0 0 ${q.w} ${q.w}`);
      let d = ""; for (let i = 0; i < q.d.length; i++) if (q.d[i] === "1") d += `M${i % q.w} ${Math.floor(i / q.w)}h1v1h-1z`;
      const path = document.createElementNS("http://www.w3.org/2000/svg", "path"); path.setAttribute("d", d);
      $("qr").replaceChildren(path);
    }
  }
}

/** The call that matters now: one that rings, or else the one going on. */
function ring() {
  const c = (S.calls || []).find((c) => c.state === "ringing") || (S.calls || [])[0];
  if (!c) return null;
  const rings = c.state === "ringing", s = Math.max(0, Math.floor((Date.now() - c.since) / 1000));
  $("caller").textContent = c.who || (rings ? "Someone is calling" : "In a call");
  const time = `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
  $("call-line").textContent = (rings ? (c.phone ? "Calling your phone" : `Calling on ${c.app}`) : `${time}, sound on ${S.here && c.phone ? "this laptop" : "your phone"}`) + (rings && !c.answer ? ". Answer it on the phone" : "");
  $("answer").hidden = !rings || !c.answer; $("hang").hidden = !c.end; $("hang").textContent = rings ? "Decline" : "Hang up";
  $("sound").hidden = rings || !c.phone || !["ready", "linked"].includes(S.hands); $("sound").textContent = S.here ? "Sound to the phone" : "Sound to this laptop";
  $("answer").onclick = () => call("call", { id: c.id, act: "answer" });
  $("hang").onclick = () => call("call", { id: c.id, act: "end" });
  $("sound").onclick = () => call("call", { id: c.id, act: S.here ? "there" : "here" });
  return c;
}
setInterval(() => S?.calls?.length && ring(), 1000);

// The ball is the transfer: where it is over the court is how far along the files are.
const ball = { y: 1, v: 0, side: 1, hop: 0, live: null, until: 0 };
const calm = matchMedia("(prefers-reduced-motion:reduce)").matches;
let last = performance.now();
function frame(now) {
  const dt = Math.min(0.032, (now - last) / 1000); last = now;
  const c = $("court"), W = c.clientWidth, H = c.clientHeight;
  const t = ball.live;
  let goal = ball.side;
  if (t) goal = t.sending ? 1 - done(t) : done(t);
  if (calm) ball.y = goal;
  else { ball.v += ((goal - ball.y) * 38 - ball.v * 11) * dt; ball.y += ball.v * dt; }
  const flying = t || Math.abs(goal - ball.y) > 0.02;
  const lift = flying ? Math.sin(Math.PI * Math.max(0, Math.min(1, ball.y))) : 0;
  ball.hop += ((ball.drag ? 1 : 0) - ball.hop) * Math.min(1, dt * 12);
  const bounce = calm ? 0 : ball.hop * Math.abs(Math.sin(now / 170)) * 0.35;
  const up = Math.max(lift, bounce), top = 14, bottom = H - 48, x = W - Math.max(26, W * 0.13) - 17 + Math.sin(Math.PI * ball.y) * -W * 0.06;
  const y = top + (bottom - top) * ball.y;
  $("shade").style.transform = `translate(${x + 5 + up * 26}px,${y + 6 + up * 30}px) scale(${1 + up * 0.25})`;
  $("shade").style.opacity = 1 - up * 0.45;
  $("ball").style.transform = `translate(${x}px,${y - up * 34}px) scale(${1 + up * 0.85}) rotate(${ball.y * 620}deg)`;
  if (flying || ball.hop > 0.01 || Math.abs(ball.v) > 0.001) requestAnimationFrame(frame); else ball.idle = true;
}
const roll = () => { if (ball.idle !== false) { ball.idle = false; last = performance.now(); requestAnimationFrame(frame); } };
const done = (t) => t.total ? t.bytes / t.total : t.state === "done" ? 1 : 0;

function flight(t) {
  const i = S.transfers.findIndex((x) => x.id === t.id && x.sending === t.sending);
  if (i < 0) S.transfers.unshift(t); else S.transfers[i] = t;
  const busy = S.transfers.filter((x) => x.state === "moving");
  const was = ball.live;
  ball.live = busy[0] || null;
  if (!was && ball.live) { ball.y = ball.live.sending ? 1 : 0; ball.v = 0; }
  if (was && !ball.live) { ball.side = t.state === "done" ? (t.sending ? 0 : 1) : 1; setTimeout(() => { if (!ball.live) { ball.side = 1; roll(); } }, 1600); }
  $("score").hidden = !ball.live;
  if (ball.live) {
    $("speed").textContent = (ball.live.rate / 1e6).toFixed(1);
    $("what").textContent = `${Math.floor(done(ball.live) * 100)}% of ${size(ball.live.total)}${busy.length > 1 ? `, ${busy.length} at once` : ""}`;
  }
  roll();
  if (tab === "files") files();
}

// ---- panel ----

function notes() {
  const box = $("notes");
  // Rebuilding while someone types a reply would eat their words.
  const open = box.contains(document.activeElement) && document.activeElement.name === "reply" ? document.activeElement.dataset.key : null;
  if (!S.notes.length) {
    box.replaceChildren(el("p", { className: "empty", textContent: phone() ? "Nothing new. Notifications from your phone show up here, and you can reply to messages." : "Pair your phone and its notifications show up here." }));
    return;
  }
  box.replaceChildren(...S.notes.map((n) => {
    const icon = S.icons[n.pkg];
    const top = el("div", { className: "top" }, ...(icon ? [el("img", { src: icon, alt: "" })] : []), el("span", { textContent: n.app }), el("time", { textContent: ago(n.when) }));
    const a = el("article", {}, top);
    if (n.title) a.append(el("h3", { textContent: n.title }));
    if (n.text) a.append(el("p", { textContent: n.text }));
    const act = (t, x, c = "") => el("button", { textContent: t, className: c, onclick: () => call("note", { key: n.key, act: x }) });
    const acts = el("div", { className: "acts" });
    if (n.code) acts.append(act(`Copy ${n.code}`, "copy", "code"));
    if (n.reply != null && !(n.key in drafts)) acts.append(el("button", { textContent: "Reply", onclick: () => { drafts[n.key] = ""; notes(); box.querySelector(`input[data-key="${CSS.escape(n.key)}"]`)?.focus(); } }));
    if (!n.code && n.text) acts.append(act("Copy", "copy", "quiet"));
    acts.append(act("Dismiss", "dismiss", "quiet"), act(`Mute ${n.app}`, "mute", "quiet"));
    if (n.key in drafts) {
      const i = el("input", { type: "text", name: "reply", value: drafts[n.key], placeholder: `Reply to ${n.title || n.app}`, autocomplete: "off", oninput: (e) => (drafts[n.key] = e.target.value), onkeydown: (e) => { if (e.key === "Escape") { delete drafts[n.key]; notes(); } } });
      i.dataset.key = n.key;
      a.append(el("form", { onsubmit: async (e) => { e.preventDefault(); const text = i.value; if (!text.trim()) return; try { await invoke("note", { key: n.key, act: "reply", text }); delete drafts[n.key]; notes(); } catch (x) { oops(String(x)); } } }, i, el("button", { textContent: "Send" })));
    }
    a.append(acts);
    return a;
  }));
  if (open) { const i = box.querySelector(`input[data-key="${CSS.escape(open)}"]`); if (i) { i.focus(); i.setSelectionRange(i.value.length, i.value.length); } }
}

function files() {
  const box = $("files");
  if (!S.transfers.length) { box.replaceChildren(el("p", { className: "empty", textContent: "Files you send and receive are listed here. You can also right click a file in Explorer and pick Send to, then Yeet." })); return; }
  box.replaceChildren(...S.transfers.map((t) => {
    const go = (n, act, c = "") => el("button", { textContent: n, className: c, onclick: () => call("transfer", { id: t.id, act }) });
    const avg = t.ms ? t.total / t.ms * 1000 : 0;
    const line = { waiting: S.peers.some((p) => p.online) ? "In line" : "Waiting for your phone", moving: `${Math.floor(done(t) * 100)}% at ${size(t.rate)}/s`, done: t.sending ? `Sent, ${size(t.total)}${avg > 1e6 ? ` at ${size(avg)}/s` : ""}` : `Received, ${size(t.total)}${avg > 1e6 ? ` at ${size(avg)}/s` : ""}`, stopped: "Stopped", failed: `Didn't make it: ${t.error || "unknown reason"}` }[t.state];
    const a = el("article", {}, el("h3", { textContent: label(t) }), el("div", { className: "top" + (t.state === "failed" ? " bad" : "") }, el("span", { textContent: line })));
    const acts = el("div", { className: "acts" });
    if (t.state === "moving") { const i = el("i"); i.style.width = done(t) * 100 + "%"; a.append(el("div", { className: "bar" }, i)); }
    if (t.state === "waiting" && t.sending) acts.append(go("Send this first", "next"));
    if (t.state === "moving" || t.state === "waiting") acts.append(go("Stop", "stop", "quiet"));
    if (t.state === "done" && !t.sending && t.paths.length) acts.append(go("Show in folder", "show"));
    if (acts.children.length) a.append(acts);
    return a;
  }));
}

const NEED = {
  debugging: ["Wireless debugging is off", "On your phone, open Developer options and switch on Wireless debugging. If this laptop was never let in, press Set it up."],
  pair: ["Your phone doesn't know this laptop yet", "Press Set it up, then follow the two steps on your phone."],
  allow: ["Your phone is asking about this laptop", "Unlock it, press Allow, and open the app again."],
  wifi: ["Your phone isn't on Wi-Fi", "Wireless debugging needs one. On the phone's own hotspot, switch on the setting for that first, or use a cable."],
  reach: ["The laptop can't get through to the phone", "Both are connected, but this network keeps them apart for debugging. A cable or the laptop's hotspot gets around that."],
  silent: ["Your phone didn't answer", "Open Yeet on it and try again."],
};
function apps() {
  const box = $("apps"), p = phone(), typing = box.contains(document.activeElement) && document.activeElement.name === "seek";
  if (!p?.online) { box.replaceChildren(el("p", { className: "empty", textContent: "When your phone is connected, its apps can open here in a window of their own." })); return; }
  const out = [], top = box.scrollTop;
  out.push(el("div", { className: "block" }, "Show an app from your phone", el("small", { textContent: S.screen ? "You pick the app on the phone, and Android asks you every time. The phone has to stay unlocked. It can go dark while you use the app here." : "Update Yeet on your phone for this." }), el("button", { className: "solid", textContent: "Show an app", disabled: !S.screen, onclick: () => call("show") })));
  if (S.settings.debug) {
    if (!all) { all = []; invoke("apps").then((l) => { all = l; if (tab === "apps") apps(); }); }
    if (S.need) { const [h, t] = NEED[S.need] || NEED.silent; out.push(el("div", { className: "block" }, h, el("small", { textContent: t }), el("div", { className: "acts" }, el("button", { textContent: "Set it up", onclick: async () => { try { await invoke("debug_pair"); oops("Look at your phone. The steps are there"); } catch (e) { oops(String(e)); } } })))); }
    const find = el("input", { type: "text", name: "seek", placeholder: "Find an app", autocomplete: "off", value: seek, oninput: (e) => { seek = e.target.value; apps(); } });
    out.push(el("div", { className: "find" }, find));
    const open = (a) => (S.windows || []).find((w) => w[0] === a);
    const one = (pkg, name, icon) => el("button", { className: open(pkg) || S.opening === pkg ? "on" : "", title: open(pkg) ? "Open. Click to bring it to the front" : name, onclick: () => call("open_app", { app: pkg, name }) }, icon ? el("img", { src: icon, alt: "" }) : el("i"), S.opening === pkg ? "Opening" : name);
    const q = seek.trim().toLowerCase();
    out.push(el("div", { className: "grid" }, ...(q ? [] : [one("", "Whole screen")]), ...all.filter((a) => a.name.toLowerCase().includes(q)).map((a) => one(a.pkg, a.name, a.icon))));
    if (!all.length) out.push(el("p", { className: "empty", textContent: "Getting the list from your phone." }));
  }
  box.replaceChildren(...out); box.scrollTop = top;
  if (typing) { const i = box.querySelector("input[name=seek]"); i.focus(); i.setSelectionRange(seek.length, seek.length); }
}

const HANDS = {
  starting: "Setting it up.", ready: "Ready. Waiting for the phone to connect over Bluetooth.", linked: "Connected. Calls you take come out here.",
  setup: "It isn't set up. Switch it off and on again, and say yes when Windows asks.",
  unpaired: "Your phone isn't paired with this laptop over Bluetooth, or Calls is off for it there. Pair it in Bluetooth settings, then switch this off and on.",
  privacy: "Windows keeps calls from apps. Allow it under Privacy, Phone calls, then switch this off and on.",
  taken: "Another app has your phone's calls, most likely Phone Link. Take calls off there or remove it, then switch this off and on.",
  identity: "Windows didn't take the part for call sound. Switch it off and on again.", which: "Which phone is it?", windows: "Windows couldn't do it. The log says why.",
};
function settings() {
  const s = S.settings;
  const opt = (k, t, d) => el("label", { className: "opt" }, el("span", {}, t, el("small", { textContent: d })), el("input", { type: "checkbox", checked: s[k], onchange: (e) => call("set", { key: k, value: e.target.checked }) }));
  const ask = (k, t, d) => el("label", { className: "opt sub" }, el("span", {}, t, el("small", { textContent: d })), el("input", { type: "checkbox", checked: s[k], onchange: async (e) => { const on = e.target.checked; e.target.checked = !on; try { await invoke("debug_set", { key: k, on }); } catch (x) { oops(String(x)); } } }));
  const out = [
    opt("clipboard", "Sync the clipboard", "Text, pictures and screenshots you copy go to your phone. Copies marked private by a password manager stay here."),
    opt("popups", "Show phone notifications", "As Windows notifications, with reply boxes."),
    opt("startup", "Start with Windows", "Runs in the tray so syncing just works."),
    opt("direct", "Send files over a hotspot", "The laptop makes one while files move, so they skip the router. If it can't, or it's slower, files stay on your Wi-Fi."),
    opt("calls", "Show calls", S.can_call === false ? "Your phone hasn't allowed this. Open Yeet there and press Allow under Calls on your laptop." : "See who's calling, and answer or decline from here. The sound stays on the phone."),
    ...(S.hands_able ? [el("label", { className: "opt" }, el("span", {}, "Call sound on this laptop", el("small", { textContent: s.call_sound ? HANDS[S.hands] || "" : "Talk through this laptop's speaker and mic. The sound travels over Bluetooth, so pair the phone with Windows first. Windows asks for an administrator once." })), el("input", { type: "checkbox", checked: s.call_sound, onchange: (e) => call("call_sound", { on: e.target.checked }) }))] : []),
    ...(s.call_sound && S.hands === "which" ? [el("div", { className: "block sub" }, ...S.hands_names.map((n) => el("div", { className: "acts" }, el("button", { textContent: n, onclick: () => call("call_sound", { on: true, phone: n }) }))))] : []),
    ...(s.call_sound && ["unpaired", "privacy", "taken"].includes(S.hands) ? [el("div", { className: "block sub" }, el("div", { className: "acts" }, el("button", { textContent: S.hands === "privacy" ? "Open privacy settings" : "Open Bluetooth settings", onclick: () => call("windows_settings", { page: S.hands === "privacy" ? "privacy-phonecalls" : "bluetooth" }) })))] : []),
    opt("dark", "Darken the phone while you use its app here", "A black cover at the lowest brightness. It works when you share one app, not the whole screen."),
    opt("screen_hot", "Show apps over the laptop's hotspot", "Straight from the phone, past the router. The app opens over the Wi-Fi and moves over once the hotspot is up."),
    el("label", { className: "opt" }, el("span", {}, "The debugging way", el("small", { textContent: S.fetching ? "Getting scrcpy, about 13 MB." : s.debug ? "On. Any app opens from the Apps tab in its own window, several at once, with the phone's screen off. To take it all back, switch this off, then switch off Wireless debugging and Developer options on the phone." : "Opens any app in its own window, several at once, with the phone's screen really off. It uses scrcpy, downloaded from its makers' page. The price: you switch on Android's debugging, and while that's on, any program on this laptop can control and read your whole phone. Leave it off if you share this laptop." })), el("input", { type: "checkbox", checked: s.debug, disabled: S.fetching, onchange: (e) => { all = null; call("debug_set", { key: "debug", on: e.target.checked }); } })),
    ...(s.debug ? [
      opt("screen_sound", "Play the phone's sound here", "While one of these windows is open."),
      ask("debug_switch", "Let Yeet switch debugging on and off", "On when you open an app, off after the last one closes, so it isn't on all day. Your phone then lets Yeet change its protected settings."),
      ask("debug_old", "Also on the phone's own hotspot", "Needs an older kind of debugging that stays open on every network the phone joins, until it restarts. Your phone still asks before it lets a new laptop in."),
    ] : []),
    el("div", { className: "block" }, "Received files go to", el("small", { textContent: s.folder }), el("div", { className: "acts" }, el("button", { textContent: "Change folder", onclick: () => call("choose_folder") }))),
  ];
  for (const m of s.muted) out.push(el("div", { className: "block" }, "Muted app", el("small", { textContent: m }), el("div", { className: "acts" }, el("button", { textContent: "Unmute", onclick: () => call("set", { key: "unmute", value: m }) }))));
  for (const p of S.peers) out.push(el("div", { className: "block" }, p.name, el("small", { textContent: p.online ? "Paired and connected" : "Paired, not connected" }), el("div", { className: "acts" }, el("button", { textContent: "Unpair", onclick: () => call("unpair", { id: p.id }) }))));
  out.push(el("div", { className: "block" }, "Another phone", el("div", { className: "acts" }, el("button", { textContent: "Show a pairing code", onclick: () => call("pair", { on: true }) }))));
  out.push(el("div", { className: "block" }, "Something not connecting?", el("small", { textContent: "The connection log says which way files went and what failed. It never holds messages, copies or file contents." }), ...(S.check || []).map((t) => el("small", { textContent: t })), el("div", { className: "acts" }, el("button", { textContent: "Check the connection", onclick: () => call("check") }), el("button", { textContent: "Show the log", onclick: () => call("show_log") }))));
  const y = $("settings").scrollTop; $("settings").replaceChildren(...out); $("settings").scrollTop = y;
}

function clipline() {
  const c = S.clip, k = { text: "text", image: "a picture", shot: "a screenshot" };
  $("clipline").textContent = !S.settings.clipboard ? "Clipboard sync is off" : !c ? "Clipboard sync is on" : c.kind === "text" ? `${c.out ? "Copied to phone" : "From phone"}: ${c.text}` : `${c.out ? "Copied to phone" : "From phone, ready to paste"}: ${k[c.kind]}`;
}

function draw() {
  court(); clipline(); ({ notes, apps, files, settings })[tab]();
  for (const b of document.querySelectorAll("nav button")) { const on = b.dataset.tab === tab; b.setAttribute("aria-pressed", on); $(b.dataset.tab).hidden = !on; }
}

for (const b of document.querySelectorAll("nav button")) b.onclick = () => { tab = b.dataset.tab; draw(); };
$("choose").onclick = () => call("choose");
$("clip").onclick = () => call("send_clipboard");
$("ring").onclick = () => call("ring", { on: !S.ringing });
$("again").onclick = () => call("pair", { on: true });
$("cancel").onclick = () => call("pair", { on: false });
addEventListener("resize", roll);
addEventListener("contextmenu", (e) => { if (!e.target.closest("input,article p")) e.preventDefault(); });
setInterval(() => S && tab === "notes" && !$("notes").contains(document.activeElement) && notes(), 6e4);

(async () => {
  await listen("state", (e) => { const had = S?.peers.length; S = e.payload; if (had && !S.peers.length && !S.code) call("pair", { on: true, auto: true }); draw(); });
  await listen("apps", async () => { all = await invoke("apps").catch(() => all); if (tab === "apps") apps(); });
  await listen("transfer", (e) => S && flight(e.payload));
  await listen("drag", (e) => { ball.drag = e.payload > 0; $("court").classList.toggle("dragging", ball.drag); $("drop").textContent = ball.drag ? (e.payload === 1 ? "Let go to send" : `Let go to send ${e.payload}`) : "Drop files here"; roll(); });
  await listen("oops", (e) => oops(e.payload));
  S = await invoke("state"); draw(); roll();
  // Nothing paired: go straight to the code, and keep a live one on screen.
  const keep = () => { if (!S.peers.length && !S.pair_stopped && (!S.code || S.code.until < Date.now() + 3000)) call("pair", { on: true, auto: true }); else if (S.code && S.code.until < Date.now()) call("pair", { on: false }); };
  keep(); setInterval(keep, 5000);
})();
