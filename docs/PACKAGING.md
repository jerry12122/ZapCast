# Installer and multi-platform build plan

Status: plan. Step 1 is done in CI; the rest is proposed.

## 1. Smaller package (done in 0.1.0-alpha.2)

The alpha zip was about 172 MB, almost all FFmpeg DLLs:
avcodec 91 MB, avfilter 31 MB, avformat 19 MB, swscale 12.7 MB, avdevice 4.8 MB.

- `zapcast.exe` only imports avcodec, avutil, swscale and swresample, so the zip
  now ships only those four. CI starts the packaged exe with `--check` and FFmpeg
  off `PATH`, so a missing DLL fails the build. Expected size: about 115 MB.
- Next: a custom LGPL FFmpeg build with only what ZapCast uses:
  - decoders: h264, hevc, opus; encoders: h264/hevc for nvenc, amf, qsv, mf, plus
    libopenh264 (BSD) as the software fallback; libopus.
  - `--disable-everything --disable-programs --disable-avformat --disable-avfilter
    --disable-avdevice --disable-network --disable-doc` then enable the list above.
  - Keep it LGPL: no `--enable-gpl`, so **no libx264** (GPL). The software
    fallback becomes libopenh264; libx264 is dropped from the encoder chain.
  - Expected avcodec size: 8 to 15 MB, whole package about 25 to 30 MB.
  - Build once in a separate workflow (MSYS2 or cross from Linux with
    mingw-w64), publish as a CI artifact or release asset, and have the main CI
    download it instead of BtbN.

## 2. Windows installer

- Format: **MSI via WiX v4** (`cargo-wix` or plain `wix build`). MSI works with
  Intune/GPO for IT users and gives a clean uninstall. Per-user install by default
  (no admin prompt), per-machine as an option.
- Version: plain Semantic Versioning `major.minor.patch`, no pre-release tag, so
  the MSI and zapcast.exe carry the same numbers (`0.2.0` → MSI `0.2.0`, exe
  `0.2.0.0`). Windows Installer only compares these three fields, so each release
  raises one: patch for fixes, minor for features (or breaking changes while 0.x),
  major for 1.0 and later breaking changes. Pre-1.0 releases are marked as
  pre-releases on GitHub. The build refuses a version like `0.1.0-alpha.2`, because
  MSI can't tell alpha.1 from alpha.2 (rules in
  `crates/zapcast-core/src/installer_version.rs`).
- Installer does:
  - installs to `%LOCALAPPDATA%\Programs\ZapCast` (per-user) or Program Files;
  - Start menu shortcut, optional "start with Windows" checkbox (receiver use);
  - adds firewall rules for zapcast.exe on Private networks (per-machine only,
    since that needs admin), so users don't depend on the first-run prompt;
  - optional UxPlay component (see section 4).
- Also publish a portable zip for people who don't want an installer.
- Updates: check GitHub Releases on start and offer a download link (no silent
  auto-update in the first version). Planned auto-update: see
  [plan/auto-update.md](plan/auto-update.md).

## 3. Code signing

- Without signing, SmartScreen warns on every new version until reputation builds.
- Options: an OV certificate on a cloud HSM (e.g. Azure Trusted Signing, roughly
  USD 10 a month, needs identity checks) or an EV certificate (instant
  SmartScreen reputation, more expensive). Signing runs in the release job with
  the secret held in GitHub Actions.
- This needs your decision and payment, so it is left for you to choose.

## 4. UxPlay download guide (evaluation)

- UxPlay is GPL-3.0. ZapCast runs it as a separate process, which keeps ZapCast's
  own code free of the GPL (spec section 8). Bundling the binary in our installer
  is allowed as "mere aggregation" if we ship its license and offer its source
  (link to the exact UxPlay release and its source).
- UxPlay on Windows also needs Bonjour (Apple's mDNS responder) and GStreamer.
  That is the hard part: GStreamer is about 100+ MB.
- Proposed flow when UxPlay isn't found and AirPlay is on:
  1. Settings shows "AirPlay needs UxPlay" with a **Download and install** button.
  2. ZapCast downloads a pinned UxPlay Windows build from a URL we control
     (our own GitHub release asset), checks its SHA-256, and unpacks it next to
     zapcast.exe. No arbitrary URLs.
  3. If Bonjour or GStreamer is missing, show the official download pages and a
     "check again" button rather than installing them silently.
- Recommendation: do the guided download in the app, and offer UxPlay as an
  optional MSI component later.

## 5. Platforms and CI matrix

| Target | Status | Capture | Encode | Package |
|---|---|---|---|---|
| Windows x64 | alpha | Windows Graphics Capture | NVENC/AMF/QSV/MF, openh264 | MSI + zip |
| Windows ARM64 | next | same | MF, openh264 | MSI + zip |
| macOS (Apple silicon + Intel) | planned | ScreenCaptureKit | VideoToolbox | signed, notarized DMG (needs Apple Developer account) |
| Linux x64 | builds in CI today | PipeWire portal | VAAPI/NVENC, openh264 | AppImage, later .deb/.rpm |
| Android / Android TV | spec section 13 | MediaProjection | MediaCodec | APK / Play Store |

Core crates (`zapcast-core`, `zapcast-net`) are already platform-neutral; each new
platform adds a capture backend and a packaging job. Proposed CI matrix:
`windows-2022` (x64, cross ARM64), `macos-14` (universal), `ubuntu-24.04` (x64).

## 6. Status and remaining work (2026-12-18)

Development is paused: the items below are planned, not being built.

| Item | State | What is left |
|---|---|---|
| Slim FFmpeg (Windows) | Done, merged to develop (PR #11). DLLs about 8 MB, zip 7 MB. | Test on real hardware that NVENC, AMF and Media Foundation encoders open. QSV and the libx264/openh264 software encoders are not in the slim build; Media Foundation is the fallback. |
| Windows MSI (per-user, unsigned) | Done, merged to develop (PR #11). | Real-machine install, upgrade and uninstall test. Code signing: not buying a certificate for now. |
| Linux x64 build | Merged to develop (PR #12). CI packages a tar.gz; tagged releases include it. | It uses the system FFmpeg, so it runs where FFmpeg 6+ libraries are installed; an AppImage that bundles them is the next step. Not tested on a real Linux desktop. |
| macOS build (Apple silicon) | Merged to develop (PR #12). Packaged in the `capture-macos` job on `macos-15` (macos-14 is refused for this account); tagged releases include the tar.gz. | Needs `brew install ffmpeg@8` (the binary links Homebrew's FFmpeg 8; Homebrew's default `ffmpeg` is now 9). Bundle FFmpeg in a signed .app later. Not tested on a real Mac. |
| First-run checklist and FFmpeg launcher | On develop. The app opens on a checklist (FFmpeg, UxPlay, macOS screen permission) until "start using" is pressed; Settings → General reopens it. The receiver restarts itself when UxPlay appears. In the macOS/Linux tar.gz, `zapcast` is a launcher script and the program is `zapcast-bin`; without FFmpeg the launcher shows what to install instead of failing silently (`ci/launcher-test.sh`). | Not tested on a real Mac or Linux desktop; the macOS dialog (osascript) and the screen-permission check only compile in CI. |
| UxPlay setup guide | Merged to develop (PR #12), in the v6 settings page (Receive tab). | One-click install on macOS (Homebrew) and Linux (apt, dnf, pacman via pkexec); Windows shows steps and a link, because UxPlay must be built by hand there with Bonjour and GStreamer. A Windows one-click install would need us to build and host a UxPlay package (GPL-3.0, shipped as a separate download with its source). Needs a real-machine test on each OS. |
| Casting from macOS / Linux | Capture layer merged to develop (PR #22). | See docs/CAPTURE.md. |
| Android / Android TV | Not started. | See SPEC.md §13. |
| Web receiver | Plan only (PR #13). | See docs/plan/web-receiver.md. |
