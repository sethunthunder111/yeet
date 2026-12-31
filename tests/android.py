#!/usr/bin/env python3
"""Drives the real APK on an emulator, with yeet-cli playing the laptop.
tests/android.py <yeet-cli> <apk> <out dir> <sync|files|update>
"update" starts from old.apk and installs the new one over it."""
import hashlib, json, os, re, subprocess, sys, threading, time
import xml.etree.ElementTree as ET

CLI, APK, OUT, PART = sys.argv[1:5]
T0 = time.time()
os.makedirs(OUT, exist_ok=True)
PKG = "app.carry.sync"
W = "/tmp/yeet-host"
failed = []


def sh(*a, t=60):
    return subprocess.run(["adb", *a], capture_output=True, text=True, timeout=t)


def adb(cmd, t=60):
    r = sh("shell", cmd, t=t)
    return (r.stdout + r.stderr).strip()


def check(name, ok, extra=""):
    print(f"{'PASS' if ok else 'FAIL'}  [{time.time() - T0:4.0f}s] {name}" + (f"  {extra}" if extra != "" else ""), flush=True)
    if not ok:
        failed.append(name)
        shot("failed-" + re.sub(r"\W+", "-", name)[:40])


def until(f, s=10):
    end = time.time() + s
    while True:
        v = f()
        if v:
            return v
        if time.time() > end:
            return None
        time.sleep(0.1)


def shot(name):
    with open(f"{OUT}/{name}.png", "wb") as f:
        subprocess.run(["adb", "exec-out", "screencap", "-p"], stdout=f, timeout=30)


def ui():
    # Looking at the screen fails now and then while something on it still moves.
    for _ in range(3):
        adb("rm -f /sdcard/u.xml; uiautomator dump --windows /sdcard/u.xml")
        try:
            return ET.fromstring(sh("exec-out", "cat", "/sdcard/u.xml").stdout)
        except ET.ParseError:
            time.sleep(1)
    return ET.Element("x")


def find(rx, tree=None):
    for n in (tree if tree is not None else ui()).iter():
        for k in ("text", "content-desc"):
            if re.search(rx, n.get(k) or ""):
                a = list(map(int, re.findall(r"-?\d+", n.get("bounds"))))
                return (a[0] + a[2]) // 2, (a[1] + a[3]) // 2
    return None


def tap(rx, s=12):
    p = until(lambda: find(rx), s)
    if p:
        adb(f"input tap {p[0]} {p[1]}")
    return p


class Host:
    def __init__(self):
        os.makedirs(W, exist_ok=True)
        self.seen = []
        self.p = subprocess.Popen([CLI, W + "/d", W + "/in", "LAPTOP", "desktop", "47631"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for l in self.p.stdout:
            e = json.loads(l)
            e["at"] = time.time()
            self.seen.append(e)

    def say(self, **c):
        self.p.stdin.write(json.dumps(c) + "\n")
        self.p.stdin.flush()

    def tell(self, body, blob=None):
        self.say(do="app", body=body, **({"blob_path": blob} if blob else {}))

    def got(self, f, s=10, since=0):
        return until(lambda: next((e for e in list(self.seen) if e["at"] >= since and f(e)), None), s)

    def body(self, k, s=10, since=0, **kv):
        return self.got(lambda e: (b := e.get("body") or {}).get("k") == k and all(b.get(x) == y for x, y in kv.items()), s, since)

    def end(self, sending, s=120, since=0):
        return self.got(lambda e: e.get("e") == "transfer" and e["sending"] == sending and e["state"] in ("done", "failed", "stopped"), s, since)


def sha(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        while b := f.read(1 << 20):
            h.update(b)
    return h.hexdigest()


def mbps(e):
    return f"{e['total'] / max(e['ms'], 1) / 1000:.0f} MB/s on the emulator" if e else "no result"


sdk = int(adb("getprop ro.build.version.sdk"))
print("Android", adb("getprop ro.build.version.release"), "sdk", sdk)
r = sh("install", "-r", "old.apk" if PART == "update" else APK, t=180)
check("installs", "Success" in r.stdout, r.stdout + r.stderr if "Success" not in r.stdout else "")
adb("pm grant app.carry.sync android.permission.POST_NOTIFICATIONS")
adb("settings put system screen_off_timeout 1800000; svc power stayon true; input keyevent 82; wm dismiss-keyguard")
# A slow test machine makes the system itself stutter. Its "not responding" box would cover our app.
adb("settings put global hide_error_dialogs 1")
if find("isn't responding"):
    tap("^Wait$", 3)
time.sleep(20 if sdk > 34 else 5)
adb("logcat -c")
h = Host()
h.say(do="open_pairing")
code = h.got(lambda e: e.get("e") == "pair_code")["code"]

adb(f"am start -W -n {PKG}/.MainActivity", t=90)
until(lambda: find("Type it instead"), 40)
for _ in range(4): # The slow test phone's own trouble, on top of our app.
    if not find("isn't responding"): break
    tap("^Wait$", 3); time.sleep(5)
shot("1-first-start")

# ---- pairing through the real screens ----
wrong = "111111" if code != "111111" else "222222"
tap("Type it instead"); time.sleep(1); adb(f"input text {wrong}")
check("a wrong code is refused, and says so", until(lambda: find("[Ww]rong code"), 30) and not h.got(lambda e: e.get("e") == "paired", 0.1))
if not until(lambda: find("Type it instead"), 10):
    adb("input keyevent 4")
    # On a slow machine that can leave the app altogether.
    if not until(lambda: find("Type it instead"), 5):
        adb(f"am start -W -n {PKG}/.MainActivity", t=90); until(lambda: find("Type it instead"), 30)
tap("Type it instead"); time.sleep(1); adb(f"input text {code}")
check("pairs with the typed code", h.got(lambda e: e.get("e") == "online", 30))
time.sleep(1.5); shot("2-paired")
check("battery level arrives", h.body("battery", 5))

adb(f"cmd deviceidle whitelist +{PKG}; pm grant {PKG} android.permission.READ_MEDIA_IMAGES; cmd notification allow_listener {PKG}/{PKG}.Notes")
adb(f"am start -n {PKG}/.MainActivity"); time.sleep(1.5); shot("3-less-to-set-up")
adb("input keyevent 3"); time.sleep(1)


def sync():
    # ---- screenshots, with the app in the background ----
    q = "content query --uri content://media/external/images/media --projection _id:is_pending:relative_path --sort '_id DESC'"
    t0 = time.time(); adb("logcat -c; input keyevent 120"); trace = []
    while time.time() < t0 + 20 and not h.body("clip", 0, t0, kind="image", shot=True):
        trace.append((round(time.time() - t0, 1), adb(q + " | head -1")[:90]))
    print("   how the file showed up:", [x for i, x in enumerate(trace) if i == 0 or x[1] != trace[i - 1][1]])
    print("   ", "\n    ".join(l[:170] for l in adb("logcat -d | grep -iE 'screenshot|ContentService|carry.sync' | head -25").splitlines()))
    e = h.body("clip", 20, t0, kind="image", shot=True)
    made = adb("date +%s.%N; ls -t /sdcard/Pictures/Screenshots/* | head -1 | xargs stat -c %y")
    check("a phone screenshot goes to the laptop by itself", e and e["blob_len"] > 1000, f"{e['at'] - t0:.1f} s after the key press, {e['blob_len'] // 1000} KB, arrived {time.strftime('%H:%M:%S', time.gmtime(e['at']))}, saved {made}" if e else "")
    time.sleep(2); n = sum(1 for e in h.seen if (e.get("body") or {}).get("shot"))
    check("and only once", n == 1, n)

    # Samsung saves JPGs in another folder. Listed the way its own app does it: through the photo list.
    def listed(folder, name):
        q = f"content query --uri content://media/external/images/media --projection _id:is_pending:relative_path --where \"_display_name='{name}'\""
        said = adb(f"content call --uri content://media --method scan_file --arg /storage/emulated/0/{folder}/{name}")
        for n in range(20):
            row = adb(q)
            if "Row" in row:
                return time.time(), row.strip()
            time.sleep(.5)
        return time.time(), f"never listed, the scan said {said!r}, the folder holds {adb(f'ls -l /sdcard/{folder}')!r}"
    name = "Screenshot_20261227_210801_One_UI_Home.jpg"
    # The app can be done with it before the command here is.
    t0 = time.time(); print("    ", adb(f"mkdir -p /sdcard/DCIM/Screenshots /sdcard/DCIM/Camera; screencap -p /data/local/tmp/s.png; cp /data/local/tmp/s.png /sdcard/DCIM/Screenshots/{name}; ls -l /data/local/tmp/s.png /sdcard/DCIM/Screenshots"))
    at, row = listed("DCIM/Screenshots", name)
    print("    listed after", round(at - t0, 1), "s:", row)
    e = h.body("clip", 20, t0, kind="image", shot=True)
    check("a screenshot in Samsung's folder goes too", e, f"{e['at'] - t0:.1f} s after taking it" if e else adb("logcat -d -s yeet:* | tail -8"))
    t0 = time.time(); adb(f"cp /data/local/tmp/s.png /sdcard/DCIM/Camera/20261227_1.jpg")
    at, row = listed("DCIM/Camera", "20261227_1.jpg")
    print("    listed after", round(at - t0, 1), "s:", row)
    check("an ordinary photo doesn't", "Row" in row and not h.body("clip", 8, t0, kind="image"), adb("logcat -d -s yeet:* | tail -8"))

    # ---- clipboard, laptop to phone, app in the background ----
    h.tell({"k": "clip", "kind": "text", "text": "hello-from-laptop"}); time.sleep(1)


    def field():
        for n in range(3):
            adb("am start -a android.intent.action.INSERT -t vnd.android.cursor.dir/contact")
            if until(lambda: find("^First name$"), 25): break
            # Those words are gone once something is typed there.
            if until(lambda: next((x for x in ui().iter() if "EditText" in (x.get("class") or "")), None) is not None, 2): break
            # The emulator's contacts app sometimes doesn't come up. That says nothing about Yeet.
            print("    contacts didn't open, once more"); adb("am force-stop com.google.android.contacts"); time.sleep(2)
        time.sleep(2)
        t = ui()
        for x in t.iter():
            if "EditText" in (x.get("class") or ""):
                a = list(map(int, re.findall(r"\d+", x.get("bounds"))))
                adb(f"input tap {(a[0] + a[2]) // 2} {(a[1] + a[3]) // 2}"); time.sleep(1)
                return True
        return False


    adb("input keyevent 3"); ok = field()
    adb("input keyevent 279"); time.sleep(1)
    check("text copied on the laptop pastes on the phone", ok and find("hello-from-laptop")); shot("4-pasted")

    # ---- clipboard, phone to laptop, with one tap ----
    adb("cmd statusbar add-tile app.carry.sync/.ClipTile")
    adb("input keycombination 113 29"); adb("input text zz"); time.sleep(1) # ctrl+A
    adb("input keycombination 113 29"); time.sleep(.5); adb("input keycombination 113 31"); time.sleep(1) # ctrl+A, ctrl+C
    t0 = time.time(); adb("cmd statusbar click-tile app.carry.sync/.ClipTile")
    e = h.body("clip", 10, t0, kind="text")
    check("one tap on the tile sends the phone's clipboard", e and e["body"]["text"].endswith("zz"), e and e["body"]["text"])
    time.sleep(3)

    # ---- clipboard, phone to laptop, no tap ----
    adb(f"settings put secure enabled_accessibility_services {PKG}/{PKG}.CopyWatch; settings put secure accessibility_enabled 1"); time.sleep(2)
    adb("cmd statusbar collapse"); field(); time.sleep(3)
    adb("input keycombination 113 29"); time.sleep(.5); adb("input text auto-copy-test"); time.sleep(1)
    check("typing over a selection keeps every letter", find("auto-copy-test$"))
    p = None
    for x in ui().iter():
        if "auto-copy-test" in (x.get("text") or "") and "EditText" in (x.get("class") or ""):
            a = list(map(int, re.findall(r"\d+", x.get("bounds"))))
            p = (a[0] + 130, (a[1] + a[3]) // 2) # On the words, not on the suggestion above the keyboard.
    if p:
        adb(f"input swipe {p[0]} {p[1]} {p[0]} {p[1]} 900"); time.sleep(1)
        c = find("^Copy$")
        shot("5-selected")
        # Reading the screen for this test switches every accessibility service off for a moment. Let ours come back.
        until(lambda: "Yeet" in adb("dumpsys accessibility | grep -A3 'Bound services'"), 10); time.sleep(3)
        print("   ", adb("dumpsys accessibility | grep -A2 -E 'Bound services|Enabled services'").replace("\n", " | ")[:400])
        # Select again, now that our service is back to see it. The menu comes up in the same place.
        for turn in range(4):
            adb(f"input tap {p[0] + 260} {p[1]}"); time.sleep(1.5); adb(f"input swipe {p[0]} {p[1]} {p[0]} {p[1]} {900 + 300 * turn}"); time.sleep(2)
            adb("logcat -c"); t0 = time.time()
            if c: adb(f"input tap {c[0]} {c[1]}")
            e = h.body("clip", 8, t0, kind="text")
            if e: break
            # Did the copy happen and we missed it, or did this slow machine never open the menu? The tile tells what's on the clipboard.
            t1 = time.time(); adb("cmd statusbar click-tile app.carry.sync/.ClipTile"); held = h.body("clip", 8, t1, kind="text")
            if held and "auto" in held["body"]["text"]: break
            print("    the menu wasn't there, once more"); time.sleep(2)
        check("copy on the phone reaches the laptop with no tap", e and "auto" in e["body"]["text"], f"{e['at'] - t0:.1f} s after pressing Copy" if e else f"field {p} copy {c}")
        print("    log:", adb("logcat -d -s yeet:*").replace("\n", " | ")[-700:])
        time.sleep(.5); shot("6-after-copy")
        # A copy that nothing on screen announces, caught when leaving the app.
        time.sleep(3); mark = time.time(); adb("input keycombination 113 29"); adb("input text second"); time.sleep(.5); adb("input keycombination 113 29"); time.sleep(.5); adb("input keycombination 113 31"); time.sleep(2.5)
        print("    texts that came over since:", [e["body"].get("text") for e in list(h.seen) if e["at"] > mark and (e.get("body") or {}).get("k") == "clip"])
        early = h.body("clip", 0, t0, kind="text", text="second") is not None
        t1 = time.time(); adb("input keyevent 3")
        e = h.got(lambda e: "second" in ((e.get("body") or {}).get("text") or ""), 15, t0)
        print("    and by the end:", [ev["body"].get("text") for ev in list(h.seen) if ev["at"] > mark and (ev.get("body") or {}).get("k") == "clip"])
        check("a copy without any label is caught when switching apps", e, ("caught at once" if early else f"{e['at'] - t1:.1f} s after leaving the app") if e else adb("logcat -d -s yeet:*")[-400:])
        # Does noticing copies ever disturb what's typed right after one? The same steps with it on and off, taking turns.
        field(); time.sleep(2)
        bad = {True: [], False: []}
        for n in range(8):
            watch = n % 2 == 0
            adb(f"settings put secure enabled_accessibility_services {f'{PKG}/{PKG}.CopyWatch' if watch else chr(34) * 2}"); time.sleep(2)
            adb("input keycombination 113 29"); adb("input text one%stwo%sthree"); time.sleep(.5)
            adb("input keycombination 113 59 21"); time.sleep(.3); adb("input keycombination 113 31") # select the last word, copy
            time.sleep(1.5); adb("input text fourfive"); time.sleep(.5)
            time.sleep(1.5)
            g = next((x.get("text") for x in ui().iter() if "EditText" in (x.get("class") or "") and x.get("focused") == "true"), None)
            if g != "one two fourfive": bad[watch].append(g)
        # These are keys of a plugged-in keyboard. They go to whatever has the focus, and a slow emulator is late with everything.
        print(f"    plugged-in keyboard after a copy, of 4 each: damaged with Yeet watching {bad[True]}, without {bad[False]}")
        # The keyboard on the screen is the one people use. Eight presses on one of its keys, right after a copy.
        adb("settings put secure show_ime_with_hard_keyboard 1"); field(); time.sleep(3)
        wd, ht = map(int, re.findall(r"(\d+)x(\d+)", adb("wm size"))[-1]); got = {True: [], False: []}
        # A look at the screen can fail on a slow machine. That's not the same as letters going missing, so look again.
        field_now = lambda: next((x for x in ui().iter() if "EditText" in (x.get("class") or "") and x.get("focused") == "true"), None)
        def text():
            t0 = time.time(); got_it = until(lambda: [x for x in [field_now()] if x is not None], 12) # An element without children counts as false.
            if not got_it:
                shot("6c-no-field"); print("    no field to read:", adb("dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'"), "|", adb("uiautomator dump --windows /sdcard/u.xml")[:200])
                return "unreadable"
            if time.time() - t0 > 4: print(f"    read the field after {time.time() - t0:.0f} s")
            return got_it[0].get("text") or ""
        for n in range(8):
            watch = n % 2 == 0
            adb(f"settings put secure enabled_accessibility_services {f'{PKG}/{PKG}.CopyWatch' if watch else chr(34) * 2}"); time.sleep(2)
            # The field can let go of the focus when the service is switched. Then nothing typed would count, with or without Yeet.
            if field_now() is None and (x := next((x for x in ui().iter() if "EditText" in (x.get("class") or "")), None)) is not None:
                a = list(map(int, re.findall(r"\d+", x.get("bounds")))); adb(f"input tap {(a[0] + a[2]) // 2} {(a[1] + a[3]) // 2}"); time.sleep(1.5)
            if field_now() is None: field(); time.sleep(2)
            adb("input keycombination 113 29"); adb("input text 12345"); time.sleep(1)
            adb("input keycombination 113 29"); time.sleep(.3); adb("input keycombination 113 31"); adb("input keyevent 123")
            adb("; ".join([f"input tap {wd // 2} {int(ht * .8)}; sleep 0.15"] * 8)); time.sleep(2)
            got[watch].append(text())
            if n == 0: shot("6b-screen-keyboard")
        print(f"    screen keyboard after a copy: with Yeet watching {got[True]}, without {got[False]}")
        full = lambda t: len(t) == 13 and t.startswith("12345")
        check("noticing copies doesn't harm typing on the screen's keyboard", sum(map(full, got[True])) >= sum(map(full, got[False])) > 0, got)
        adb("settings put secure show_ime_with_hard_keyboard 0")
        adb(f"settings put secure enabled_accessibility_services {PKG}/{PKG}.CopyWatch"); time.sleep(2); adb("input keyevent 3")
        # An authenticator marks its codes as private. They stay here, and the phone says so, until that is switched on.
        sh("push", "copy.dex", "/data/local/tmp/copy.dex")
        def secret(code):
            t = time.time()
            print("    private copy:", said := adb(f"CLASSPATH=/data/local/tmp/copy.dex app_process / Copy {code} 2>&1"))
            if said != "copied":
                check("the test can make a private copy", False, said[-200:])
            # Another app comes to the front, as after copying a code.
            adb("am start -a android.settings.SETTINGS"); time.sleep(3); adb("input keyevent 3")
            return t
        t0 = secret("771204")
        check("a private copy stays on the phone", not h.body("clip", 9, t0, kind="text", text="771204"))
        check("and the phone says so", until(lambda: "That copy stayed on your phone" in adb("dumpsys notification --noredact"), 5), adb("logcat -d -s yeet:*")[-300:])
        adb("monkey -p app.carry.sync -c android.intent.category.LAUNCHER 1"); time.sleep(3)
        for _ in range(5):
            if find("^Send private copies too$"):
                break
            adb("input swipe 500 1700 500 900 400"); time.sleep(1.5)
        shot("6-private"); on = tap("^Send private copies too$", 5); time.sleep(1); adb("input keyevent 3"); time.sleep(1)
        t0 = secret("358816")
        e = h.body("clip", 12, t0, kind="text", text="358816")
        check("with the setting on it goes to the laptop, marked as private", on and e and e["body"].get("private") is True, "" if e else adb("logcat -d -s yeet:*")[-300:])
    else:
        check("copy on the phone reaches the laptop with no tap", False, "no text field")

    # ---- notifications ----
    t0 = time.time()
    adb("cmd notification post -S bigtext -t 'Amma' tag1 'Lunch is ready'")
    e = h.body("notif", 10, t0, title="Amma")
    check("a notification goes to the laptop, with icon", e and "Lunch" in e["body"]["text"] and e.get("blob_len", 0) > 200)
    if e:
        h.tell({"k": "notif_dismiss", "key": e["body"]["key"]})
        check("dismissing it on the laptop clears it on the phone", until(lambda: "tag1" not in adb("dumpsys notification --noredact | grep 'NotificationRecord'"), 8))
    t0 = time.time(); sh("emu", "sms", "send", "5551234", "Are you home yet")
    e = h.body("notif", 20, t0)
    print("text message:", json.dumps(e and {**e["body"], "key": "..."}))
    if e and e["body"].get("reply") is not None:
        h.tell({"k": "notif_reply", "key": e["body"]["key"], "i": e["body"]["reply"], "text": "yes from the laptop"})
        adb("su 0 true")
        check("a reply typed on the laptop is sent by the phone", until(lambda: "yes from the laptop" in adb("content query --uri content://sms --projection body:type"), 12))
    t0 = time.time(); sh("emu", "sms", "send", "5559999", "Your verification code is 482913")
    e = h.body("notif", 15, t0)
    print(f"login code on sdk {sdk}:", e and e["body"]["text"])
    if sdk < 35:
        check("login codes come through on this Android", e and "482913" in e["body"]["text"])

    # ---- ring ----
    h.tell({"k": "ring", "on": True})
    check("rings on request", h.body("ringing", 8, on=True) and until(lambda: "app.carry.sync" in adb("dumpsys audio | grep -i 'state:started'") or "started" in adb("dumpsys audio | grep -A2 USAGE_ALARM"), 6))
    h.tell({"k": "ring", "on": False}); check("and stops", h.body("ringing", 8, on=False))



def core_alone():
    """The same Rust core as a bare program inside the emulator: what is the core, what is the app?"""
    print("    cpu:", adb("grep -m1 flags /proc/cpuinfo | tr ' ' '\\n' | grep -xE 'aes|avx|avx2|avx512f|ssse3|sse4_1|pclmulqdq' | tr '\\n' ' '"))
    sh("push", os.path.dirname(CLI) + "/../probe/yeet-cli", "/data/local/tmp/yc"); adb("chmod 755 /data/local/tmp/yc")
    f = W + "/probe.bin"; subprocess.run(f"head -c {200 << 20} /dev/urandom > {f}", shell=True, check=True)
    for out in ("/data/local/tmp/o", "/sdcard/Download/o"):
        ph = subprocess.Popen(["adb", "shell", f"/data/local/tmp/yc /data/local/tmp/d{len(out)} {out} probe phone {47700 + len(out)}"], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, text=True)
        t0 = time.time(); h.say(do="open_pairing"); u = h.got(lambda e: e.get("e") == "pair_code", 5, t0)["uri"]
        ph.stdin.write(json.dumps({"do": "join_uri", "uri": u.split("&a=")[0] + "&a=10.0.2.2:47631"}) + "\n"); ph.stdin.flush()
        on = h.got(lambda e: e.get("e") == "online", 20, t0)
        if on:
            t0 = time.time(); h.say(do="send", to=on["id"], files=[{"path": f}]); time.sleep(1)
            if out.startswith("/data"):
                print(adb("top -b -H -n 2 -d 1 -m 10 | tail -10"))
            e = h.end(True, 90, t0); print(f"    core alone into {out}:", mbps(e), flush=True)
            h.say(do="unpair", id=on["id"])
        else:
            print("    probe did not connect")
        time.sleep(1); ph.stdin.write("quit\n"); ph.stdin.flush(); time.sleep(1); ph.kill()


def files():
    # ---- files ----
    # What this emulator can do at all, without our app, to read the numbers below.
    srv = subprocess.Popen("head -c 40000000 /dev/zero | nc -l -p 5555 -q 1", shell=True)
    time.sleep(.5); a = time.time(); adb("nc -w 5 10.0.2.2 5555 < /dev/null > /dev/null", 90); a = 40 / max(time.time() - a, .01)
    b = time.time(); adb("dd if=/dev/zero of=/sdcard/Download/x bs=1048576 count=60; sync; rm /sdcard/Download/x", 90); b = 63 / (time.time() - b)
    c = time.time(); adb("mkdir /sdcard/Download/n; cd /sdcard/Download/n; for i in $(seq 200); do echo $i > $i.jpg; done; rm -r /sdcard/Download/n", 90); c = time.time() - c
    print(f"    bare emulator: network {a:.0f} MB/s, storage {b:.0f} MB/s, making 200 small files {c:.1f} s", flush=True)
    srv.kill()
    # Zeroes are kind to an emulator. Real bytes, from the network to its storage and back, still without our app.
    import socket
    raw = os.urandom(100 << 20); ls = socket.create_server(("", 5556)); ls.settimeout(20)
    p = subprocess.Popen(["adb", "shell", "nc 10.0.2.2 5556 < /dev/null > /data/local/tmp/raw"]); c = ls.accept()[0]
    a = time.time(); c.sendall(raw); c.close(); p.wait(60); a = time.time() - a; n = int(adb("stat -c %s /data/local/tmp/raw") or 0)
    p = subprocess.Popen(["adb", "shell", "nc 10.0.2.2 5556 < /data/local/tmp/raw"]); c = ls.accept()[0]; c.settimeout(60)
    b = time.time(); m = 0
    while m < n and (x := c.recv(1 << 20)): m += len(x)
    b = time.time() - b; c.close(); p.kill(); ls.close(); adb("rm /data/local/tmp/raw")
    print(f"    bare emulator, real bytes: {n >> 20} MB in to storage {n / 1e6 / a:.0f} MB/s, {m >> 20} MB back out {m / 1e6 / b:.0f} MB/s", flush=True)
    core_alone()
    big = W + "/movie.bin"
    subprocess.run(f"head -c {60 << 20} /dev/urandom > {big}", shell=True, check=True)
    t0 = time.time(); h.say(do="send", files=[{"path": big}]); time.sleep(.2)
    adb(f"am start -n {PKG}/.MainActivity"); time.sleep(.6); shot("7-receiving")
    e = h.end(True, 180, t0)
    D = "/sdcard/Download/Yeet"
    check("60 MB laptop to phone, same bytes", e and e["state"] == "done" and adb(f"sha256sum {D}/movie.bin", 90).startswith(sha(big)), mbps(e))

    adb("input keyevent 3"); time.sleep(2)
    print("    load at rest:\n" + adb("top -b -H -n 2 -d 2 -m 12 | tail -12"), flush=True)
    os.rename(big, W + "/again.bin"); t0 = time.time(); h.say(do="send", files=[{"path": W + "/again.bin"}]); time.sleep(3)
    print("    load while receiving:\n" + adb("top -b -H -n 2 -d 2 -m 12 | tail -12"), flush=True)
    e = h.end(True, 180, t0); os.rename(W + "/again.bin", big)
    print("    the same 60 MB with the app closed:", mbps(e), flush=True)
    small = W + "/Trip"
    for i in range(1000):
        os.makedirs(f"{small}/{i % 9}", exist_ok=True)
        open(f"{small}/{i % 9}/{i}.jpg", "wb").write(os.urandom(20000 + i * 20))
    t0 = time.time(); h.say(do="send", files=[{"path": small}])
    e = h.end(True, 400, t0)
    want = {f"{i % 9}/{i}.jpg": hashlib.md5(open(f"{small}/{i % 9}/{i}.jpg", "rb").read()).hexdigest() for i in range(1000)}
    have = {l.split("  ")[1][2:]: l.split()[0] for l in adb(f"cd {D}/Trip && find . -type f -exec md5sum {{}} +", 90).splitlines() if "  " in l}
    check("1000 small files in folders, same bytes", e and e["state"] == "done" and want == have, f"{e['ms'] / 1000:.1f} s, all bytes there after {next((x['at'] for x in h.seen if x.get('name') == 'Trip' and x['bytes'] == x['total'] and x['at'] > t0), 0) - t0:.1f} s" if e else "")

    adb(f"mkdir -p /sdcard/DCIM/t; cp {D}/movie.bin '/sdcard/DCIM/t/my photo.jpg'")
    adb("content call --uri content://media --method scan_file --arg '/sdcard/DCIM/t/my photo.jpg'"); time.sleep(3)
    row = adb("content query --uri content://media/external/images/media --projection _id:_display_name")
    mid = re.search(r"_id=(\d+), _display_name=my photo", row)
    if mid:
        t0 = time.time()
        adb(f"am start -a android.intent.action.SEND -t image/jpeg --eu android.intent.extra.STREAM content://media/external/images/media/{mid[1]} --grant-read-uri-permission -n {PKG}/.ShareActivity")
        e = h.end(False, 180, t0)
        check("60 MB phone to laptop from the share sheet, same bytes", e and e["state"] == "done" and sha(e["paths"][0]) == sha(big), mbps(e) + " " + str(e and e.get("error")))
    else:
        check("60 MB phone to laptop from the share sheet, same bytes", False, "media row missing: " + row[:200])

    # ---- the rest of the share sheet ----
    adb("mkdir -p /sdcard/DCIM/t; for i in 1 2 3; do head -c 300000 /dev/urandom > /sdcard/DCIM/t/many$i.jpg; done; for i in 1 2 3; do content call --uri content://media --method scan_file --arg /sdcard/DCIM/t/many$i.jpg; done"); time.sleep(3)
    # Like a person would: pick three pictures in the Files app, press Share, press Yeet.
    adb("am start -a android.intent.action.VIEW -d content://com.android.externalstorage.documents/document/primary%3ADCIM%2Ft -t vnd.android.document/directory")
    p = until(lambda: find("^many1.jpg$"), 25)
    if p:
        adb(f"input swipe {p[0]} {p[1]} {p[0]} {p[1]} 1200"); time.sleep(1.5); tap("^many2.jpg$", 5); time.sleep(1); tap("^many3.jpg$", 5); time.sleep(1)
        shot("9-picked"); tap("^Share", 6); time.sleep(4); y = until(lambda: find("^Yeet$"), 15)
        if not y:
            adb("input swipe 500 1900 500 700 300"); time.sleep(2); y = until(lambda: find("^Yeet$"), 8)
        shot("10-share-sheet"); t0 = time.time(); tap("^Yeet$", 5)
        e = h.end(False, 60, t0)
        ok = e and e["state"] == "done" and e["files"] == 3 and all(adb(f"sha256sum /sdcard/DCIM/t/{os.path.basename(x)}").startswith(sha(x)) for x in e["paths"])
        check("three pictures picked in Files go through the share menu, same bytes", ok, "" if ok else f"{y} {e}")
    else:
        shot("9-picked"); check("three pictures picked in Files go through the share menu, same bytes", False, "Files app didn't open")
    t0 = time.time(); adb(f"am start -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT 'just some text' -n {PKG}/.ShareActivity")
    check("shared text lands on the laptop's clipboard", h.body("clip", 15, t0, kind="text", text="just some text") and not h.body("url", 1, t0))
    t0 = time.time(); adb(f"am start -a android.intent.action.SEND -t text/plain --es android.intent.extra.TEXT 'https://example.com/a?b=1' -n {PKG}/.ShareActivity")
    check("a shared link opens on the laptop", h.body("url", 15, t0, url="https://example.com/a?b=1"))
    r = adb("cmd package query-activities --brief -a android.intent.action.SEND_MULTIPLE -t image/jpeg; cmd package query-activities --brief -a android.intent.action.SEND -t application/pdf")
    check("listed in the share sheet for one and for several files", r.count(f"{PKG}/.ShareActivity") == 2)

    # ---- cable pulled halfway ----
    huge = W + "/huge.bin"
    subprocess.run(f"head -c {160 << 20} /dev/urandom > {huge}", shell=True, check=True)
    t0 = time.time(); h.say(do="send", files=[{"path": huge}])
    h.got(lambda e: e.get("e") == "transfer" and e["name"] == "huge.bin" and e["bytes"] > e["total"] * .3, 60, t0)
    adb("cmd connectivity airplane-mode enable"); off = h.got(lambda e: e.get("e") == "offline", 90, t0); time.sleep(2)
    at = max((e["bytes"] for e in h.seen if e.get("name") == "huge.bin"), default=0)
    t1 = time.time(); adb("cmd connectivity airplane-mode disable")
    e = h.end(True, 200, t0)
    low = min((x["bytes"] for x in h.seen if x.get("name") == "huge.bin" and x["at"] > t1 + 1 and x["bytes"] > 0), default=0)
    check("160 MB survives losing the network halfway, same bytes", e and e["state"] == "done" and adb(f"sha256sum {D}/huge.bin", 90).startswith(sha(huge)), f"cut at {at >> 20} MB, went on from {low >> 20} MB")
    adb(f"am start -n {PKG}/.MainActivity"); time.sleep(1); shot("8-files")
    check("nothing half finished left behind", "Unfinished" not in adb(f"ls {D}"))

    # ---- the laptop offers a hotspot that isn't there: the files must not care ----
    adb(f"pm grant {PKG} android.permission.NEARBY_WIFI_DEVICES; am start -n {PKG}/.MainActivity"); time.sleep(1)
    t0 = time.time(); h.say(do="send", files=[{"path": huge}]); time.sleep(3)
    h.tell({"k": "direct", "ssid": "DIRECT-yt-Yeet-none", "pass": "0123456789abcdef", "port": 47631})
    no = h.body("direct_no", 70, t0); e = h.end(True, 200, t0)
    check("a hotspot that can't be joined changes nothing, the files still arrive", no and e and e["state"] == "done", no and no["body"]["why"])
    print("   ", adb("logcat -d -s yeet:* | grep -i direct | tail -8").replace("\n", "\n    "))
    # ---- the connection check ----
    t0 = time.time(); h.tell({"k": "check", "up": True}); n = 0
    while time.time() - t0 < 14:
        c = len([x for x in list(h.seen) if x["at"] >= t0 and (x.get("body") or {}).get("k") == "probe"])
        for _ in range(c - n): h.tell({"k": "probe_ok"})
        n = c; time.sleep(.02)
    p = h.body("said", 5, t0)
    check("the phone's half of the connection check", n > 5 and p and "0% of 10" in p["body"]["text"] and h.body("router", 1, t0), f"{n} blocks in 8 s, {p and p['body']['text']}")
    t0 = time.time(); h.tell({"k": "want_log"}); l = h.body("log", 10, t0)
    check("the phone hands over its log", l and "check: phone to laptop" in l["body"]["text"] and "packets resent" in l["body"]["text"], l and l["body"]["text"][-1500:])
    check("and the phone is still on its Wi-Fi", "10.0.2" in adb("ip -4 addr show wlan0"), adb("ip -4 addr | grep inet"))

    # ---- the cable: adb stands in for Windows' own access to the phone ----
    me = h.got(lambda e: e.get("e") == "online")["id"]; C = f"/sdcard/Android/media/{PKG}/cable"
    check("the phone marks its cable folder", f"id-{me[:16]}" in adb(f"ls {C}"), adb(f"ls -la {C}"))
    def plug(short=False):
        t = "pack-" + os.urandom(8).hex(); t0 = time.time()
        adb(f"echo -n hello > {C}/{t}"); h.tell({"k": "cable", "test": t})
        ok = h.body("cable_ok", 12, t0) is not None; h.say(do="cable_adb", id=me, dir=C, short=short)
        return ok
    packs = lambda t0, put: sum(1 for e in h.seen if e.get("e") == "pack" and e["ok"] and e["put"] == put and e["at"] > t0)
    check("the phone can read what a cable left there", plug(), adb("logcat -d -s yeet:* | tail -4"))
    wired = W + "/wired.bin"; subprocess.run(f"head -c {120 << 20} /dev/urandom > {wired}", shell=True, check=True)
    t0 = time.time(); h.say(do="send", files=[{"path": wired}]); e = h.end(True, 200, t0)
    check("120 MB to the phone all by cable, same bytes", e and e["state"] == "done" and packs(t0, True) == 1 and adb(f"sha256sum {D}/wired.bin", 90).startswith(sha(wired)), f"{mbps(e)}, {packs(t0, True)} packs")
    if mid:
        t0 = time.time()
        adb(f"am start -a android.intent.action.SEND -t image/jpeg --eu android.intent.extra.STREAM content://media/external/images/media/{mid[1]} --grant-read-uri-permission -n {PKG}/.ShareActivity")
        e = h.end(False, 180, t0)
        check("60 MB from the phone all by cable, same bytes", e and e["state"] == "done" and 3 < packs(t0, False) < 9 and sha(e["paths"][0]) == sha(big), f"{mbps(e)}, {packs(t0, False)} packs")
    # Laptops that can't write one long file.
    os.rename(wired, W + "/short.bin"); wired = W + "/short.bin"; plug(True)
    t0 = time.time(); h.say(do="send", files=[{"path": wired}]); e = h.end(True, 200, t0)
    check("and as many short files, same bytes", e and e["state"] == "done" and packs(t0, True) > 7 and adb(f"sha256sum {D}/short.bin", 90).startswith(sha(wired)), f"{mbps(e)}, {packs(t0, True)} packs")
    plug()
    n = "pack-" + os.urandom(8).hex(); adb(f"head -c 4194304 /dev/zero > {C}/{n}"); t0 = time.time(); h.tell({"k": "cable_check", "names": [n]})
    p = h.body("said", 60, t0)
    check("the phone's half of the cable check", p and "read 4 MB" in p["body"]["text"] and "wrote 64 MB" in p["body"]["text"] and n not in adb(f"ls {C}"), p and p["body"]["text"])
    os.rename(wired, W + "/pulled.bin"); wired = W + "/pulled.bin"
    t0 = time.time(); h.say(do="send", files=[{"path": wired}])
    h.got(lambda e: e.get("e") == "pack" and e["put"], 30, t0); time.sleep(.5); h.say(do="cable_cut")
    lost = h.got(lambda e: e.get("e") == "route_lost", 40, t0); h.tell({"k": "cable_off"})
    e = h.end(True, 200, t0)
    check("pulling the cable halfway loses nothing", lost and e and e["state"] == "done" and adb(f"sha256sum {D}/pulled.bin", 90).startswith(sha(wired)), mbps(e))
    until(lambda: "pack-" not in adb(f"ls {C}"), 45)
    check("no packs left on the phone", "pack-" not in adb(f"ls {C}"), adb(f"ls {C}"))

    # ---- after a restart of the phone ----
    adb("input keyevent 3")
    t0 = time.time(); sh("reboot"); time.sleep(8); sh("wait-for-device", t=120)
    until(lambda: adb("getprop sys.boot_completed") == "1", 120); t1 = time.time()
    check("reconnects by itself after the phone restarts", h.got(lambda e: e.get("e") == "online", 90, t0 + 5), f"{time.time() - t1:.0f} s after boot")



def update():
    version = lambda: " ".join(re.findall(r"version(?:Name|Code)=\S+", adb(f"dumpsys package {PKG}"))[:2])
    was, t0 = version(), time.time()
    r = sh("install", "-r", APK, t=180)
    check("installs over the older version", "Success" in r.stdout and version() != was, f"{was} -> {version()} {r.stderr}")
    # Nothing is opened or pressed here: it should come back by itself, still paired.
    check("still paired, and connects again by itself", h.got(lambda e: e.get("e") == "online", 60, t0 + 1))
    adb(f"am start -W -n {PKG}/.MainActivity", t=90)
    check("opens on the paired screen", until(lambda: find("Send clipboard"), 40)); shot("9-updated")
    t0 = time.time(); src = W + "/after.bin"; open(src, "wb").write(os.urandom(3_000_000))
    h.say(do="send", files=[{"path": src}]); e = h.end(True, 60, t0)
    check("a file still goes to it", e and e["state"] == "done", mbps(e))


def apps_and_calls():
    PIC = W + "/live.h264"
    me = h.got(lambda e: e.get("e") == "online")["id"]
    def pictures(since): return [e for e in list(h.seen) if e.get("e") == "live" and e["at"] >= since and e["body"].get("k") == "pic"]
    def last_picture(name):
        """The newest picture as the laptop would show it: size, how much of it is light, and its middle."""
        f = f"{OUT}/{name}.png"
        r = subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", PIC, "-update", "1", f], capture_output=True, text=True, timeout=120)
        if not os.path.exists(f): print("    ffmpeg:", r.stderr[-300:]); return 0
        d = subprocess.run(["ffmpeg", "-v", "error", "-i", f, "-vf", "scale=48:96,format=gray", "-f", "rawvideo", "-"], capture_output=True).stdout
        return sum(b > 60 for b in d) / max(len(d), 1)
    def phone_light():
        d = subprocess.run("adb exec-out screencap -p | ffmpeg -v error -i - -vf scale=48:96,format=gray -f rawvideo -", shell=True, capture_output=True).stdout
        return sum(b > 60 for b in d) / max(len(d), 1)
    live = lambda **m: h.say(do="live", id=me, body=m)
    def click(x, y): live(k="d", x=x, y=y); time.sleep(.12); live(k="u", x=x, y=y)
    top = lambda: adb("dumpsys activity activities | grep -m1 -E 'topResumedActivity|ResumedActivity'")

    # ---- calls ----
    if "telephony" in adb("pm list features | grep 'android.hardware.telephony$'"):
        t0 = time.time(); sh("emu", "gsm", "call", "5551234"); time.sleep(4)
        e = h.body("call", 3, t0, id="phone")
        check("without the permission a phone call isn't taken for ours to answer", not e, e)
        sh("emu", "gsm", "cancel", "5551234"); time.sleep(2)
        t0 = time.time(); adb(f"pm grant {PKG} android.permission.READ_PHONE_STATE; pm grant {PKG} android.permission.ANSWER_PHONE_CALLS; am start -n {PKG}/.MainActivity"); time.sleep(3)
        h.say(do="nudge"); adb("cmd connectivity airplane-mode enable"); h.got(lambda e: e.get("e") == "offline", 90, t0); adb("cmd connectivity airplane-mode disable")
        check("the phone says it can take calls once allowed", h.body("can_call", 60, t0, on=True), [e["body"] for e in h.seen if (e.get("body") or {}).get("k") == "can_call"][-2:]); time.sleep(3)
        t0 = time.time(); sh("emu", "gsm", "call", "5551234")
        e = h.got(lambda e: (b := e.get("body") or {}).get("k") == "call" and b.get("state") == "ringing" and re.sub(r"\D", "", b.get("who", "")).endswith("5551234"), 15, t0)
        check("a ringing phone shows on the laptop, with who it is", e, f"{e['at'] - t0:.1f} s, {e['body']}" if e else [x["body"] for x in h.seen if (x.get("body") or {}).get("k") == "call"])
        shot("20-ringing"); t0 = time.time(); h.tell({"k": "call_do", "id": "phone", "act": "answer"})
        e = h.body("call", 10, t0, state="talking")
        check("answering from the laptop picks it up", e and until(lambda: "mCallState=2" in adb("dumpsys telephony.registry | grep mCallState"), 6), f"{e['at'] - t0:.1f} s" if e else h.body("call_no", 1, t0))
        time.sleep(2); shot("21-in-a-call"); t0 = time.time(); h.tell({"k": "call_do", "id": "phone", "act": "end"})
        check("hanging up from the laptop ends it", h.body("call", 10, t0, state="none") and until(lambda: "mCallState=0" in adb("dumpsys telephony.registry | grep -m1 mCallState"), 6))
        time.sleep(3); t0 = time.time(); sh("emu", "gsm", "call", "5559876"); h.body("call", 15, t0, state="ringing"); time.sleep(1)
        t0 = time.time(); h.tell({"k": "call_do", "id": "phone", "act": "end"})
        check("declining from the laptop", h.body("call", 10, t0, state="none"))
        check("a call isn't also sent as an ordinary notification", not any((e.get("body") or {}).get("k") == "notif" and "555" in e["body"]["title"] + e["body"]["text"] and "issed" not in str(e["body"]) for e in h.seen))
        sh("emu", "gsm", "cancel", "5559876"); time.sleep(2)
    else: print("    this emulator has no phone in it")

    # ---- an app on the laptop, Android's own way ----
    if os.path.exists(PIC): os.remove(PIC)
    adb(f"settings put secure enabled_accessibility_services {PKG}/{PKG}.Control; settings put secure accessibility_enabled 1"); time.sleep(3)
    adb("input keyevent 3"); time.sleep(1)
    adb("input keyevent 26"); time.sleep(2); t0 = time.time(); h.tell({"k": "screen_want", "cover": True})
    check("a dark phone is told to be unlocked first", h.body("screen", 8, t0, state="unlock"))
    adb("input keyevent 224; wm dismiss-keyguard"); 
    e = h.body("screen", 15, t0, state="asking") or h.body("screen", 1, t0, state="tap")
    if e and not until(lambda: find("[Ss]hare|[Rr]ecord|cast"), 8) and h.body("screen", 1, t0, state="tap"):
        print("    by way of the notification"); adb("cmd statusbar expand-notifications"); time.sleep(3); tap("Show an app on your laptop", 8)
    check("then Android's own question comes up", e and until(lambda: find("[Ss]hare|[Rr]ecord|cast"), 15), e and e["body"]); shot("22-the-question")
    print("    it says:", [n.get("text") for n in ui().iter() if n.get("text")][:20])
    one = find("one app|single app")
    if not one: print("    no choice of one app here, only the whole screen")
    if (p := find("entire screen")) and not find("^Next$|^Share screen$") or p: tap("entire screen", 3); time.sleep(1.5); tap("one app|single app", 4); time.sleep(1)
    shot("23-one-app"); t1 = time.time(); tap("^Next$|^Start$|^Share$|^Share screen$|^Start now$", 6); time.sleep(4); shot("24-which-app")
    print("    then:", [n.get("text") for n in ui().iter() if n.get("text")][:20])
    p = find("^Settings$")
    if not p: adb("input swipe 500 1800 500 900 400"); time.sleep(1.5); p = find("^Settings$")
    if p: adb(f"input tap {p[0]} {p[1]}")
    # Looking at the screen for this test switches every accessibility service off for a moment. No more looking from here.
    on = h.body("screen", 15, t1, state="on"); time.sleep(6)
    ps = pictures(t1)
    check("the app's picture arrives", on and len(ps) > 1 and ps[0]["body"]["key"], f"{len(ps)} pictures, first after {ps[0]['at'] - t1:.1f} s, {ps[0]['body']}, {on['body']}" if ps and on else (on, adb("logcat -d -s yeet:* | tail -12")))
    print("    in front:", top())
    if not one:
        check("the cover is in the picture of a whole screen", last_picture("25-covered") < .05 and phone_light() < .05)
        # What the laptop does when it notices.
        h.tell({"k": "screen_cover", "on": False}); adb("am start -a android.settings.SETTINGS"); time.sleep(5)
    a, b = last_picture("25-on-the-laptop"), phone_light(); shot("26-on-the-phone")
    if not one: check("without the cover both show the app", a > .3 and b > .3, f"light on the laptop {a:.0%}, on the phone {b:.0%}")
    else: check("the laptop sees the app while the phone itself is black", a > .3 and b < .05, f"light on the laptop {a:.0%}, on the phone {b:.0%}")
    dim = lambda: re.findall(r"\S*[bB]rightness\S*=\s*0(?:\.0+)?\b", adb("dumpsys window | grep -iE 'brightness'; dumpsys power | grep -iE 'BrightnessOverride'; dumpsys display | grep -iE 'BrightnessOverride|brightness state|currentBrightness'"))
    print("    brightness, covered:" if one else "    brightness:", dim()[:6], adb("dumpsys display | grep -iE 'mBrightnessReason|mScreenBrightness|mLastUserSetScreenBrightness|override' | head -8").replace("\n", " | ")[:900])
    print("    cover:", adb("dumpsys window windows | grep -A12 -i 'accessibility overlay\\|2032\\|ACCESSIBILITY_OVERLAY' | head -30"))
    # Through the cover: scroll, then press something.
    was = last_picture("27-before-scroll"); n0 = len(pictures(0)); t0 = time.time()
    live(k="d", x=.5, y=.75)
    for i in range(20): live(k="m", x=.5, y=.75 - i * .02); time.sleep(.016)
    live(k="u", x=.5, y=.36); time.sleep(2)
    q = pictures(t0); check("dragging on the laptop scrolls the app under the cover", len(q) > 5, f"{len(q)} new pictures, the first after {(q[0]['at'] - t0) * 1000:.0f} ms" if q else adb("logcat -d -s yeet:* | tail -8")); last_picture("28-after-scroll")
    before = top(); click(.5, .5); time.sleep(3); after = top()
    check("a click opens what's under it", before != after or "SubSettings" in after or "Settings" in after and len(pictures(t0)) > len(q) + 2, f"{before} -> {after}"); last_picture("29-after-click")
    live(k="back"); time.sleep(2); check("back goes back", top() != after or before == after, top())
    # Typing, into the search of the Settings app.
    adb("am start -a android.settings.APP_SEARCH_SETTINGS"); time.sleep(4); t0 = time.time()
    live(k="text", t="hello from ලැප්ටොප්"); time.sleep(1.5); live(k="key", code=67, meta=0); time.sleep(2); last_picture("30-typed")
    typed = [n.get("text") for n in ui().iter() if "EditText" in (n.get("class") or "")]
    check("typing on the laptop lands in the phone's text box, in any script", any("hello from" in (t or "") for t in typed), typed); time.sleep(4)
    print("    how it went:", "\n      ".join(adb("logcat -d -s yeet:* | grep -E 'screen|control' | tail -14").splitlines()))
    h.tell({"k": "screen_cover", "on": False}); time.sleep(2); check("the cover comes off on request", phone_light() > .2, f"{phone_light():.0%}")
    h.tell({"k": "screen_cover", "on": True}); time.sleep(1.5); t0 = time.time(); adb("input keyevent 26")
    off = h.body("screen", 10, t0, state="off"); check("the power button ends it, as the cover says", off, off and off["body"])
    adb("input keyevent 224; wm dismiss-keyguard"); time.sleep(2)
    if not off: h.tell({"k": "screen_stop"}); off = h.body("screen", 8, t0, state="off")
    time.sleep(1.5); check("when it ends, the cover is gone and nothing keeps showing", off and phone_light() > .1 and not adb(f"dumpsys media_projection | grep -i {PKG}"), f"{phone_light():.0%} {adb('dumpsys media_projection | tail -5')}"); shot("31-after")
    t0 = time.time(); h.tell({"k": "screen_want", "cover": True}); h.body("screen", 10, t0, state="asking"); time.sleep(2); tap("^Cancel$", 8)
    check("a no on the phone is a no", h.body("screen", 10, t0, state="off"), "")


def debugging():
    """The debugging way, with the real scrcpy on this side and the same code the Windows app runs."""
    me = h.got(lambda e: e.get("e") == "online")["id"]
    def do(act, s=60, **c):
        t0 = time.time(); h.say(do="mirror", act=act, id=me, **c); e = h.got(lambda e: e.get("e") == "mirror" and e["act"] == act, s, t0)
        return e or {"ok": False, "said": "no answer"}
    said = lambda n=6: [e["text"] for e in h.seen if e.get("e") == "said"][-n:]
    t0 = time.time(); h.tell({"k": "apps_want", "have": ""}); e = h.body("apps", 25, t0)
    check("the phone lists its apps with pictures", e and any(a["pkg"] == "com.android.settings" for a in e["body"]["list"]) and e["blob_len"] == sum(a["len"] for a in e["body"]["list"]), f"{len(e['body']['list'])} apps, {e['blob_len'] // 1000} KB, {e['at'] - t0:.1f} s" if e else "")
    if e: t0 = time.time(); h.tell({"k": "apps_want", "have": e["body"]["tag"]}); check("and doesn't send the same list twice", not h.body("apps", 6, t0))
    displays = lambda: adb("dumpsys display | grep -c 'uniqueId \\\"virtual:com.android.shell'")
    # The emulator counts as a phone on a cable.
    if os.environ.get("YEET_CABLE") == "1":
        r = do("open", app="com.android.settings", name="Settings"); check("on a cable, an app opens in its own window", r["ok"], f"{r['said']} {said()}")
        time.sleep(10); subprocess.run(f"import -window root {OUT}/40-app-window.png", shell=True)
        d = adb("dumpsys activity displays | grep -E 'Display #|displayId=|topResumedActivity|mFocusedApp' | head -20"); print("   ", d.replace("\n", "\n    ")[:1500])
        state = adb("dumpsys display | grep -m3 -E 'mScreenState=|mState=|state (ON|OFF)'"); print("    phone's screen:", state.replace("\n", " | ")[:400])
        o = [e for e in h.seen if e.get("e") == "mirror"][-1]
        check("the app is on a screen of its own", "scrcpy" in adb("dumpsys display | grep -i scrcpy | head -2"), said(8))
        r = do("open", app="com.google.android.contacts", name="Contacts"); time.sleep(10); subprocess.run(f"import -window root {OUT}/41-two-windows.png", shell=True)
        r = do("end"); check("two at once, and all gone at the end", len(r.get("open", [])) == 0 and until(lambda: "scrcpy" not in adb("dumpsys display | grep -i 'scrcpy'"), 10), r)
        return
    r = do("reach")
    # Now and then the emulator announces itself to our adb after all, like a phone on a cable.
    for _ in range(3):
        if not str(r["said"]).startswith("emulator-"): break
        print("    seen as a phone on a cable:", subprocess.run([os.environ["YEET_SCRCPY"] + "/adb", "-P", "5038", "devices"], capture_output=True, text=True).stdout.strip()); time.sleep(6); r = do("reach")
    check("with debugging off, it says so", not r["ok"] and r["said"] == "debugging", r)
    # A person's steps on the phone.
    h.tell({"k": "adb_setup"}); time.sleep(1); check("the phone gets an invitation to the steps", "debugging way" in adb("dumpsys notification --noredact | grep 'android.title'"))
    # Seven taps on the build number also open the page's door. Flipping the setting alone leaves it shut.
    print("    the door:", adb("su 0 pm enable 'com.android.settings/com.android.settings.Settings$DevelopmentSettingsDashboardActivity'"))
    adb("settings put global development_settings_enabled 1; settings put global adb_wifi_enabled 1"); time.sleep(3); shot("42-allow-this-network")
    tap("Always allow", 4); tap("^Allow$", 4); time.sleep(2)
    adb(f"am start -n {PKG}/.MainActivity"); time.sleep(2); shot("43-steps"); there = tap("Open developer options", 20); time.sleep(4)
    print("    the button:", there, "| in front:", adb("dumpsys activity activities | grep -m1 -E 'topResumedActivity|ResumedActivity'"), "|", [n.get("text") for n in ui().iter() if n.get("text")][:12])
    check("the button opens developer options", "ettings" in adb("dumpsys activity activities | grep -m1 -E 'topResumedActivity|ResumedActivity'"))
    if "adb_wifi_enabled=1" not in adb("settings list global | grep adb_wifi"): print("    wireless debugging won't stay on:", adb("settings get global adb_wifi_enabled"))
    for k in range(40):
        if (p := find("^Wireless debugging$")): break
        # Slowly down, then slowly back up: a fast swipe can fly past it.
        adb("input swipe 500 1600 500 800 700" if k < 20 else "input swipe 500 800 500 1600 700"); time.sleep(.6)
    if p: adb(f"input tap {p[0]} {p[1]}"); time.sleep(2.5)
    shot("44-wireless-debugging"); tap("Pair device with pairing code", 8); time.sleep(3); shot("45-code")
    t = " ".join(n.get("text") or "" for n in ui().iter()); code = re.search(r"\b(\d{6})\b", t); at = re.search(r"\d+\.\d+\.\d+\.\d+:(\d+)", t)
    print("    the box shows:", bool(code), at and at[0], "" if code else re.sub(r"\d{6}", "...", t)[:600])
    ok = until(lambda: "Type the six digits" in adb("dumpsys notification --noredact | grep 'android.title'"), 30)
    check("Yeet notices the box and asks for the code", ok, adb("logcat -d -s yeet:* | tail -6"))
    if code and at and ok:
        sh("forward", f"tcp:{at[1]}", f"tcp:{at[1]}")
        adb("cmd statusbar expand-notifications"); time.sleep(2.5); shot("46-notification"); tap("^Type the code$", 8); time.sleep(1.5); adb(f"input text {code[1]}"); time.sleep(1); shot("47-typed")
        t0 = time.time(); (adb("input keyevent 66") if not tap("^Send$", 3) else 0); e = h.body("adb_code", 10, t0)
        if not e:
            print("    after typing:", [n.get("text") for n in ui().iter() if n.get("text")][:40], adb("dumpsys notification --noredact | grep 'android.title'"))
            adb("cmd statusbar collapse"); time.sleep(1); adb("cmd statusbar expand-notifications"); time.sleep(4); tap("^Type the code$", 12); time.sleep(4); adb(f"input text {code[1]}"); time.sleep(3); shot("47-typed-again")
            t0 = time.time(); (adb("input keyevent 66") if not tap("^Send$", 6) else 0); e = h.body("adb_code", 15, t0)
        check("the code gets to the laptop", e and e["body"]["code"] == code[1] and str(e["body"]["port"]) == at[1], e and {**e["body"], "code": "..."})
        if e:
            r = do("pair", port=e["body"]["port"], code=e["body"]["code"]); h.tell({"k": "adb_paired", "ok": r["ok"], "why": r["said"]}); check("the phone knows this laptop now", r["ok"], f"{r['said']} {said()}")
        adb("cmd statusbar collapse; input keyevent 4")
        # Only this test needs a way through the emulator's own network.
        def bridge(t0):
            e = h.got(lambda e: (b := e.get("body") or {}).get("k") == "adb" and b.get("port"), 20, t0)
            if e: sh("forward", f"tcp:{e['body']['port']}", f"tcp:{e['body']['port']}")
        def through(act, **c):
            threading.Thread(target=bridge, args=(time.time(),), daemon=True).start(); return do(act, **c)
        r = through("open", app="com.android.settings", name="Settings"); check("over the network, an app opens in its own window", r["ok"], f"{r['said']} {said()}")
        time.sleep(10); subprocess.run(f"import -window root {OUT}/48-over-the-network.png", shell=True); check("and stays open", any(e.get("e") == "windows" for e in h.seen) and "scrcpy" in adb("dumpsys display | grep -i scrcpy | head -1"), said(8))
        r = through("switch", on=True); check("Yeet may switch debugging itself, once allowed", r["ok"] and "granted=true" in adb(f"dumpsys package {PKG} | grep WRITE_SECURE_SETTINGS"), r)
        do("close", app="com.android.settings"); adb("settings put global adb_wifi_enabled 0"); time.sleep(24)
        r = through("open", app="com.android.settings", name="Settings"); check("then it switches it on when an app opens", r["ok"], f"{r['said']} {said()}")
        time.sleep(4); do("close", app="com.android.settings"); check("and off after the last one closes", until(lambda: adb("settings get global adb_wifi_enabled") == "0", 40), said(8))
        do("end")
    print("    phone:", "\n      ".join(adb("logcat -d -s yeet:* | grep windows | tail -14").splitlines()))


{"sync": sync, "files": files, "update": update, "apps": apps_and_calls, "debug": debugging, "cable-debug": debugging}[PART]()

crash = sh("logcat", "-d", "-b", "crash").stdout
check("no crashes", PKG not in crash, "\n" + crash[-3000:] if PKG in crash else "")
open(f"{OUT}/log.txt", "w").write(sh("logcat", "-d", t=60).stdout[-400000:])
h.p.stdin.write("quit\n"); h.p.stdin.flush()
print(f"{len(failed)} failed: {failed}" if failed else "all good")
sys.exit(bool(failed))
