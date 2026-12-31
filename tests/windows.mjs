// Drives the installed Windows app for real, with yeet-cli playing the phone.
// node tests/windows.mjs <Yeet.exe> <yeet-cli.exe> <out dir>
import { spawn, execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync, readFileSync, existsSync, readdirSync, createReadStream, openSync, writeSync, closeSync } from "node:fs";
import { createHash, randomBytes } from "node:crypto";
import { join } from "node:path";
import { createInterface } from "node:readline";

const [exe, cli, out] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const tmp = join(process.env.RUNNER_TEMP ?? ".", "yeet-test"); mkdirSync(tmp, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const ps = (s) => execFileSync("powershell", ["-NoProfile", "-STA", "-Command", s], { encoding: "utf8" }).trim();
let failed = 0;
const check = (name, ok, extra = "") => { console.log(`${ok ? "PASS" : "FAIL"}  ${name}${extra ? "  " + extra : ""}`); if (!ok) failed++; };
const until = async (f, ms = 8000) => { const end = Date.now() + ms; for (;;) { const v = await f(); if (v) return v; if (Date.now() > end) return null; await sleep(150); } };

const app = spawn(exe, [], { env: { ...process.env, YEET_EAGER: "1", WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=9333" }, stdio: "inherit" });
app.on("exit", (c, s) => console.log("app ended", c, s));
const desktop = (f) => ps(`Add-Type -A System.Windows.Forms,System.Drawing; $s=[Windows.Forms.SystemInformation]::VirtualScreen; $b=New-Object Drawing.Bitmap $s.Width,$s.Height; [Drawing.Graphics]::FromImage($b).CopyFromScreen(0,0,0,0,$b.Size); $b.Save('${join(process.cwd(), out, f)}')`);

// The window, over the browser's debug port.
const page = await until(async () => { try { return (await (await fetch("http://127.0.0.1:9333/json")).json()).find((p) => p.type === "page"); } catch { return null; } }, 40000);
if (!page) {
  console.log("FAIL  window never opened"); desktop("stuck.png");
  try { console.log(await (await fetch("http://127.0.0.1:9333/json")).text()); } catch (e) { console.log(String(e.cause ?? e)); }
  console.log(ps("Get-Process | ? {$_.Name -match 'Yeet|webview'} | ft Id,Name,MainWindowTitle,Responding | Out-String; Get-WinEvent -FilterHashtable @{LogName='Application';Level=2} -MaxEvents 3 -EA 0 | fl Message | Out-String; (Get-CimInstance Win32_Process | ? {$_.Name -match 'webview'} | select -First 1).CommandLine")); process.exit(1); }
const ws = new WebSocket(page.webSocketDebuggerUrl); await new Promise((r) => (ws.onopen = r));
let n = 0; const waits = new Map(); ws.onmessage = (m) => { const d = JSON.parse(m.data); waits.get(d.id)?.(d.result); };
const cdp = (method, params = {}) => new Promise((r) => { waits.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
const js = async (expression) => (await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result.value;
const shot = async (name) => writeFileSync(join(out, name + ".png"), Buffer.from((await cdp("Page.captureScreenshot")).data, "base64"));

const code = await until(() => js("S && S.code && S.code.code"));
check("shows a pairing code on first start", !!code);
await sleep(500); await shot("pairing");

const ph = spawn(cli, [join(tmp, "d"), join(tmp, "o"), "Galaxy A06", "phone", "47700"]);
const seen = []; createInterface({ input: ph.stdout }).on("line", (l) => seen.push(JSON.parse(l)));
const say = (o) => ph.stdin.write(JSON.stringify(o) + "\n");
const tell = (body, blob_path) => say({ do: "app", body, ...(blob_path ? { blob_path } : {}) });
const got = (f, ms) => until(() => seen.find(f), ms);

say({ do: "join_code", code });
check("pairs with the typed code", !!(await got((e) => e.e === "online", 20000)));
tell({ k: "battery", pct: 82, charging: true });

// Clipboard, phone to laptop.
tell({ k: "clip", kind: "text", text: "හෙලෝ from the phone\nline 2" });
check("text from the phone lands on the Windows clipboard", !!(await until(() => ps("[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-Clipboard -Raw").replace(/\r/g, "") === "හෙලෝ from the phone\nline 2")));
const png = join(tmp, "s.png");
ps(`Add-Type -A System.Drawing; $b=New-Object Drawing.Bitmap 720,1600; $g=[Drawing.Graphics]::FromImage($b); $g.Clear([Drawing.Color]::FromArgb(255,12,200,99)); $b.SetPixel(5,6,[Drawing.Color]::Red); $b.Save('${png}')`);
tell({ k: "clip", kind: "image", shot: true }, png);
const pix = await until(() => { const s = ps("Add-Type -A System.Windows.Forms,System.Drawing; $i=[Windows.Forms.Clipboard]::GetImage(); if($i){\"$($i.Width)x$($i.Height) $($i.GetPixel(5,6).Name) $($i.GetPixel(300,300).Name)\"}"); return s.startsWith("720x1600") && s; });
check("a phone screenshot lands on the Windows clipboard, pixel for pixel", pix === "720x1600 ffff0000 ff0cc863", pix ?? "");

// Clipboard, laptop to phone.
const told = await until(() => seen.find((e) => e.body?.k === "took"), 5000);
check("the laptop tells the phone what became of its screenshot", /is on the clipboard/.test(told?.body.text), told?.body.text ?? "");
await sleep(700);
const back = seen.filter((e) => e.body?.k === "clip");
check("what came from the phone is not sent back to it", !back.length, JSON.stringify(back).slice(0, 200));
seen.length = 0;
let t0 = Date.now(); ps("Set-Clipboard 'from the laptop'");
check("text copied on the laptop reaches the phone", !!(await got((e) => e.body?.text === "from the laptop")));
seen.length = 0;
ps("Add-Type -A System.Windows.Forms,System.Drawing; $s=[Windows.Forms.SystemInformation]::VirtualScreen; $b=New-Object Drawing.Bitmap $s.Width,$s.Height; [Drawing.Graphics]::FromImage($b).CopyFromScreen(0,0,0,0,$b.Size); [Windows.Forms.Clipboard]::SetImage($b)");
const im = await got((e) => e.body?.kind === "image");
check("a laptop screenshot reaches the phone", im?.blob_len > 1000, `${im?.blob_len} bytes`);
seen.length = 0;
ps("Add-Type -A System.Windows.Forms; $d=New-Object Windows.Forms.DataObject; $d.SetText('hunter2'); $d.SetData('ExcludeClipboardContentFromMonitorProcessing',(New-Object IO.MemoryStream(,[byte[]](1,0,0,0)))); [Windows.Forms.Clipboard]::SetDataObject($d,$true)");
await sleep(1500);
check("a copy marked private by a password manager stays on the laptop", !seen.some((e) => e.body?.k === "clip"));

tell({ k: "clip", kind: "text", text: "480 915", private: true });
check("a private copy from the phone stays out of the clipboard history", !!(await until(() => ps("Get-Clipboard") === "480 915")) && ps("Add-Type -A System.Windows.Forms; [Windows.Forms.Clipboard]::GetDataObject().GetFormats($false) -join ','").includes("CanIncludeInClipboardHistory"));

check("no talk of a cable when the phone isn't on one", !seen.some((e) => e.body?.k === "cable_why" && e.body.text));
tell({ k: "usb", power: true, data: true, files: false, open: true });
const cab = await until(() => seen.find((e) => e.body?.k === "cable_why" && e.body.text), 12000);
check("a phone on a cable that isn't sharing files gets told what to do", /cable is in/.test(cab?.body.text), cab?.body.text ?? "");
tell({ k: "usb", power: false, data: false, files: false, open: true });
check("and that goes away when it's unplugged", !!(await until(() => seen.some((e) => e.body?.k === "cable_why" && !e.body.text), 12000)));

// Notifications.
tell({ k: "notif", key: "a", app: "WhatsApp", pkg: "com.whatsapp", title: "Amma", text: "Lunch? <b>&\"'", reply: 0 }, join(process.cwd(), "desktop/icons/32x32.png"));
tell({ k: "notif", key: "b", app: "Messages", pkg: "com.sms", title: "Google", text: "G-482913 is your Google verification code." });
const toasts = () => Number(ps("[void][Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]; try{@([Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory('app.carry.sync')).Count}catch{-1}"));
const c2 = await until(() => { const c = toasts(); return c === 2 && c; });
check("phone notifications become Windows notifications", c2 === 2, `${c2 ?? toasts()} in the action center`);
await sleep(300); await shot("home");
tell({ k: "notif_gone", key: "a" });
check("reading it on the phone clears it on the laptop", !!(await until(() => toasts() === 1)));
tell({ k: "notif", key: "c", app: "WhatsApp", pkg: "com.whatsapp", title: "Amma", text: "??", reply: 0 }); await sleep(500);
await js(`invoke("note",{key:"c",act:"reply",text:"on my way"})`);
check("a reply reaches the phone", !!(await got((e) => e.body?.k === "notif_reply" && e.body.text === "on my way" && e.body.key === "c")));
await js(`invoke("note",{key:"b",act:"copy"})`);
check("one press copies a login code", !!(await until(() => ps("Get-Clipboard") === "482913")));

// Files.
const hash = (f) => new Promise((r) => { const h = createHash("sha256"); createReadStream(f).on("data", (d) => h.update(d)).on("end", () => r(h.digest("hex"))); });
const make = (f, mb) => { const fd = openSync(f, "w"), b = randomBytes(1 << 20); for (let i = 0; i < mb; i++) { b.writeUInt32LE(i, 0); writeSync(fd, b); } closeSync(fd); };
const big = join(tmp, "movie.bin"); make(big, 1024);
tell({ k: "can_cable" }); tell({ k: "can_direct", on: true }); await sleep(500);
seen.length = 0; say({ do: "send", files: [{ path: big }] });
await until(() => js("ball.live && ball.live.bytes/ball.live.total>0.4"), 20000); await shot("receiving");
let e = await got((e) => e.e === "transfer" && ["done", "failed"].includes(e.state), 60000);
const dir = join(process.env.USERPROFILE, "Downloads", "Yeet");
check("1 GB phone to laptop, same bytes", e?.state === "done" && (await hash(big)) === (await hash(join(dir, "movie.bin"))), `${Math.round(e?.total / e?.ms / 1000)} MB/s on this one machine`);
const trail = () => ps("Get-Content -Raw (Join-Path $env:APPDATA 'app.carry.sync\\connection.log')");
check("a hotspot this machine can't make is given up on, files unharmed", !!(await until(() => /Windows hotspot: no good: /.test(trail()), 60000)), trail().split("\n").filter((l) => /hotspot|group/i.test(l)).join(" | "));
check("the connection log holds nothing private", !/Lunch|482913|480 915|movie|from the laptop/.test(trail()));
seen.length = 0;
spawn(exe, [big]); // What "Send to > Yeet" does.
e = await got((e) => e.e === "transfer" && !e.sending && ["done", "failed"].includes(e.state), 60000);
check("1 GB laptop to phone through Send to, same bytes", e?.state === "done" && (await hash(big)) === (await hash(e.paths[0])), `${Math.round(e?.total / e?.ms / 1000)} MB/s on this one machine`);
await js(`document.querySelector('[data-tab=files]').click()`); await sleep(2500); await shot("files");
await js(`document.querySelector('[data-tab=settings]').click()`); await sleep(300); await shot("settings");
desktop("desktop.png");

// The connection check. This script plays the phone: it answers blocks, sends some, and hands over its log.
const block = join(tmp, "block"); writeFileSync(block, Buffer.alloc(128 << 10, 7));
let from = seen.length, sends = 0;
const phone = setInterval(() => {
  for (; from < seen.length; from++) {
    const b = seen[from].body ?? {};
    if (b.k === "check") { tell({ k: "router", ip: "127.0.0.1" }); tell({ k: "router", ip: "10.255.255.1" }); if (b.up) { sends = 40; tell({ k: "probe" }, block); tell({ k: "probe" }, block); } }
    if (b.k === "probe_ok" && sends-- > 0) tell({ k: "probe" }, block);
    if (b.k === "probe") tell({ k: "probe_ok" });
    if (b.k === "want_log") tell({ k: "log", text: "Yeet test phone\nline two" });
  }
}, 20);
await js(`[...document.querySelectorAll("button")].find((b) => b.textContent === "Check the connection").click()`);
const done = await until(() => js(`S.check.some((l) => l.startsWith("Done")) && S.check.join(" | ")`), 120000);
check("the connection check measures both ways and tries both hotspots", /Phone to laptop over Wi-Fi: [\d.]+ MB/.test(done) && /Laptop to phone over Wi-Fi: [\d.]+ MB/.test(done) && /Wi-Fi Direct group: /.test(done) && /Windows hotspot: /.test(done), done ?? await js(`S.check.join(" | ")`));
await js(`document.querySelector("#settings").scrollTop = 1e6`); await sleep(400); await shot("check");
check("the phone's log is in the laptop's", /Yeet test phone\r?\n\s+line two/.test(trail()), trail().split("\n").slice(-30).join(" | "));
clearInterval(phone);

// ---- calls ----
tell({ k: "can_call", on: true, bt: "Galaxy A06" });
tell({ k: "call", id: "phone", state: "ringing", who: "Amma", app: "Phone", answer: true, end: true });
check("a call rings on the laptop", !!(await until(() => js(`!$("call").hidden && $("caller").textContent === "Amma" && !$("answer").hidden`))) && !!(await until(() => ps("[void][Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]; @([Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory('app.carry.sync') | ? {$_.Content.GetXml() -match 'incomingCall'}).Count") === "1")));
await sleep(600); await shot("call"); desktop("call-desktop.png");
seen.length = 0; await js(`$("answer").click()`);
check("Answer reaches the phone", !!(await got((e) => e.body?.k === "call_do" && e.body.act === "answer" && e.body.id === "phone")));
tell({ k: "call", id: "phone", state: "talking", who: "Amma", app: "Phone", answer: true, end: true });
check("then it's a call going on, and the ringing is gone", !!(await until(() => js(`$("answer").hidden && $("hang").textContent === "Hang up" && /0:0\\d/.test($("call-line").textContent)`))));
await shot("talking"); await js(`$("hang").click()`);
check("Hang up reaches the phone", !!(await got((e) => e.body?.k === "call_do" && e.body.act === "end")));
tell({ k: "call", id: "phone", state: "none" });
check("and it goes away when it's over", !!(await until(() => js(`$("call").hidden`))));
check("the log doesn't say who called", !/Amma/.test(trail()));

// ---- call sound: everything but a Bluetooth phone ----
const dirY = exe.replace(/\\[^\\]+$/, ""), helper = join(dirY, "YeetCalls.exe");
const run = (...a) => { try { return JSON.parse(execFileSync(helper, a, { encoding: "utf8" }).trim().split("\n").pop()); } catch (e) { try { return JSON.parse(String(e.stdout).trim().split("\n").pop()); } catch { return { error: String(e.message).slice(0, 200) }; } } };
console.log("    before:", JSON.stringify(run("look")));
await js(`invoke("call_sound", { on: true })`);
const hands = await until(() => js(`["unpaired","linked","ready","taken","privacy","windows","setup","identity"].includes(S.hands) && S.hands`), 60000);
console.log("    after:", hands, JSON.stringify(run("look")), trail().split("\n").filter((l) => /call sound|calls:/.test(l)).join(" | "));
check("call sound gets its package and its name from Windows", /^Yeet\.Calls_/.test(run("look").identity ?? "") && hands === "unpaired", hands);
await js(`document.querySelector('[data-tab=settings]').click()`); await js(`[...document.querySelectorAll("label.opt")].find((l) => l.textContent.startsWith("Call sound")).scrollIntoView()`); await sleep(300); await shot("call-sound");
await js(`invoke("call_sound", { on: false })`);
check("and gives both back when it's switched off", !!(await until(() => run("look").identity === null, 20000)), JSON.stringify(run("look")));

// ---- an app from the phone. This script plays the phone, with a film for a picture ----
tell({ k: "can_screen", control: true, keys: true }); const me = seen.concat([]).length; void me;
const film = readFileSync("tests/data/picture.h264"), cuts = [];
for (let i = 0; i + 4 < film.length; i++) if (!film[i] && !film[i + 1] && !film[i + 2] && film[i + 3] === 1 && (film[i + 4] & 31) === 9) cuts.push(i);
const frames = cuts.map((c, i) => { const f = join(tmp, `f${i}`); writeFileSync(f, film.subarray(c, cuts[i + 1])); return f; });
await js(`document.querySelector('[data-tab=apps]').click()`); await until(() => js(`S.screen`)); await sleep(300); await shot("apps");
seen.length = 0; await js(`[...document.querySelectorAll("#apps button")].find((b) => b.textContent === "Show an app").click()`);
const want = await got((e) => e.body?.k === "screen_want"); check("the phone is asked, and told to go dark", want?.body.cover === true);
const p2 = await until(async () => (await (await fetch("http://127.0.0.1:9333/json")).json()).find((p) => /screen\.html/.test(p.url)), 20000);
check("a window for the phone opens", !!p2);
const w2 = new WebSocket(p2.webSocketDebuggerUrl); await new Promise((r) => (w2.onopen = r));
let n2 = 0; const wait2 = new Map(); w2.onmessage = (m) => { const d = JSON.parse(m.data); wait2.get(d.id)?.(d.result); };
const cdp2 = (method, params = {}) => new Promise((r) => { wait2.set(++n2, r); w2.send(JSON.stringify({ id: n2, method, params })); });
const js2 = async (expression) => (await cdp2("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result?.value;
const shot2 = async (name) => writeFileSync(join(out, name + ".png"), Buffer.from((await cdp2("Page.captureScreenshot")).data, "base64"));
await until(() => js2(`document.readyState === "complete" && !!window.__S`)); await sleep(1500); await shot2("window-asking");
const id = (await js(`S.peers[0].id`)), lap = await (async () => { say({ do: "status" }); return (await got((e) => e.ok?.peers)).ok.peers[0].id; })(); void id;
say({ do: "live_open", id: lap }); check("the picture gets a connection of its own", !!(await got((e) => e.e === "live_on", 10000)));
tell({ k: "screen", state: "on", control: true, keys: true }); await sleep(300);
frames.forEach((f, i) => setTimeout(() => say({ do: "live", id: lap, body: { k: "pic", n: i + 1, key: i === 0, w: 368, h: 800 }, blob_path: f }), i * 60));
const drawn = await until(() => js2(`__S.drawn >= ${frames.length} && __S.drawn`), 10000);
check("the phone's picture is drawn", !!drawn, `${await js2("__S.drawn")} of ${frames.length}, ${trail().split("\n").filter((l) => /screen:/.test(l)).slice(-4).join(" | ")}`);
const px = await js2(`(() => { const c = document.createElement("canvas"); c.width = 368; c.height = 800; const x = c.getContext("2d"); x.drawImage(view, 0, 0); const d = x.getImageData(0, 0, 368, 800).data; let s = new Set(); for (let i = 0; i < d.length; i += 4096) s.add(d[i] >> 5 | (d[i+1] >> 5) << 3 | (d[i+2] >> 5) << 6); return view.width + "x" + view.height + " " + s.size; })()`);
check("in its own shape and in color", /^368x800 /.test(px) && Number(px.split(" ")[1]) > 12, px);
check("each picture is answered, so the phone knows how fast to go", !!(await got((e) => e.e === "live" && e.body?.k === "seen" && e.body.n === frames.length, 5000)));
await shot2("window-showing"); desktop("window-on-desktop.png");
// The black cover shows in the picture when the whole screen was picked.
const night = readFileSync("tests/data/black.h264"); writeFileSync(join(tmp, "night"), night); seen.length = 0;
for (let i = 0; i < 3; i++) say({ do: "live", id: lap, body: { k: "pic", n: 100 + i, key: true, w: 368, h: 800 }, blob_path: join(tmp, "night") });
await until(() => js2(`__S.drawn > ${frames.length}`)); await js2(`isWhole()`);
check("a black picture means the whole screen was picked, so the cover comes off", !!(await got((e) => e.body?.k === "screen_cover" && e.body.on === false, 8000))); await sleep(400); await shot2("window-whole");
say({ do: "live", id: lap, body: { k: "pic", n: 200, key: true, w: 368, h: 800 }, blob_path: frames[0] }); await sleep(500);
const r2 = JSON.parse(await js2(`JSON.stringify(view.getBoundingClientRect())`)), mouse = (type, x, y, o = {}) => cdp2("Input.dispatchMouseEvent", { type, x: r2.x + r2.width * x, y: r2.y + r2.height * y, button: "left", buttons: type === "mouseReleased" ? 0 : 1, clickCount: 1, ...o });
seen.length = 0; await mouse("mousePressed", 0.25, 0.5); await mouse("mouseMoved", 0.5, 0.75); await sleep(100); await mouse("mouseReleased", 0.5, 0.75);
const d1 = await got((e) => e.body?.k === "d"), u1 = await got((e) => e.body?.k === "u"), near = (a, b) => Math.abs(a - b) < 0.01;
check("the mouse becomes a finger, in the right place", d1 && u1 && near(d1.body.x, 0.25) && near(d1.body.y, 0.5) && near(u1.body.x, 0.5) && near(u1.body.y, 0.75), JSON.stringify([d1?.body, u1?.body]));
seen.length = 0; await mouse("mouseWheel", 0.5, 0.5, { deltaX: 0, deltaY: 120, button: "none", buttons: 0 }); await sleep(500);
check("the wheel drags and lets go", ["d", "m", "u"].every((k) => seen.some((e) => e.body?.k === k)) && seen.find((e) => e.body?.k === "m").body.y < 0.5, JSON.stringify(seen.map((e) => e.body)).slice(0, 200));
seen.length = 0; await cdp2("Input.insertText", { text: "හෙලෝ hi" }); await cdp2("Input.dispatchKeyEvent", { type: "keyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
check("typing goes to the phone", !!(await got((e) => e.body?.k === "text" && e.body.t === "හෙලෝ hi")) && !!(await got((e) => e.body?.k === "key" && e.body.code === 66)));
tell({ k: "screen", state: "off", why: "It was ended on the phone" });
check("the window says when it's over", !!(await until(() => js2(`!$("say").hidden && /ended on the phone/.test($("text").textContent)`)))); await shot2("window-over");
seen.length = 0; await js2(`$("again").click()`); check("and can start again", !!(await got((e) => e.body?.k === "screen_want")));
seen.length = 0; ps(`Add-Type '[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l); [DllImport("user32.dll")] public static extern IntPtr FindWindow(string c, string t);' -Name U -Namespace W; [W.U]::PostMessage([W.U]::FindWindow([NullString]::Value, 'Galaxy A06'), 16, 0, 0)`);
check("closing the window tells the phone to stop", !!(await got((e) => e.body?.k === "screen_stop", 6000)));

// ---- the debugging way: fetched, checked, listed, and gone again. No phone here to open ----
check("nothing of the debugging way is on the laptop by default", !existsSync(join(process.env.APPDATA, "app.carry.sync", "scrcpy")));
const on = await js(`invoke("debug_set", { key: "debug", on: true }).then(() => "ok", String)`);
const sc = join(process.env.APPDATA, "app.carry.sync", "scrcpy", "scrcpy.exe");
check("switching it on fetches scrcpy, which runs", on === "ok" && existsSync(sc) && /scrcpy 5\.2/.test(execFileSync(sc, ["--version"], { encoding: "utf8" })), on);
const icon32 = readFileSync("desktop/icons/32x32.png"); const two = join(tmp, "two"); writeFileSync(two, Buffer.concat([icon32, icon32]));
await js(`document.querySelector('[data-tab=apps]').click()`); tell({ k: "apps", tag: "1", list: [{ pkg: "com.whatsapp", name: "WhatsApp", len: icon32.length }, { pkg: "com.spotify.music", name: "Spotify", len: icon32.length }, { pkg: "bad;name", name: "Bad", len: 0 }] }, two);
check("the phone's apps are listed, odd ones left out", !!(await until(() => js(`document.querySelectorAll("#apps .grid button").length === 3 && document.querySelectorAll("#apps .grid img").length === 2`)))); await sleep(300); await shot("apps-debug");
const answer = setInterval(() => { for (const e of seen.splice(0)) if (e.body?.k === "adb_want") tell({ k: "adb", port: 0, why: "debugging" }); }, 50);
await js(`[...document.querySelectorAll("#apps .grid button")].find((b) => /WhatsApp/.test(b.textContent)).click()`);
check("without debugging on the phone, it says what to do", !!(await until(() => js(`S.need === "debugging" && /Wireless debugging is off/.test($("apps").textContent)`), 30000)), trail().split("\n").filter((l) => /windows:/.test(l)).slice(-4).join(" | ")); clearInterval(answer); await shot("apps-need");
check("one adb, and it's ours", ps("(Get-Process adb -EA 0 | % Path) -join '|'").toLowerCase() === join(process.env.APPDATA, "app.carry.sync", "scrcpy", "adb.exe").toLowerCase(), ps("(Get-Process adb -EA 0 | % Path) -join '|'"));
const off = await js(`invoke("debug_set", { key: "debug", on: false }).then(() => "ok", String)`); await sleep(500);
check("switching it off removes it all", off === "ok" && !existsSync(sc) && !ps("(Get-Process adb -EA 0).Id"), off);
await js(`document.querySelector('[data-tab=settings]').click()`); await js(`$("settings").scrollTop = 420`); await sleep(300); await shot("settings-new");

// The installer's work.
check("the installer added the firewall rule, local network only", /LocalSubnet/i.test(ps("netsh advfirewall firewall show rule name=Yeet")));
check("Send to entry exists", existsSync(join(process.env.APPDATA, "Microsoft/Windows/SendTo/Yeet.lnk")));
check("starts with Windows", ps("(Get-ItemProperty HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run).Yeet").includes("--tray"));

ph.stdin.write("quit\n"); await sleep(500); app.kill(); await sleep(1500);
check("nothing keeps running after Yeet", !ps("(Get-Process YeetCalls,adb,scrcpy -EA 0).Id"));
console.log(failed ? `${failed} failed` : "all good"); process.exit(failed ? 1 : 0);
