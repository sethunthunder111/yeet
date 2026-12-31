"use strict";
// The app's own window (index.html, app.css and app.js come from desktop/ui), with a stand-in for the part that talks to a phone.
// Everything here is made up, and nothing leaves the page.
(() => {
  const heard = {}, now = Date.now();
  const S = {
    peers: [{ id: "1", name: "Your phone", online: true, battery: 82, charging: false }],
    code: null, route: null, tips: [], ringing: false, icons: {}, check: [],
    clip: { kind: "text", out: true, text: "Platform 4, 18:20" },
    notes: [
      { key: "a", pkg: "m", app: "Messages", when: now - 1e3, title: "Maya", text: "Are we still on for seven?", reply: 0 },
      { key: "b", pkg: "l", app: "Library", when: now - 24e4, title: "Your login code", text: "482913 is your code. It runs out in ten minutes.", code: "482913" },
      { key: "c", pkg: "c", app: "Calendar", when: now - 27e5, title: "Dentist", text: "Tomorrow, 9:30" },
    ],
    transfers: [{ id: 1, name: "timetable.pdf", files: 1, total: 412e3, bytes: 412e3, ms: 0, rate: 0, state: "done", sending: true, paths: [] }],
    calls: [], can_call: true, hands_able: true, hands: "", hands_names: [], here: false, screen: true, windows: [], opening: null, need: null, fetching: false,
    settings: { clipboard: true, popups: true, startup: true, direct: true, calls: true, call_sound: false, dark: true, screen_hot: false, debug: false, folder: "Downloads\\Yeet", muted: [] },
  };
  const tell = (e, payload) => (heard[e] || []).forEach((f) => f({ payload }));
  const state = () => tell("state", S);
  const drop = (key) => { S.notes = S.notes.filter((n) => n.key !== key); };
  let n = 1, busy = false;

  function send() {
    if (busy) return; busy = true;
    const t = { id: ++n, name: "beach.jpg", files: 1, total: 42e5, bytes: 0, ms: 0, rate: 0, state: "moving", sending: true, paths: [] };
    const from = performance.now();
    const step = (at) => {
      const p = Math.min(1, (at - from) / 1900);
      t.bytes = t.total * p;
      if (p === 1) { t.state = "done"; busy = false; }
      tell("transfer", { ...t });
      if (p < 1) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }

  const does = {
    state: () => S,
    choose: send,
    ring: ({ on }) => { S.ringing = on; state(); },
    send_clipboard: () => { S.clip = { kind: "text", out: true, text: "Hello from the website" }; state(); },
    note: ({ key, act }) => {
      const x = S.notes.find((i) => i.key === key);
      if (!x) return;
      if (act === "copy") S.clip = { kind: "text", out: false, text: x.code || x.text };
      else if (act === "mute") { S.settings.muted.push(x.app); drop(key); }
      else drop(key);
      state();
    },
    set: ({ key, value }) => { if (key === "unmute") S.settings.muted = S.settings.muted.filter((m) => m !== value); else S.settings[key] = value; state(); },
  };
  window.__TAURI__ = {
    core: { invoke: async (c, a) => { if (does[c]) return does[c](a || {}); throw "That one needs the actual app."; } },
    event: { listen: async (e, f) => { (heard[e] ||= []).push(f); } },
  };
})();
