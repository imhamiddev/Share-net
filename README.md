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

ShareNet connects your Android phone to a Windows PC with a USB cable and routes **all of the PC's internet** through the phone. The PC's IP address becomes the phone's IP address.

If a VPN is running on the phone, the PC uses that VPN too. You no longer need to install a VPN app on the PC.

<p align="center">
  <img src="./assets/readme/03-features.svg" alt="Nine features: one-button connect, whole Windows, guided setup, phone app from the PC, live stats, data cap, kill switch, split tunneling, diagnostics." width="100%">
</p>

## More features

- **Live stats:** download and upload speed and data used, plus your current IP and country (tap the IP to refresh it).
- **Data cap:** set a limit in Settings. ShareNet warns you at 80% and disconnects at the limit.
- **Kill switch:** if the phone is suddenly unplugged, the PC's internet is blocked so your real IP is not exposed. The "Normal internet" button reopens it (Windows Firewall).
- **Split tunneling (Programs):** in Settings → Programs, pick one of four modes: everything through the phone, only selected programs through the phone, everything except selected programs, or selected programs offline. Add programs by choosing their `.exe` file. The "only these" and "all except these" modes use the sing-box engine, and changes apply from the next connection.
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

## Requirements

- Windows 10 or 11 (64-bit)
- Android 7 or newer
- A USB **data** cable (charge-only cables do not work)

## Good to know

- The Windows app asks for administrator rights when it starts. This is needed to create the virtual network adapter.
- Internet usage comes from your phone's plan, so it counts against the phone's data allowance.
- UDP traffic (online games, video calls) also goes through USB, as long as the phone app is up to date. If UDP does not work, use "Diagnostics → Update phone app", or turn UDP off in Settings.
- Several phones can work together: connections are spread over every plugged-in phone. The **Phones** page shows each phone's name, speed and usage, lets you switch one off, shows which programs use the internet, and moves a program to a particular phone.
- The **Download** page takes one or many links, checks them first (size, whether phones can share the file, free disk space), then downloads them one after another. Either every phone works on one file, or every phone takes a different file. You can pause, resume, remove and retry, choose the default folder, and sort files into folders by kind (video, music, pictures, files, other).

## Troubleshooting

| Problem | Fix |
|---|---|
| The phone is not detected | Turn on USB debugging, use a data cable, and set the USB mode to File Transfer. If it still does not show up, install your phone's USB driver on Windows |
| No confirmation prompt on the phone | Turn the phone screen on and unlock it, then replug the cable |
| Connected, but websites do not open | Make sure the phone's own internet (or VPN) is working, then disconnect and connect once |
| The proxy did not start on the phone | Open the ShareNet app on the phone and press "Start", and turn off battery optimization for it |
| PC internet stays blocked after an abrupt shutdown | Reopen the app and press Connect then Disconnect, or restart the PC |
