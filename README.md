# Yeet

Copy on your laptop, paste on your phone. Yeet links a Windows laptop and an Android phone over your own Wi-Fi, with no account and no server in between.

![The Yeet court: "Copy on your laptop, paste on your phone."](docs/card.png)

**[See it and try the window](https://sethunthunder111.github.io/yeet/)** · [Downloads](https://github.com/sethunthunder111/yeet/releases/latest)

This is an early version, built and tried by one person. Read the next part before you rely on it.

## How it's going

| | What it's meant to do | What happens today |
|---|---|---|
| **Clipboard** | Text and pictures, both ways | Laptop to phone works on the laptop and phone it's being built on. Phone to laptop has worked there too, but don't count on it yet. |
| **Notifications** | Read, dismiss and answer them on the laptop. Login codes get a Copy button | Passes its tests on emulators. Not confirmed on a physical phone. |
| **Screenshots** | Take one on either side, paste it on the other | Passes on emulators. On a physical phone they didn't arrive at first, and the fix isn't confirmed. |
| **Files** | Files and folders over a USB cable or Wi-Fi, carrying on after a dropped link | The roughest part. Phone to laptop isn't working on the phone it's being built with, and big files the other way have stalled. Keep your originals. |
| **Phone apps** | Pick an app on the phone, see it in a window on the laptop and use it with the mouse and keyboard, while the phone goes dark | Passes on emulators. Not tried on a physical phone. |
| **Calls** | See who's calling, answer, decline and hang up from the laptop | Passes on emulators. Not tried on a physical phone. |
| **Call sound** | Talk through the laptop's speaker and mic, over Bluetooth. Windows 11 only | The setup works on a test machine. No call has gone through it yet. |
| **Hotspot** | A direct link for big files | No physical phone has joined it yet. Files stay on the Wi-Fi when it fails. |

## What it can read

- **What you copy**, on both devices. Copies that an app marks as private stay where they are, unless you switch on "Send private copies too" on the phone.
- **Your notifications**, with their title and text, once you allow it. That includes login codes when Android lets apps see them.
- **What you press, the text box you're in and which app is open**, only if you switch on "Copy here, paste on the laptop". It uses an Android accessibility service to notice a copy, keeps none of the rest and sends none of it.
- **Who's calling**, once you allow it under "Calls on your laptop". It can then also answer and hang up. It doesn't read your call history.
- **The app you show on the laptop**, while you show it. Android asks you each time and shows a mark while it lasts. Pick one app and Yeet gets only that one.
- **Your mouse and keys on the laptop become taps on the phone**, only if you switch on "Yeet control". It's a second accessibility service, declared without the right to read the screen.
- **Your photo list**, to spot new screenshots. It sends screenshots and the files you pick.

All of it goes to the device you paired, encrypted, and nowhere else. There are no ads and no tracking. The encryption hasn't had an outside audit.

One thing to know: a link you share to Yeet opens in the laptop's browser right away. Other apps on the phone can use that same door, so an app you don't trust could open a web page on the laptop while the two are connected.

## Install

You need Windows 10 or 11 (64-bit), Android 11 or later, and both on the same Wi-Fi.

1. On the laptop, open `Yeet-setup.exe`. Windows will probably say it protected your PC, because the app has no paid certificate: press **More info**, then **Run anyway**. The admin question is for a firewall rule that lets in devices on your own network.
2. On the phone, open `Yeet.apk`. Android warns about apps from outside its store. On a Samsung you may have to switch **Auto Blocker** off first, and back on after.
3. Open Yeet on the phone and scan the code on the laptop. Then allow what you want to use.

If something doesn't arrive, **Settings > Show the log** on the laptop says what failed. It holds no messages, copies or file names. Tell me what you saw in an [issue](https://github.com/sethunthunder111/yeet/issues).

## Your phone's apps on the laptop

Press **Show an app** in the Apps tab, then pick the app on the phone. No debugging and no developer settings are involved.

Android sets the limits here, and no ordinary app gets around them:

- It asks you on the phone every time.
- One app at a time.
- The phone has to stay on and unlocked. Locking it ends the picture. Yeet can put a black cover on the phone at the lowest brightness, so it looks off while you use the app on the laptop. That works when you share one app. Some phones only offer the whole screen, and those stay lit.
- Apps that forbid screenshots, like banking apps, show up black.
- The sound stays on the phone.
- Typing from the laptop needs Android 13 or later. The mouse works on all.

The picture goes over the network both are on. If you switch on "Show apps over the laptop's hotspot", it moves over to the direct link once that's up. The phone's own hotspot works too: connect the laptop to it.

### The debugging way

**Settings > The debugging way** goes past most of those limits: any app in its own window, several at once, with the phone's screen really off. It's off unless you switch it on, and this is what you trade for it:

- It needs Android's **Wireless debugging**. While that's on, any program on a laptop you've paired this way can read and control your whole phone, not only Yeet.
- Yeet downloads [scrcpy](https://github.com/Genymobile/scrcpy) 5.2 from its makers' GitHub page when you switch it on, and checks it against a fixed checksum. Nothing of it is in the setup file.
- "Let Yeet switch debugging on and off" keeps debugging off between uses, but lets the phone app change protected settings.

To take it back, switch it off in Yeet, which deletes scrcpy. Then switch off Wireless debugging and Developer options on the phone.

## Calls

Allow **Calls on your laptop** in the phone app. Calls in other apps show up too when their notification has an Answer button.

**Call sound on this laptop** makes the laptop a Bluetooth headset for the phone, so the sound goes over Bluetooth and not over Wi-Fi or a hotspot. You need Windows 11, the phone paired in Windows' Bluetooth settings, and no other app holding its calls, Phone Link above all. Windows only lets an app with a package do this, so Yeet installs a small one signed with a certificate made for that one build, whose key is thrown away. That's what the administrator question is for. Switching it off removes both.

## How it works

`core/` is Rust and runs on both devices. `desktop/` is the Windows app (Tauri), `android/` is the phone app (Kotlin), `jni/` joins it to the core. `handsfree/` is the small program for call sound.

- **Finding each other:** a small UDP question on the local network, port 47631. Either side can call the other, so it also works when Windows Firewall blocks incoming calls.
- **Pairing:** a six digit code, by QR or typed. SPAKE2 proves both sides know it without sending it, and ties it to both certificates, so someone in the middle can't slip in. Five wrong tries kill a code, and after three codes Yeet shows no more until you ask for one. The phone also stops after a few tries, so a stranger who answers in the laptop's place can't keep guessing either.
- **Encryption:** TLS 1.3 on everything, with a certificate on each side. After pairing each device only talks to that exact certificate.
- **Transfers:** files are cut into 1 MiB pieces, sent over four connections, and each piece is checked with BLAKE3 before it is written.
- **The picture of an app** is H.264 over a connection of its own. Pictures that would come late are left out, so the delay doesn't grow on a slow network.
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

GitHub Actions builds and tests both apps on every push to their code: `windows.yml` installs the real setup file and drives the app, `android.yml` drives the real APK on emulators. The release APK is signed outside this repo. The signing key must never change, or updates won't install over the old version.

```
cargo test -p yeet-core          # shared core
desktop/pack-calls.ps1            # the call sound part, on Windows
cd desktop && npx @tauri-apps/cli@2 build
cd android && ./gradlew assembleRelease   # after building jni with cargo-ndk
```

The website is the `docs` folder. After changing `desktop/ui`, run `./site.sh`, because the site shows the app's own window. After changing dependencies, run `python3 third-party.py`.

To rename the app, change `APP` in `desktop/src/main.rs`, `productName` in `desktop/tauri.conf.json`, the name in `desktop/installer.nsh` and `desktop/ui/`, and `app_name` in `android/app/src/main/res/values/strings.xml`. Leave the id `app.carry.sync` alone.

## Licence

MIT, see [LICENSE](LICENSE). The libraries and the typeface inside it keep their own, listed in [THIRD-PARTY.txt](THIRD-PARTY.txt). How to get call sound out of Windows was learned from [soundbridge](https://github.com/blameTheCache/soundbridge) (MIT).
