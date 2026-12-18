# 網頁接收模式（瀏覽器直接看投屏）— 規劃

狀態：規劃，尚未實作（2026-12-18）。對應 SPEC §4（自家協議）、§12.1、§12.5、§12.13。

## 1. 目標

沒裝 ZapCast 的裝置（手機、平板、別人的筆電、會議室電視的瀏覽器）打開一個網址就能看投屏畫面和聽聲音。

- 角色：**Publisher 端內建小型 HTTP 伺服器**，瀏覽器就是一個「網頁 Viewer」。不經過 Viewer app。
- 一次編碼，可給多個瀏覽器同時看（fan-out），不為每個瀏覽器各開一個編碼器。
- 非目標：網際網路／跨網段觀看、瀏覽器當 Publisher（`getDisplayMedia` 投出去）、錄影。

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

**建議：第一版做 B（WebRTC）**。手機掃 QR 碼就能看、不用跳過憑證警告，這是這個功能的主要使用情境；多出的幾十 ms 對「別人用瀏覽器看」可以接受。A 留作「低延遲模式」的第二步（給願意信任一次自簽憑證的固定裝置）。

如果仍想先做 A：多一步用 `rcgen` 產生每台機器固定的自簽憑證，頁面上教使用者第一次點「繼續前往」。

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

A 方案時的差異：`/ws` 改送二進位訊息（1 byte 類型 + 旗標〔關鍵幀〕+ 8 byte pts_us + payload）；影像用 `VideoDecoder`（`optimizeForLatency: true`，不給 `description` 時直接吃 Annex B），畫到 `<canvas>`；音訊用 `AudioDecoder('opus', 48000, 2)` 加 AudioWorklet，比照 §6 音訊追畫面。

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
- B 方案的媒體有 DTLS-SRTP 加密；A 方案走 HTTPS／WSS 也是加密的。HTTP 頁面本身（B）沒有加密，token 在同區網可被側錄，可接受的程度與現在的 UDP 明文一致，文件需寫明。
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
6. （之後）A 方案低延遲模式、雙編碼。

## 10. 待決定

- 第一版走 B（WebRTC，無憑證警告）還是 A（WebSocket，延遲最低但要 HTTPS 自簽憑證）？本文件建議 B。
- 有瀏覽器在看時，原生 Viewer 是否接受被降到 H.264？
- 觀看人數上限（建議預設 4，避免 Wi-Fi 被塞滿）。
