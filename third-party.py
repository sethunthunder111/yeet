"""Writes THIRD-PARTY.txt: every library inside the two apps, with its licence. Run it after changing dependencies."""
import json, pathlib, subprocess
seen, texts, none = {}, {}, []
for target in ("x86_64-pc-windows-msvc", "aarch64-linux-android"):
    m = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--filter-platform", target]))
    keep, todo = set(), [p["id"] for p in m["packages"] if p["name"] in (("yeet-desktop", "yeet-calls") if "windows" in target else ("yeet-jni",))]
    nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
    while todo:
        i = todo.pop()
        if i not in keep:
            keep.add(i)
            todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    seen.update({(p["name"], p["version"]): p for p in m["packages"] if p["id"] in keep and p["source"]})
for (name, version), p in sorted(seen.items()):
    d = pathlib.Path(p["manifest_path"]).parent
    files = [f for f in sorted(d.iterdir()) if f.is_file() and f.name.lower().startswith(("license", "licence", "copying", "notice", "unlicense"))]
    line = f"{name} {version} ({p['license']}) {p['repository'] or ''}".strip()
    if not files:
        none.append(line)
    for f in files:
        texts.setdefault(f.read_text(errors="replace").strip(), []).append(line)
android = ["AndroidX and Jetpack Compose (Apache-2.0) https://developer.android.com/jetpack/androidx", "Kotlin and kotlinx.coroutines (Apache-2.0) https://kotlinlang.org", "zxing-android-embedded and ZXing core (Apache-2.0) https://github.com/journeyapps/zxing-android-embedded"]
apache = next(t for t in texts if "Apache License" in t and "END OF TERMS" in t and "Version 2.0" in t)
texts[apache] += android
texts[pathlib.Path("desktop/ui/archivo-license.txt").read_text().strip()] = ["Archivo, the typeface (OFL-1.1) https://github.com/Omnibus-Type/Archivo"]
out = ["Yeet is under the MIT licence, see LICENSE. It contains the work below.", "Libraries under MPL-2.0 are used unchanged; their source is at the address beside each and on crates.io.", ""]
if none:
    out += ["These ship no licence file of their own. The licence they name:", *("  " + n for n in none), ""]
for t, who in texts.items():
    out += ["=" * 78, *sorted(set(who)), "-" * 78, t, ""]
pathlib.Path("THIRD-PARTY.txt").write_text("\n".join(out) + "\n")
print(len(seen), "libraries,", len(none), "without a licence file")
