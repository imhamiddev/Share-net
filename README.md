<p align="center">
  <img src="./assets/readme/01-hero.svg" alt="ShareNet: your phone's internet, your entire PC. Android and Windows over USB." width="100%">
</p>

<div align="center">

<a href="https://github.com/imhamiddev/Share-net/releases/latest/download/ShareNet-Windows-Setup.exe"><img src="https://img.shields.io/badge/Download_for-Windows-000000?style=for-the-badge&logo=data:image/svg%2Bxml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCI%2BPHBhdGggZmlsbD0id2hpdGUiIGQ9Ik0wIDMuNUw5LjggMi4yVjExLjVIMHpNMTAuOSAyTDI0IDBWMTEuNUgxMC45ek0wIDEyLjVIOS44VjIxLjhMMCAyMC41ek0xMC45IDEyLjVIMjRWMjRMMTAuOSAyMnoiLz48L3N2Zz4%3D" alt="Download for Windows" /></a>
&nbsp;
<a href="https://github.com/imhamiddev/Share-net/releases/latest/download/ShareNet-Android.apk"><img src="https://img.shields.io/badge/Download_for-Android-000000?style=for-the-badge&logo=android&logoColor=white" alt="Download for Android" /></a>

<sub><a href="https://github.com/imhamiddev/Share-net/releases/latest">All releases</a></sub>

</div>

<p align="center">
  <img src="./assets/readme/02-how-it-works.svg" alt="How it works: the phone shares its connection, USB carries the traffic, the Windows PC uses it everywhere." width="100%">
</p>

## What is ShareNet?

ShareNet connects your Android phone to a Windows PC with a USB cable and routes PC traffic through the phone by default. Websites reached through the tunnel see the phone’s public IP address.

If a VPN is running on the phone, make sure its rules include ShareNet. Check the public IP from a browser on the PC after connecting.

<p align="center">
  <img src="./assets/readme/03-features.svg" alt="Nine features: one-button connect, whole Windows, guided setup, phone app from the PC, live stats, data cap, kill switch, split tunneling, diagnostics." width="100%">
</p>

## More features

- **Live stats:** download and upload speed and data used, plus your current IP and country (tap the IP to refresh it).
- **Data cap:** set a limit in Settings. ShareNet warns you at 80% and disconnects at the limit.
- **Kill switch** uses Windows Firewall to block outbound traffic when ShareNet detects a dropped connection. Detection takes time, and traffic can escape before the rule is active. Use **Normal internet** to release the rule.
- **Split tunneling** lets you route selected programs through the phone or exclude them. Select their `.exe` files in Programs. The rules apply on the next connection and use sing-box.
- **Internet sources** can include Android phones, Wi-Fi, Ethernet and Windows cellular adapters. ShareNet assigns each new connection to one path. Its download manager can split a file across paths when the server supports byte ranges.
- **Country mode** changes Windows time zone, region, browser policies and network settings for the session. It overrides split tunneling on connection. Disconnect before switching modes. After a crash, reopen ShareNet with administrator rights to retry restoring saved settings.
- **Diagnostics:** check everything with one button and save a report.
- **Windows tray:** close the window to the tray and the connection stays up.

<p align="center">
  <img src="./assets/readme/04-quick-start.svg" alt="Quick start in five steps: install on Windows, enable USB debugging, plug in the phone, install the phone app, press connect." width="100%">
</p>

## Quick start

1. **Download:** install the Windows version on your PC.
2. **Turn on USB debugging:** on the phone go to *Settings → About phone* and tap "Build number" 7 times. Then enable *Developer options → USB debugging*.
3. **Connect:** plug the phone into the PC with a cable and accept the *Allow USB debugging* prompt on the phone.
4. **Install on the phone:** open ShareNet on the PC and (first time only) press **Install on phone**.
5. **Connect:** press the big button. When it says **Connected**, the PC's internet is going through the phone.

To use the phone's VPN, turn it on before connecting. To disconnect, press the same button again.

<p align="center">
  <img src="./assets/readme/05-requirements.svg" alt="Requirements: Windows 10 or 11 64-bit, Android 7.0 or newer, a USB data cable." width="100%">
</p>

## Combining Internet sources

Open **منابع** in the Windows app. ShareNet detects authorized ADB phones and active IPv4 adapters, including Wi-Fi, Ethernet, WWAN and PPP. A USB modem can appear as Ethernet. Windows must already recognize the modem and establish its connection. Android phones need ShareNet running or available for ADB startup. The Windows app uses the bundled sing-box engine.

1. Enable the paths you trust. **PC network adapters start off.** They use the PC's public IP and can bypass a VPN on a phone. Selection and quotas follow the adapter GUID across Wi-Fi networks. Turn the adapter off before joining an untrusted network. Country mode disallows direct Windows paths.
2. Use **+** and **−** to change a source’s target share in five-point steps. Other active weights are rescaled. A source can also be turned off. Use **سقف** to cycle quota presets and **صفر کردن** to reset that source’s saved usage. Counters measure both directions at the ShareNet relay. Carriers can count protocol overhead, other apps and probes separately.
3. Connect from Home. For one large file, open **دانلود → تنظیمات** and select **همهٔ منابع روی یک فایل**. The server must support HTTP ranges and access from multiple addresses. With **هر منبع یک فایل**, independent files can run in parallel. A single ordinary TCP connection stays on one network.
4. Check **منابع** for the last minute of combined traffic and each link’s rates, open connections, saved data usage and latency. The IP on Home represents one selected path. Other paths can have different public IPs.

| Profile | How it chooses a path |
|---|---|
| متعادل | Weighted rotation across new connections and download pieces |
| دانلود | More work for sources with higher recent throughput |
| وب‌گردی | Stable destination affinity for TCP to reduce login changes |
| استریم | Throughput and latency together |
| بازی | Favors the best latency score for new connections and UDP associations |

Percentages are scheduling targets. Different flow sizes, server limits, weak links, profile choices and app pins change the observed byte share. Two paths sharing the same upstream cannot double its bandwidth. No external bonding server is used.

Latency is measured with a TCP connection to 1.1.1.1 on port 443, falling back to 8.8.8.8. Networks that filter both probes may appear offline. After three missed checks a source is skipped until a successful check. Reconnecting a previously selected USB phone or restoring its Windows adapter makes it eligible again. Established connections may need to reopen. A split download waits up to one minute for a missing path if all paths disappear, then pauses with completed pieces retained in the running app. After a quota stop or a longer outage, resume from the queue.

The source limit scales with available CPU parallelism and the disjoint port ranges. The built-in download manager also limits concurrent workers. New devices discovered during a session can be added from **منابع**. A running download uses the sources present at its start. Pause and resume to refresh the list.

## Requirements

- Windows 10 or 11 (64-bit)
- For phone sharing, Android 7 or newer and a USB **data** cable. Windows network adapters can also be used on their own.

## Good to know

- The Windows app asks for administrator rights when it starts. This is needed to create the virtual network adapter.
- Internet usage comes from your phone's plan, so it counts against the phone's data allowance.
- UDP traffic (online games, video calls) also goes through USB, as long as the phone app is up to date. If UDP does not work, use "Diagnostics → Update phone app", or turn UDP off in Settings.
- Use USB debugging only with trusted PCs. The proxy listeners use loopback without a password. Other local software can use them while sharing is on. Stop sharing when you finish.
- Update both apps together. The Android app requires an ADB-authorized launch for automatic sharing. With an older desktop app you may need to press Start on the phone.
- Public IP and country lookups use ipwho.is over HTTPS. The desktop can fall back to api.ipify.org for the IP and retrieves flag images from flagcdn.com. In-app updates use GitHub release assets with published SHA-256 digests.

## Troubleshooting

| Problem | Fix |
|---|---|
| The phone is not detected | Turn on USB debugging, use a data cable, and set the USB mode to File Transfer. If it still does not show up, install your phone's USB driver on Windows |
| No confirmation prompt on the phone | Turn the phone screen on and unlock it, then replug the cable |
| Connected, but websites do not open | Make sure the phone's own internet (or VPN) is working, then disconnect and connect once |
| The proxy did not start on the phone | Open the ShareNet app on the phone and press "Start", and turn off battery optimization for it |
| PC internet stays blocked after an abrupt shutdown | Reopen ShareNet as administrator and use Normal internet to remove the ShareNet firewall rule |


## Local checks

- Android uses JDK 17, Gradle 8.9, Android SDK 34 and Build Tools 34.0.0. Run `gradle assembleDebug testDebugUnitTest lintDebug` in `android/`. Debug builds have a different signing key from official releases.
- Desktop uses stable Rust. Run `cargo test --locked` in `desktop/`. Tests use local sockets and Slint’s software renderer. Set `SHARENET_TEST_FRAMES` to an existing directory to save home screen renders.
- For a device check, use a Windows PC with the bundled helpers and an Android phone. Check authorization, start and stop from both ends, cable removal, reconnect, the firewall release button and restoration of the original time zone after disconnect. With two phones, unplug one during a multi-part download and compare the completed file with the original. Repeat with one phone and a Windows adapter. Verify individual egress addresses, quota cutoff, unplug and recovery, and manual disconnect. Check both the tunnel and the original Windows routes after disconnect.
