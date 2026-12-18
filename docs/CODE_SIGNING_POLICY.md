# Code signing policy

> 狀態：準備中。ZapCast 還沒有申請 SignPath Foundation 的免費簽章；下面是申請通過後會生效的政策。申請前要先完成的事見 [signing/SIGNPATH.md](signing/SIGNPATH.md)。

Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## What we sign

- Windows releases of ZapCast built from this repository by GitHub Actions on GitHub-hosted runners: `zapcast.exe` and the `ZapCast-<version>-windows-x64.msi` installer.
- Third-party binaries that ship with ZapCast (the FFmpeg DLLs) are **not** signed with our certificate. They are open-source builds listed in [THIRD_PARTY.md](THIRD_PARTY.md).
- UxPlay is not part of ZapCast and is not shipped or signed by us.

Every signing request is tied to a tagged release (`v*`) and must be approved by hand in SignPath by an approver listed below. Nothing is signed from a local machine.

## Team roles

| Role | Members |
|---|---|
| Committers and reviewers | [jerry12122](https://github.com/jerry12122) |
| Approvers | [jerry12122](https://github.com/jerry12122) |

- Committers may change the source code without further review.
- Reviewers review every change from people who are not committers (pull requests from outside the team).
- Approvers approve each signing request in SignPath.
- All team members use multi-factor authentication on GitHub and on SignPath.

## Privacy policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

ZapCast only sends your screen and sound to the devices you choose on your local network. Details: [PRIVACY.md](PRIVACY.md).

---

## 中文說明

- 免費程式碼簽章由 SignPath.io 提供，憑證由 SignPath Foundation 發出。
- 只簽 ZapCast 自己的 `zapcast.exe` 與 MSI 安裝檔，而且只簽 GitHub Actions 從這個 repo 建出來、打了 `v*` 標籤的版本；每次簽章都要由上面列的核准者在 SignPath 手動核准。
- 隨附的 FFmpeg DLL 不用我們的憑證簽；UxPlay 不隨附、也不由我們簽。
- 隱私：除非使用者或安裝、操作的人要求，ZapCast 不會把任何資訊傳到其他網路系統。詳見 [PRIVACY.md](PRIVACY.md)。
