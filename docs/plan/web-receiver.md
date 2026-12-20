# 網頁接收模式（瀏覽器直接看投屏）— 規劃

狀態：第一版已在 PR #23 合進 develop（2026-12-18），0.2.0 可用。**已決定並實作：網頁接收與網頁投出去都用 WebRTC。**對應 SPEC §4（自家協議）、§12.1、§12.5、§12.13。

**進度（0.2.0）**
- 已做：`zapcast-web`（HTTP／HTTPS、WHEP 觀看、WHIP 投入、自簽憑證、私網限制、16 字 hex 代碼或 4 位碼、錯 5 次鎖 60 秒）；投影端「分享到瀏覽器」（埠 47810，最多 4 人，有人看才擷取編碼）；接收端可選「允許手機或瀏覽器投影過來」（HTTP 引導 47811、HTTPS 47812）；觀看與投入頁、鏡頭模式、麥克風預設關。瀏覽器一律 H.264。
- 未做：A 方案（WebSocket + WebCodecs 低延遲模式）、原生 Viewer 與瀏覽器同時在線時的雙編碼、各瀏覽器與 iOS 的完整實測、Linux 三種桌面的投出去實測。

## 1. 目標

沒裝 ZapCast 的裝置（手機、平板、別人的筆電、會議室電視的瀏覽器）打開一個網址就能看投屏畫面和聽聲音。

- 角色：**Publisher 端內建小型 HTTP 伺服器**，瀏覽器就是一個「網頁 Viewer」。不經過 Viewer app。
- 一次編碼，可給多個瀏覽器同時看（fan-out），不為每個瀏覽器各開一個編碼器。
- 第二部分：**網頁投出去**（瀏覽器當 Publisher，投到 ZapCast Viewer），見 §11。
- 第三部分：**手機鏡頭串流**（手機瀏覽器送鏡頭畫面到 ZapCast Viewer），見 §12。
- 非目標：網際網路／跨網段觀看、錄影。Miracast 接收另案規劃。

## 2. 先講結論：最大的限制是「安全環境」

WebCodecs（`VideoDecoder`、`AudioDecoder`）只在安全環境（HTTPS 或 localhost）可用。區網網址 `http://192.168.x.x:port` 不算安全環境，頁面上會直接沒有 `VideoDecoder`。

所以兩條路的代價跟原本想的不一樣：

| | A. WebSocket + WebCodecs | B. WebRTC（WHEP 式） |
|---|---|---|
| 網址 | 一定要 HTTPS，只能用自簽憑證，**每台新裝置第一次開都會看到憑證警告頁** | 純 HTTP 就能用（接收端 `RTCPeerConnection` 不需要安全環境），**沒有警告頁** |
| 延遲 | 最低：幀到就解碼，沒有 jitter buffer | 多一點：瀏覽器內建 jitter buffer，區網大約多幾十 ms |
| 音訊 | 自己用 `AudioDecoder` 解 Opus 再排程播放，要自己做音畫對齊 | 瀏覽器原生處理 Opus 與音畫同步 |
| 瀏覽器 | Chrome／Edge 穩；Firefox 130+ 桌面版；Safari 影像可、`AudioDecoder` 支援較晚，要實測；iOS 背景／省電行為要實測 | Chrome、Edge、Firefox、Safari（含 iPhone）都成熟 |
| 丟包 | TCP 不丟包，但會塞車，要自己做落後丟幀 | NACK／PLI 由協議處理 |
| 實作 | 改動小：HTTP + WS + 一頁 JS | 多一層 ICE／DTLS／SRTP，用 Rust 的 `str0m`（sans-IO，可直接送已編碼的 H.264）可以控制在合理範圍 |

**決定（2026-12-18）：第一版用 B（WebRTC）**。手機掃 QR 碼就能看、不用跳過憑證警告，這是這個功能的主要使用情境；多出的幾十 ms 對「別人用瀏覽器看」可以接受。A 留作「低延遲模式」的第二步（給願意信任一次自簽憑證的固定裝置）。

A 不在第一版範圍，之後若要做「低延遲模式」再評估（需 `rcgen` 自簽憑證）。

## 3. 架構（以 B 為主）

```
Publisher（現有）擷取 → 編碼 H.264 ─┬→ 自家 UDP（原生 Viewer）
                                    └→ WebBroadcaster ─→ 每個瀏覽器一個 str0m 連線
HTTP 伺服器（同一埠）
  GET  /           內嵌的單頁 HTML/JS（include_str!）
  POST /whep       收瀏覽器 SDP offer，回 answer（WHEP 風格，一次來回，不需要 WebSocket）
  DELETE /whep/:id 結束
```

- 新模組放 `zapcast-net::web`（HTTP、WHEP、連線管理），頁面資產放 `crates/zapcast-app/web/`。
- HTTP 用 std `TcpListener` 或 `tiny_http`，不引入 tokio（app 現在是執行緒模型）。WebRTC 媒體走一個 UDP 埠，所有瀏覽器共用（str0m 依來源位址分派）。
- 頁面：`<video autoplay muted playsinline>`，按一下才開聲音（瀏覽器自動播放限制）；全螢幕按鈕；斷線自動重連。

（參考，之後的低延遲模式）A 方案時的差異：`/ws` 改送二進位訊息（1 byte 類型 + 旗標〔關鍵幀〕+ 8 byte pts_us + payload）；影像用 `VideoDecoder`（`optimizeForLatency: true`，不給 `description` 時直接吃 Annex B），畫到 `<canvas>`；音訊用 `AudioDecoder('opus', 48000, 2)` 加 AudioWorklet，比照 §6 音訊追畫面。

## 4. 編碼：H.264 為主，HEVC 不給網頁

- 瀏覽器 HEVC 支援看平台硬體（Chrome 需硬解、Firefox 沒有），不可靠。**網頁 Viewer 一律協商 H.264**（Constrained Baseline 或 High，WebRTC 需宣告對應 `profile-level-id`）。
- 同時有原生 Viewer（HEVC）和瀏覽器時：第一版只允許一種編碼，有瀏覽器在看就整個 session 用 H.264（§12.6 降級路徑已有 H.264）。第二版再考慮雙編碼。
- 音訊沿用 Opus 48 kHz，WebRTC 與 WebCodecs 都原生支援。

## 5. 關鍵幀、延遲與塞車

- GOP 無限（§4.2），新瀏覽器加入一定要關鍵幀：加入時觸發一次 I-frame（優先 intra refresh，§12.5）。多個瀏覽器同時加入時合併成一次（沿用 `KeyframeGate` 的節流）。
- WebRTC：瀏覽器的 PLI／FIR 對應到現有 `keyframe-request` 路徑；NACK 由 str0m 處理。
- 落後處理（A 方案必做，B 方案作為保險）：某瀏覽器送出佇列超過約 2 幀，就丟掉它的非關鍵幀直到下一個關鍵幀，並請求 I-frame；不拖慢其他觀看者與原生 Viewer。
- ABR：瀏覽器的丟包／RTT 回報併入 §12.10 階梯；多觀看者時以最差的那個為準，但設下限避免一台爛 Wi-Fi 拖垮全部。

## 6. 瀏覽器怎麼找到網址

瀏覽器不能做 mDNS 瀏覽，所以由 app 顯示：

- Publisher 介面新增「分享到瀏覽器」開關；開啟後顯示網址 `http://<IP>:<埠>` 和 **QR 碼**（`qrcode` crate 畫在 egui 裡）。IP 取 §12.1 選定的網卡。
- 埠固定（預設一個，可在設定改），方便書籤；被占用時自動換下一個並更新顯示。
- 可選：用 mDNS 發布 `zapcast-<名稱>.local` A 記錄。macOS／iOS 可用，Android 與 Windows 瀏覽器支援不一，只當加分項。

## 7. 安全

- **預設關閉**，要在 Publisher 手動開；投屏結束就關伺服器。
- 只綁定選定的區網網卡；拒絕非私有網段來源（非 10/8、172.16/12、192.168/16、169.254/16、fd00::/8 一律拒絕）。不做 UPnP、不開對外。
- 存取碼：QR 碼網址帶一個每次開啟隨機產生的 token（`?k=…`），沒帶 token 或錯誤就要求輸入 4 位 PIN（沿用 §12.13 的 PinMode）；PIN 錯誤 5 次鎖 1 分鐘。
- Publisher 介面列出目前在看的瀏覽器（IP、瀏覽器種類），可以逐一踢掉；§12.9 的「正在投屏」提示要包含「N 個瀏覽器正在看」。
- B 方案的媒體有 DTLS-SRTP 加密；A 方案走 HTTPS／WSS 也是加密的。HTTP 頁面本身（B）沒有加密，token 在同區網可被側錄。自家協議 UDP 在雙方都支援 `enc-v1` 時已加密（SPEC §4.5），但 signaling 與這張 HTTP 觀看頁仍是明文，文件需寫明。
- Windows 防火牆：首次開啟會跳出允許提示（TCP 頁面埠 + UDP 媒體埠），§12.8 的防火牆指引要補上。

## 8. 工作量估計（粗估）

| 項目 | B（WebRTC） | A（WS + WebCodecs） |
|---|---|---|
| HTTP 伺服器、內嵌頁面、QR 碼、設定 | 1 天 | 1 天 |
| 傳輸（str0m／WHEP 或 WS 封裝） | 2–3 天 | 0.5–1 天 |
| 前端解碼播放 | 0.5 天（`<video>`） | 1.5–2 天（canvas + 音訊排程） |
| fan-out、關鍵幀、落後丟幀、ABR 串接 | 1 天 | 1 天 |
| HTTPS 自簽憑證與引導 | — | 0.5 天 |
| 安全（token／PIN／踢人）與 UI | 1 天 | 1 天 |
| 各瀏覽器實測（Chrome、Edge、Firefox、Safari、iPhone、Android） | 1 天 | 1.5 天 |
| **合計** | **約 6–8 天** | **約 6.5–8 天** |

A 的傳輸較省，但省下的時間大多花在前端解碼、音訊與憑證引導上，總量差不多，所以用使用體驗（沒有憑證警告）來選。

## 9. 開發順序

1. 原型：固定 H.264 檔案 → str0m → 瀏覽器 `<video>`，量測區網延遲（目標：比原生 Viewer 多 ≤ 80 ms）。
2. 接上 Publisher 實際編碼輸出、單一瀏覽器、加入時關鍵幀。
3. fan-out 多瀏覽器、落後處理、ABR。
4. 安全（token／PIN、私網限制、觀看者列表與踢人）、QR 碼與設定頁。
5. 跨瀏覽器實測與 §12.8 錯誤提示。
6. 網頁投出去（§11）：HTTPS 自簽憑證、投屏頁、Viewer 端 WebRTC 接收 adapter，共用 1–3 步的 str0m 與 WHIP／WHEP 程式碼。
7. 手機鏡頭串流（§12）：在投屏頁加鏡頭模式，共用第 6 步的 Viewer 端 adapter。
8. （之後）A 方案低延遲模式、雙編碼。

## 10. 待決定

- 有瀏覽器在看時，原生 Viewer 是否接受被降到 H.264？
- 觀看人數上限（建議預設 4，避免 Wi-Fi 被塞滿）。

## 11. 網頁投出去（瀏覽器 → ZapCast Viewer）

情境：沒裝 ZapCast 的電腦（借來的筆電、Chromebook）打開 Viewer 顯示的網址，選螢幕或分頁投到大螢幕。

### 11.1 做法

- **Viewer 端**內建 HTTP 伺服器，提供投屏頁；瀏覽器用 `getDisplayMedia()` 擷取，用 **WebRTC** 送出（瀏覽器內建硬體編碼、壅塞控制、Opus 音訊）。
- 信令沿用 §3 的 WHIP 風格：`POST /whip` 送 offer、回 answer。Viewer 端用 str0m 收 RTP，解出 H.264 NAL 與 Opus，餵給現有的 ffmpeg 解碼器與呈現路徑，當成 session manager 的第四個 adapter（「網頁」），照 §5.1 搶佔與「投屏需確認」。
- SDP 只接受 H.264（拒絕 VP8／VP9／AV1，避免 Viewer 多一套解碼器）；Chrome、Edge、Safari、Firefox 都能送 H.264。
- 不用 WebSocket + WebCodecs `VideoEncoder` 自己送：要自己做壅塞控制、音訊擷取與編碼，工作量大很多，而且一樣需要 HTTPS。這一側直接定案用 WebRTC。

### 11.2 一定要 HTTPS

`getDisplayMedia()` 和 WebCodecs 一樣只在安全環境可用，區網 http 網址不行。所以投屏頁必須走 HTTPS 自簽憑證（`rcgen` 產生、每台 Viewer 固定），第一次開會有憑證警告，頁面上要教使用者點「繼續前往」。

這代表：**只要網頁投出去在範圍內，HTTPS 自簽憑證就是必做**。§2 的取捨要重新看：

- 接收用 B（WebRTC）、投出去也用 WebRTC：兩邊共用 str0m 與 WHIP／WHEP 程式碼，最省。接收頁可以維持 http 無警告，投屏頁走 https。
- 接收用 A：WebSocket 接收和 WebRTC 投出去是兩套傳輸，但 HTTPS 已經有了，A 的「憑證警告」缺點只剩下「觀看的裝置也要點一次」。

已決定：兩邊都用 WebRTC。

### 11.3 瀏覽器支援（2026-12，依 caniuse／MDN）

| 瀏覽器 | 能否投出去 | 備註 |
|---|---|---|
| Chrome／Edge（Windows、macOS、Linux、ChromeOS） | 可以 | 分頁音訊可抓；Windows／ChromeOS 整個螢幕可帶系統音訊；macOS 整個螢幕沒有系統音訊 |
| Firefox 桌面版 | 可以 | 一般不帶音訊 |
| Safari macOS | 可以 | 不帶音訊 |
| Safari iOS／iPadOS | iOS 27 起列為支援 | 能抓到的範圍（只有網頁還是整個裝置）要實測；iPhone 本來就有 AirPlay（§5.2），優先引導用 AirPlay |
| Android（Chrome、Firefox、Samsung） | 不行 | 不支援 `getDisplayMedia()`；Android 走 §13 原生 app |

`getDisplayMedia()` 的音訊只是請求，瀏覽器可以不給，頁面要檢查 `getAudioTracks()`，沒有音訊時提示「此瀏覽器只投畫面」。

### 11.4 延遲與畫質

- 瀏覽器編碼器不受我們控制（GOP、B-frame、碼率由瀏覽器決定），延遲預期比原生 Publisher 高，目標 ≤ 150 ms。Viewer 端照 §6 畫面不等、音訊追畫面，關掉不必要的 jitter buffer。
- 用 `contentHint = "detail"`（文字清楚優先）或 `"motion"`（影片），在投屏頁讓使用者選；`RTCRtpSender.setParameters` 設碼率上限（1080p 約 8–15 Mbps）。
- 關鍵幀：Viewer 解碼錯誤時送 PLI，瀏覽器自己補 I-frame。

### 11.5 安全

- 預設關閉，在 Viewer 設定開啟；投屏頁沿用 §7 的私網限制。
- 一定要 PIN：投屏頁先輸入 Viewer 待機畫面上的 PIN（§12.13 的 PinMode；PIN 關閉時仍顯示一次性 4 位碼），避免同網段任何人直接投上大螢幕。
- 待機畫面顯示投屏頁網址與 QR 碼（給筆電用，手機不能投）。

### 11.6 工作量（在網頁接收 B 方案之上）

| 項目 | 估計 |
|---|---|
| HTTPS 自簽憑證與引導頁 | 0.5 天 |
| 投屏頁（getDisplayMedia、WHIP、音訊檢查、畫質選項） | 1 天 |
| Viewer 端 str0m 接收 → 解碼 → 呈現，成為 session adapter | 2 天 |
| PIN、搶佔／確認、待機畫面 QR 碼 | 1 天 |
| 各瀏覽器實測（含 iOS 27） | 1 天 |
| **合計** | **約 5–6 天**（單獨做、沒有共用 str0m 時約 7–8 天） |

## 12. 手機鏡頭串流（手機瀏覽器 → ZapCast Viewer）

情境：手機打開 Viewer 顯示的網址，把鏡頭畫面送到大螢幕（展示實物、白板、文件，或當臨時視訊鏡頭）。不用裝 app。

### 12.1 做法

- 和 §11 是同一頁、同一條路：投屏頁多一個「鏡頭」模式，用 `getUserMedia({ video: { facingMode } })` 取代 `getDisplayMedia()`，之後一樣用 WebRTC（WHIP）送到 Viewer，走 §11 的 Viewer 端 adapter。
- 手機上頁面預設就是鏡頭模式（手機瀏覽器本來就不能投螢幕，iOS 27 除外）；桌面瀏覽器兩種模式都給，桌面的視訊鏡頭也能用。
- 前後鏡頭切換：用 `RTCRtpSender.replaceTrack()` 換軌，不用重新協商，畫面不中斷。
- 只送 H.264，與 §11 相同。iOS Safari 與 Android Chrome 都能硬體編碼 H.264。

### 12.2 HTTPS 與憑證（手機上最麻煩的一段）

`getUserMedia()` 也只在安全環境可用，所以鏡頭頁同樣走 §11.2 的自簽 HTTPS。手機上的實際狀況：

- **iOS Safari：** 出現「此連線不是私人連線」，要點「顯示詳細資訊」→「瀏覽此網站」，步驟比桌面多。接受後 Safari 會記住一段時間。
- **Android Chrome：** 出現「你的連線不是私人連線」，點「進階」→「繼續前往」。之後同一個憑證通常不會再問，但清除瀏覽資料後要重來。
- 頁面上（http 的引導頁）先用圖示教這兩個步驟，再跳到 https 鏡頭頁，避免使用者看到警告就關掉。
- 接受自簽憑證後鏡頭是否一定能開，iOS 與 Android 都要實測（理論上 https 即為安全環境，但各瀏覽器對憑證錯誤的頁面有不同限制）。
- 進階選項（之後）：讓 Viewer 產生一個本機 CA，使用者在手機安裝一次描述檔就不再有警告。步驟多，只給固定裝置（例如會議室常用手機）用，不放第一版。

### 12.3 鏡頭權限

- 第一次使用瀏覽器會問「允許使用相機」。要在使用者按下「開始」按鈕後才呼叫 `getUserMedia()`（iOS 要求由使用者操作觸發）。
- 拒絕過之後瀏覽器不會再問：頁面偵測到 `NotAllowedError` 時，顯示如何到設定裡重新允許（iOS：設定 → Safari → 相機；Android：網址列左側的鎖頭 → 權限）。
- 鏡頭被其他 app 占用（`NotReadableError`）時提示關掉其他 app。
- 手機鎖定螢幕或切到其他 app 時，瀏覽器會暫停鏡頭；頁面上要求「保持螢幕開啟」（Wake Lock API，有支援就用），回到頁面時自動恢復送出。

### 12.4 解析度、幀率與碼率

| 選項 | 解析度／幀率 | 碼率上限 | 用途 |
|---|---|---|---|
| 標準（預設） | 1280×720，30 fps | 約 3 Mbps | 一般展示、省電 |
| 清晰 | 1920×1080，30 fps | 約 6 Mbps | 看文件、白板文字 |
| 流暢 | 1280×720，60 fps（手機支援才給） | 約 5 Mbps | 動作多的畫面 |

- 用 `getUserMedia` 的 `ideal` 值請求，手機給不到就自動降，頁面顯示實際拿到的規格。
- 碼率用 `RTCRtpSender.setParameters()` 設上限；Wi-Fi 差時交給 WebRTC 自己的壅塞控制往下調。
- `contentHint`：文件／白板選 `"detail"`，其他選 `"motion"`。
- 麥克風預設關（2026-12-18 已決定，避免和大螢幕的喇叭形成回音），可手動開；開啟時打開瀏覽器的回音消除。
- 手機轉向：WebRTC 的影像方向資訊（CVO）要確認 str0m 是否支援；不支援就讓瀏覽器在送出前轉好畫面，Viewer 端只負責等比縮放。
- 前鏡頭在手機上預設左右翻轉，Viewer 端顯示時不翻轉（文字才是正的），可在 Viewer 切換。

### 12.5 在 Viewer 上的樣子

- 與網頁投屏同一個 session adapter，照 §5.1 搶佔與「投屏需確認」；PIN 規則同 §11.5。
- 待機畫面的確認提示與投屏中標示寫「<手機名稱或瀏覽器> 的鏡頭」，和螢幕投屏區分。
- 直式畫面（手機直拿）在橫式大螢幕上置中加黑邊，不裁切；Viewer 提供「填滿」切換。
- 隱私：§12.9 的提示要包含鏡頭；手機頁面上一直顯示「正在傳送鏡頭到 <Viewer 名稱>」與停止按鈕。

### 12.6 工作量（在 §11 之上）

| 項目 | 估計 |
|---|---|
| 投屏頁加鏡頭模式、前後鏡頭切換、畫質選項 | 1 天 |
| 權限與錯誤提示、Wake Lock、回到頁面恢復 | 0.5 天 |
| 憑證引導頁（iOS、Android 圖示說明） | 0.5 天 |
| Viewer 端方向、翻轉、直式畫面顯示 | 0.5 天 |
| 手機實測（iPhone、Android 各兩三台） | 1 天 |
| **合計** | **約 3–4 天**（不含 §11 本身） |
