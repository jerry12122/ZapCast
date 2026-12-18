# 免費程式碼簽章（SignPath Foundation）準備清單

狀態：**準備中，尚未申請**。這份文件整理 SignPath Foundation 的條件、repo 裡已經備好的東西，以及只能由維護者本人做的步驟。

條件來源（2026-12 讀取）：

- SignPath Foundation 條款：https://signpath.org/terms
- GitHub Actions 整合：https://docs.signpath.io/trusted-build-systems/github

條款會改，申請前請再讀一次原文。

## 1. 條件對照

| 條件 | ZapCast 現況 | 狀態 |
|---|---|---|
| 不是惡意或可能不需要的程式（PUP） | 只做區網投影，不收資料 | 符合 |
| 所有元件都是 OSI 認可授權，不能有專有元件、不能做商業雙授權 | 本身 MIT OR Apache-2.0；有三個相依套件的授權不在 OSI 清單，見 §4 | **待處理** |
| 持續維護中 | 有在開發 | 符合 |
| 要簽的形式已經公開發佈過 | repo 還是私有，GitHub Releases 也還沒有公開版本 | **待處理**（見 §3） |
| 下載頁說明功能 | README 與 docs/ALPHA.md 有 | 符合（公開後） |
| 團隊擁有 repo | jerry12122 擁有 | 符合 |
| 可以從原始碼重現建置，建置腳本算原始碼 | CI 在 GitHub 代管 runner 上從原始碼建置 | 符合 |
| 不能用我們的憑證簽上游的二進位檔 | 只簽 `zapcast.exe` 和 MSI；FFmpeg DLL 不簽；UxPlay 不隨附 | 符合（見 `.signpath/artifact-configuration.xml`） |
| 角色：作者、審查者、核准者 | 目前都是 jerry12122 | 符合，已寫在 [CODE_SIGNING_POLICY.md](../CODE_SIGNING_POLICY.md) |
| SignPath 和 GitHub 都開啟多重驗證（MFA） | 需要維護者確認 | **維護者處理** |
| 若會傳資料到使用者沒指定的系統，要有隱私權政策、安裝時顯示、可關閉 | 目前只在區網內傳給使用者選的裝置，不需要；未來自動更新會觸發這條 | 符合，已寫 [PRIVACY.md](../PRIVACY.md) |
| 不能未告知就修改系統；有安裝程式就要能解除安裝 | MSI 是使用者層級安裝，可從「設定 > 應用程式」移除；README 有說明 | 符合 |
| 首頁要有「Code signing policy」標題或連結（下載頁、Release 頁也要），內含署名、團隊角色、隱私聲明 | README 與 docs/ALPHA.md（Release 說明）都有連結 | 已準備 |
| 簽章的檔案要帶 metadata：產品名稱 = 專案名稱，產品版本要一致 | exe 已加 ProductName / FileDescription；MSI 版本有 bug，見 §5 | **待處理** |
| 每次發佈都要人工核准 | SignPath 的簽章原則設定「需要核准」 | 維護者在 SignPath 設定 |

## 2. repo 裡已經準備好的東西

- `LICENSE-MIT`、`LICENSE-APACHE`：Cargo.toml 早就寫 `MIT OR Apache-2.0`，但 repo 裡沒有授權檔，現在補上。
- `docs/CODE_SIGNING_POLICY.md`：署名、要簽的檔案、團隊角色、隱私聲明。
- `docs/PRIVACY.md`：會傳什麼、存在哪裡、第三方元件。
- `README.md`：首頁的「Code signing policy」、隱私、授權、解除安裝段落。
- `deny.toml` 和 CI 的 `licenses` job：用 cargo-deny 檢查所有相依套件的授權，新加的套件若授權不在清單內，CI 會失敗。§4 的三個例外寫在 `exceptions`，處理掉之後要刪除。
- `.signpath/artifact-configuration.xml`：簽章範圍的參考稿（簽 MSI 裡的 `zapcast.exe`、MSI 本身、zip 裡的 `zapcast.exe`）。真正生效的是 SignPath 網站上的設定，這份是要貼過去的草稿。
- CI 的 `sign` job：只在 `v*` tag 且 repo 變數 `SIGNPATH_ORGANIZATION_ID` 有值時才跑，把 windows job 產出的 artifact 送去 SignPath，等人工核准後拿回簽好的檔案；`release` job 有簽好的就用簽好的，沒有就照舊用未簽的。沒設定變數前，CI 行為和現在一樣。
- `crates/zapcast-app/build.rs`：exe 資源加上 `ProductName` 與 `FileDescription`。

## 3. repo 還是私有時做不了的事

- **申請本身**：SignPath Foundation 只收開源專案，審查時要看得到原始碼和公開的 Release。
- **「已經公開發佈過」**：要先在 GitHub Releases 公開發佈一版未簽章的 MSI / zip（例如 v0.1.0-alpha.2）。
- **首頁的 Code signing policy**：要公開才看得到。
- README 上的 Release、下載數徽章在私有 repo 不會顯示。

私有期間可以先做的：§4 的授權處理、§5 的版本號修正、開好 MFA、確認 README 和文件內容。

## 4. 授權缺口

用 `cargo metadata` 盤點後，大部分是 MIT / Apache-2.0 / BSD，以下三個不在 OSI 認可清單：

| 套件 | 授權 | 怎麼處理 |
|---|---|---|
| `ffmpeg-next`、`ffmpeg-sys-next` 8.1 | WTFPL | 最大的一個。選項：(a) 換成 MIT 授權的 `rsmpeg`；(b) 自己用 bindgen 產生需要的那一小部分綁定；(c) 申請時先問 SignPath 能不能接受 |
| `epaint_default_fonts`（egui 預設字型） | 其中含 Ubuntu Font Licence | 關掉 egui 的預設字型，改用 OFL 授權的字型（例如 Noto Sans / Noto Sans TC，正好也解決中文字型） |
| `hexf-parse` 0.2（wgpu 間接相依） | CC0-1.0 | CC0 不在 OSI 清單，但很常見；申請時問 SignPath 是否接受，不行再看能不能關掉帶進它的功能 |

FFmpeg 本身是 LGPL-2.1，屬於 OSI 授權，沒有問題；我們自己編的精簡版不含 GPL 元件。

## 5. 版本號一致性

SignPath 要求產品版本一致。現在 CI 把所有預發佈版本（alpha.1、alpha.2…）的 MSI 版本都寫成 `0.1.0`，同一個版本號會對到不同內容。開發恢復後要修：例如把 `0.1.0-alpha.N` 對到 MSI 的 `0.1.0.N`，並讓 exe 的 FileVersion 用同一組數字。`sign` job 傳給 SignPath 的 `version` 參數也要跟著改。

## 6. 開源與 UxPlay（GPL）

- **想維持閉源，就不能用這個免費方案**。SignPath Foundation 要求整個專案和所有元件都是 OSI 授權的開源軟體，也不能另外賣商業授權。要閉源的話只能買付費憑證（例如 Azure Trusted Signing，約每月 10 美元）。
- **UxPlay 是 GPL-3.0，目前的做法沒問題**：ZapCast 只把它當獨立程式啟動、不連結、不隨附安裝包，GPL 不會延伸到 ZapCast。也因為不隨附，我們不會用自己的憑證簽到 UxPlay。未來若要做「自動下載 UxPlay」，下載的是上游檔案，也不簽。
- ZapCast 自己用 MIT OR Apache-2.0 是寬鬆授權，和上面兩點都相容。

## 7. 只能由維護者本人做的步驟

這些涉及建立帳號、接受條款或改 repo 設定，我沒有做：

1. 決定 repo 何時公開，並先處理 §4 的授權缺口。
2. 在 GitHub 公開發佈一版未簽章的 Release。
3. GitHub 帳號開啟 MFA。
4. 到 signpath.org 的 Apply 頁面送出申請（會要接受條款）。審核結果由 SignPath 決定。
5. 核准後在 SignPath 建立專案 `zapcast`、簽章原則 `release-signing`（設定需要人工核准）、Artifact 設定 `windows-release`（內容參考 `.signpath/artifact-configuration.xml`），並在 SignPath 帳號開 MFA。
6. 在 GitHub repo 設定：
   - Secret `SIGNPATH_API_TOKEN`
   - Variable `SIGNPATH_ORGANIZATION_ID`
   - 視 SignPath 要求安裝它的 GitHub App，或保留 workflow 裡的 `actions: read` 權限
7. 之後每次推 `v*` tag，到 SignPath 核准簽章要求。
