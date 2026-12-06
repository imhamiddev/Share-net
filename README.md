# ShareNet

PdaNet+-style internet sharing: the whole Windows PC exits to the internet through your Android phone
(including the phone's VPN), over a USB cable.

- `android/` – Kotlin app: foreground service running a local SOCKS5 server (127.0.0.1:1080).
- `desktop/` – Rust + Tauri Windows app: talks to the phone through `adb forward`, then starts a
  Wintun TUN tunnel (tun2proxy) so **all** PC traffic goes through the phone.

## Use
1. Install the desktop installer, run it (it asks for admin rights).
2. Phone: enable *USB debugging*, plug in the cable, accept the RSA prompt.
3. In the desktop app press **Install on phone** (first time only), then the big button.

DNS is resolved on the phone. Only TCP is tunnelled (adb forward is TCP-only); other UDP (e.g. QUIC)
is dropped so browsers fall back to TCP.

Builds come from GitHub Actions (artifacts: `sharenet.apk`, Windows NSIS installer).
