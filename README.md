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

## What Android doesn't allow

Only the app in front may read the clipboard. So sending a copy from the phone takes one tap (the tile, the notification button or the app), unless "Copy without a tap" is on. That uses an accessibility service, declared without the right to read the screen.

From Android 15 on, the system hides login codes from apps like this one.

## Build

GitHub Actions builds and tests both apps on every push: `windows.yml` installs the real setup file and drives the app, `android.yml` drives the real APK on emulators. The release APK is signed outside this repo. The signing key must never change, or updates won't install over the old version.

```
cargo test -p yeet-core          # shared core
cd desktop && npx @tauri-apps/cli@2 build
cd android && ./gradlew assembleRelease   # after building jni with cargo-ndk
```

To rename the app, change `APP` in `desktop/src/main.rs`, `productName` in `desktop/tauri.conf.json`, the name in `desktop/installer.nsh` and `desktop/ui/`, and `app_name` in `android/app/src/main/res/values/strings.xml`. Leave the id `app.carry.sync` alone.
