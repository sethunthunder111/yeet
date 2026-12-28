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

// The installer's work.
check("the installer added the firewall rule, local network only", /LocalSubnet/i.test(ps("netsh advfirewall firewall show rule name=Yeet")));
check("Send to entry exists", existsSync(join(process.env.APPDATA, "Microsoft/Windows/SendTo/Yeet.lnk")));
check("starts with Windows", ps("(Get-ItemProperty HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Run).Yeet").includes("--tray"));

ph.stdin.write("quit\n"); await sleep(500); app.kill();
console.log(failed ? `${failed} failed` : "all good"); process.exit(failed ? 1 : 0);
