# Yeet

Files, clipboard and notifications between a Windows laptop and an Android phone, straight over your own Wi-Fi. No account, no server, nothing leaves your network.

## What it does

- **Files, both ways.** Drop them on the laptop window, right click and pick Send to > Yeet, or share from any Android app. Folders too. If the connection drops, it picks up where it stopped.
- **Clipboard, both ways.** Text and pictures. Copies that a password manager marks as private stay put.
- **Screenshots.** Take one on either device, paste it on the other.
- **Notifications.** Read, dismiss and reply to phone notifications on the laptop. Login codes get a Copy button.
- **Small things.** Ring a lost phone, see its battery, open a shared link on the laptop.

## How it works

`core/` is Rust and runs on both devices. `desktop/` is the Windows app (Tauri), `android/` is the phone app (Kotlin), `jni/` joins it to the core.

- **Finding each other:** a small UDP question on the local network, port 47631. Either side can call the other, so it also works when Windows Firewall blocks incoming calls.
- **Pairing:** a six digit code, by QR or typed. SPAKE2 proves both sides know it without sending it, and ties it to both certificates, so someone in the middle can't slip in. Five wrong tries kill the code.
- **Encryption:** TLS 1.3 on everything, with a certificate on each side. After pairing each device only talks to that exact certificate.
- **Transfers:** files are cut into 1 MiB pieces, sent over four connections, and each piece is checked with BLAKE3 before it is written.
- **File names from the other side** are cleaned: no paths out of the folder, no reserved Windows names, nothing overwritten.

## The cable

With the phone on a USB cable and "Allow" pressed on it, files go that way first. The laptop uses Windows' own access to phones, the one Explorer uses for photos, so there is no driver, no developer setting and no network involved. File data lies in the phone app's folder in `Android/media`, sealed with a key that only travels over the paired link, and is removed once taken. Laptop to phone goes as long files of up to 256 MB that the phone reads while they still grow, because every new file costs a phone time. Phones or laptops that can't do that get packs of up to 16 MB. Files of 200 KB or less stay on the network. Pull the cable and the rest goes over the network.

## The direct link

Files start over the shared network right away. When they'd still be busy by the time it's up, the laptop also opens its own hotspot next to the network it's on: a Wi-Fi Direct group first, because Android skips networks that aren't marked as one, and Windows' own hotspot second. The phone joins it next to its own Wi-Fi. Only file data moves over, everything else stays put. The hotspot goes off when the files are done. If it can't be made or joined, cuts anyone's internet, or turns out slower, the files stay on or go back to the shared network. The code for that fallback is tested. The Wi-Fi Direct group has not been tried on real hardware yet, and phones didn't join the other kind. **Check the connection** in Settings measures the Wi-Fi, the cable and both hotspots, and leaves both devices' logs in one file.

## What Android doesn't allow

Only the app in front may read the clipboard. So copying on the phone reaches the laptop by itself only with "Copy here, paste on the laptop" switched on in the setup. That uses an accessibility service: Android tells it what is pressed, the text box being edited and which app is open. It uses that to notice a copy, keeps none of it and sends none of it. It is declared without the right to look around the screen. When it notices a copy, or when you switch apps, it reads the clipboard for a moment, and Android shows "Yeet pasted from your clipboard". Without it, the tile, the notification button and the app send the clipboard with one tap.

Copies that an app marks as sensitive, like passwords and login codes, stay on the phone unless "Send private copies too" is on. On the laptop those are kept out of Windows' clipboard history and cloud clipboard.

From Android 15 on, the system hides login codes from apps like this one.

## Build

GitHub Actions builds and tests both apps on every push: `windows.yml` installs the real setup file and drives the app, `android.yml` drives the real APK on emulators. The release APK is signed outside this repo. The signing key must never change, or updates won't install over the old version.

```
cargo test -p yeet-core          # shared core
cd desktop && npx @tauri-apps/cli@2 build
cd android && ./gradlew assembleRelease   # after building jni with cargo-ndk
```

To rename the app, change `APP` in `desktop/src/main.rs`, `productName` in `desktop/tauri.conf.json`, the name in `desktop/installer.nsh` and `desktop/ui/`, and `app_name` in `android/app/src/main/res/values/strings.xml`. Leave the id `app.carry.sync` alone.
