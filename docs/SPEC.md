# ZapCast — 區網投屏應用規格

> 版本：v1.3（2026-12-18，追加 §12.15 裝置命名與 AirPlay 開關、§13 Android / Android TV；v1.2 追加 §12.10–12.14；產品名定為 ZapCast，不另取中文名）
> 定位：區網內 AirPlay 式投屏，極限效能，只投屏不控制。取代微軟無線顯示（Miracast）的慢與抖。
> 參考對象：TailRemote（效能上限）、Screego（房間模型，已簡化）、UxPlay（AirPlay 接收）、Mirlow（音訊同步策略）。

---

## 1. 產品定義

### 1.1 一句話
一個桌面應用，可切換 Publisher / Viewer 兩種角色。Publisher 選裝置、選視窗，一鍵投過去；Viewer 常駐監聽，開著放著就好。同時支援自家協議、AirPlay（iPhone 投屏）、Miracast（第二期評估）。

### 1.2 核心原則
- **只投屏，不控制**：無輸入回傳、無滑鼠同步、無剪貼簿。
- **僅限區網**：無中央 server、無帳號、無雲端。mDNS 發現，P2P 直連。
- **極限效能**：原生擷取零拷貝 + 硬體編碼低延遲模式 + UDP 傳輸 + 零緩衝呈現。目標 glass-to-glass 延遲 ≤ 25ms（60Hz viewer）、≤ 15ms（120Hz viewer）。對照 Miracast 100ms 起跳。
- **一次一個，後來擠掉先來**：Viewer 只接受一個 active session，新投屏直接搶佔舊的，行為與 AirPlay 一致。
- **原生對原生，零 SSL**：自家協議 signaling 明文（區網信任模型，可選 PIN 配對）。不碰瀏覽器，避開 secure context 憑證問題。

### 1.3 非目標
- 遠端控制、檔案傳輸、語音通話、錄影、多人同時投屏分屏、跨網際網路投屏、延伸桌面虛擬驅動（IddCx，第二期評估；延伸桌面與 macOS／Linux 投出去的規劃見 `docs/plan/extended-desktop-and-cast-out.md`）。

---

## 2. 角色與使用流程

### 2.1 應用形態
- 單一桌面應用（Windows 優先，架構預留 macOS/Linux）。
- 啟動後可選模式：Publisher / Viewer，模式可即時切換；Viewer 模式可最小化常駐。
- 設定：設備名稱（mDNS 廣播用）、投屏需確認開關（預設關）、PIN 配對（預設關）。

### 2.2 Publisher 流程
1. 開啟應用 → 自動 mDNS 掃描區網 Viewer，列表顯示設備名稱、IP、支援協議、目前狀態（閒置 / 被誰占用）。
2. 選目標裝置 → 選投屏來源（整台螢幕 / 指定視窗，視窗列表即時更新）。
3. 按投屏 → 建立 session，開始推流。UI 顯示延遲、碼率、fps、編碼器。
4. 停止投屏 → 結束 session，Viewer 回待機畫面。
5. 若被別人擠掉 → 收到通知，UI 顯示「已被 <設備名> 取代」，自動停止推流。

### 2.3 Viewer 流程
1. 開啟應用切 Viewer 模式 → 設定設備名稱 → 進入待機畫面（全螢幕顯示設備名稱與連線提示，可最小化）。
2. 同時監聽三協議（見 §5）。任一協議投屏進來 → 全螢幕呈現，顯示來源設備名（短暫 overlay）。
3. 新投屏進來 → 擠掉舊 session，無縫切換（目標切換黑屏 ≤ 500ms）。
4. 投屏結束 → 回待機畫面。
5. 若開啟「投屏需確認」→ 跳提示，接受才呈現，拒絕則回覆 publisher 被拒。

### 2.4 iPhone 投屏流程
- Viewer 廣播 AirPlay 服務，iPhone 控制中心螢幕鏡像選該設備名稱即可，零安裝。
- AirPlay session 與自家協議 session 共用搶佔邏輯，互相可擠掉。

---

## 3. 系統架構

```
┌───────────────────────── Publisher ─────────────────────────┐
│ UI（裝置列表 / 視窗選擇）                                    │
│ mDNS Browser ── 發現 Viewer                                  │
│ Capture: DXGI Desktop Duplication（螢幕）/ WGC（視窗）      │
│ Audio: WASAPI Loopback                                       │
│ Encode: NVENC / AMF / QuickSync HEVC 低延遲 + Opus          │
│ Transport: UDP（RTP 或自寫）+ TCP signaling                  │
└──────────────────────────────────────────────────────────────┘
                              │ 區網 P2P
┌───────────────────────── Viewer ────────────────────────────┐
│ Session Manager（搶佔邏輯，三協議共用）                      │
│ Adapters: 自家協議 / AirPlay(UxPlay) / Miracast(第二期)      │
│ Decode: 硬體 HEVC/H.264（D3D11VA / MediaFoundation）        │
│ Present: D3D11 全螢幕零拷貝呈現（mpv 僅作驗證期替代）       │
│ Audio: WASAPI 輸出，音訊追影像同步                           │
│ mDNS Responder ── 廣播設備名稱與協議                         │
└──────────────────────────────────────────────────────────────┘
```

### 3.1 模組劃分
| 模組 | 職責 | 備註 |
|---|---|---|
| `discovery` | mDNS 廣播/瀏覽 | 自家服務 `_zapcast._tcp`，AirPlay 走 Bonjour 標準服務 |
| `signaling` | TCP 連線、session 建立/搶佔/結束、能力協商 | 明文 JSON 或 Protobuf |
| `capture` | 螢幕/視窗擷取 | DXGI（螢幕）、Windows.Graphics.Capture（視窗） |
| `audio-capture` | 系統音訊擷取 | WASAPI loopback，指定視窗投屏時取該 process 音訊（process loopback） |
| `encoder` | 硬體編碼 | HEVC 優先，H.264 fallback；低延遲參數見 §4.2 |
| `transport` | UDP 媒體傳輸 | RTP 封裝或自寫；NACK 只補關鍵幀 |
| `decoder` | 硬體解碼 | 零緩衝，frame 到即呈現 |
| `presenter` | 全螢幕呈現 | D3D11 swapchain，vsync 對齊 |
| `audio-sync` | 音訊對齊 | 影像主時鐘，音訊 resampling 追趕 |
| `session-manager` | 搶佔、狀態機 | 三協議 adapter 共用 |
| `airplay-adapter` | UxPlay 引擎整合 | 同步策略改造見 §5.2 |
| `ui` | Publisher/Viewer 介面 | 技術選型見 §7 |

---

## 4. 自家協議

### 4.1 發現（mDNS）
- 服務類型：`_zapcast._tcp.local`
- TXT 記錄：`name=<設備名稱>`、`proto=1`（協議版本）、`caps=hevc,h264,opus,enc-v1,cursor-overlay`、`state=idle|busy`、`busy_by=<設備名>`（busy 時）
- `cursor-overlay`：雙方都宣告時，整螢幕投屏的游標走獨立 UDP 通道（§12.3）。舊版對端沒有此能力時，游標仍畫進畫面。
- Viewer 狀態變更時更新 TXT，Publisher 列表即時反映占用狀態。

### 4.2 媒體參數
- 影像：HEVC 優先（viewer 不支援才降 H.264）；解析度跟隨來源，最高 4K；fps 跟隨來源螢幕，最高 120。
- 編碼低延遲設定：關 B-frame、單幀 VBV、GOP 無限（僅關鍵幀請求時出 I-frame）、preset 最快檔（NVENC P1 / AMF speed / QuickSync 最高速度）、CBR 或 capped VBR，碼率依解析度：1080p60 約 15Mbps、1440p60 約 25Mbps、4K60 約 45Mbps，區網頻寬充足寧可給高。
- 音訊：Opus 48kHz 立體聲，10ms frame，128kbps。
- 時間戳：影像與音訊共用同一 monotonic 時鐘（publisher 端擷取時刻），RTP timestamp 或自寫 header 攜帶。

### 4.3 傳輸
- Signaling：TCP，JSON 訊息：`hello`（能力協商）、`start`、`stop`、`preempted`（被擠掉通知）、`keyframe-request`、`ping/pong`（延遲量測）。
- 媒體：UDP。封包遺失不重傳一般幀（等下一幀），僅關鍵幀遺失時 viewer 請求 publisher 補發 I-frame。串流種類：`1` 影像、`2` 音訊、`3` 游標 overlay（僅雙方宣告 `cursor-overlay` 時發送；舊版忽略未知種類）。
- 擁塞控制：區網假設頻寬充足，固定高碼率；偵測到持續丟包（>2%）才階梯降碼率，恢復後緩升。TWCC 類即時回饋為第二期。
- 加密：預設無（區網信任）。可選 PIN 配對：首次連線 viewer 顯示 PIN，publisher 輸入後交換共享密鑰，之後 signaling 帶 HMAC。媒體加密（SRTP）第二期。

### 4.4 延遲預算（區網，1080p60）
| 階段 | 預算 |
|---|---|
| 擷取（DXGI） | ≤ 1ms |
| 編碼（硬體低延遲） | ≤ 3ms |
| 網路（區網 UDP） | ≤ 1ms |
| 解碼（硬體） | ≤ 3ms |
| 呈現等 vsync（60Hz） | ≤ 16ms（平均 8ms） |
| **總計** | **≤ 25ms（120Hz viewer ≤ 15ms）** |

vsync 是大頭。Viewer 呈現用 tearing 允許模式（DXGI ALLOW_TEARING）可再砍，但可能撕裂，設為選項預設關。

---

## 5. Viewer 三協議監聽

### 5.1 Session Manager 與搶佔
- 狀態機：`IDLE → ACTIVE(source) → IDLE`；ACTIVE 中收到新 session 請求 → 通知舊來源被擠掉（自家協議送 `preempted`，AirPlay 直接斷開），切換到新來源。
- 三協議 adapter 統一輸出介面：解碼後 video frame（GPU texture）+ audio PCM + 時間戳，session manager 只管誰 active，presenter 只管呈現。
- 「投屏需確認」開啟時，新 session 先進 `PENDING`，使用者接受才搶佔。

### 5.2 AirPlay（UxPlay 整合與優化）
- 引擎：UxPlay（GPL-3.0，注意授權傳染，見 §8）。參考 uxplay-windows 專案的 Windows 移植。
- **卡頓根因與優化（核心改造）**：UxPlay 預設同步策略讓畫面等音訊對齊，實測引入約 180ms 延遲。改為 Mirlow 策略：**畫面不等、音訊追畫面**——video frame 到即呈現，audio 用 resampling 微調對齊。Mirlow 實測 iPhone→Windows 28ms、音畫差 ≤10ms，證明可行。
- 其他優化：要求 iPhone 送 H.265（請求高於 1080 線的畫面觸發）、請求 60fps（UxPlay 預設 30）、硬體解碼。
- Bonjour 廣播設備名稱，與自家 mDNS 服務並存。

### 5.3 Miracast（預計支援，規劃見 docs/plan/miracast-receiver.md）
- Windows 當 Miracast receiver 需 Wi-Fi Direct 發現，第三方實作困難（AirShow 在 Linux 用 wpa_supplicant 做到，Windows 無成熟開源方案）。
- 第一期不做。需要時用系統內建「投影到此電腦」頂替，與本應用並存（搶佔邏輯不涵蓋系統功能，屬已知限制）。

---

## 6. 音訊對齊設計

- **主時鐘 = 影像**。Video frame 依擷取時間戳盡快呈現，不等待音訊。
- 音訊以相同時鐘時間戳進 ring buffer，輸出端依「目前呈現 frame 的時間戳」決定播放位置；偏差用 resampling 速率微調（±0.5% 內無感）吸收，不做跳幀/靜音補償（偏差 >100ms 才硬重置）。
- 目標音畫差 ≤ ±10ms。
- Publisher 端音訊擷取與影像擷取同一 monotonic 時鐘打戳，避免源頭漂移。
- AirPlay adapter 同策略：UxPlay 輸出的音訊時間戳重新對齊到呈現時鐘。

---

## 7. 技術選型建議

| 層 | 建議 | 理由 |
|---|---|---|
| 核心（capture/encode/transport/present） | C++ 或 Rust | DXGI/NVENC/D3D11 原生 API，零拷貝路徑 |
| UI | WinUI 3 / WPF（Windows 優先）或 Tauri（跨平台預留） | Publisher 列表與設定介面，效能不敏感 |
| mDNS | Bonjour SDK 或自寫 responder（AirPlay 需要 Bonjour 相容） | UxPlay 依賴 |
| AirPlay | UxPlay fork | 同步策略改造 |
| 呈現驗證期 | mpv（`--profile=low-latency --no-cache`） | 快速驗證推流，正式版換 D3D11 自寫 |
| 傳輸 | 自寫 UDP + 簡單 header，或 RTP | 區網場景自寫可控；RTP 生態成熟但封裝開銷 |

備選路線：TailRTC（AGPL-3.0，sender-only WebRTC 棧）可作自家協議傳輸層，省掉自寫 UDP/擁塞控制，代價是 WebRTC 協商複雜度與 AGPL 授權。區網固定高碼率場景自寫 UDP 更簡單，建議自寫。

---

## 8. 授權注意

- UxPlay：GPL-3.0。整合進應用 → 應用需 GPL 開源，或將 AirPlay adapter 做成獨立 process 以 IPC 通訊隔離（授權邊界需法務確認，工程上先採 process 隔離）。
- TailRTC：AGPL-3.0（若採用）。
- 自家協議與核心：無授權限制。

---

## 9. 開發順序

1. **P0 自家協議最小閉環**：Publisher 擷取螢幕 → 硬編 → UDP → Viewer 硬解呈現。驗證延遲預算。mpv 作 viewer 快速驗證，之後換 D3D11。
2. **P1 產品化**：mDNS 發現、裝置列表、視窗選擇、設備名稱、搶佔邏輯、音訊擷取與對齊、被擠掉通知。
3. **P2 AirPlay**：UxPlay 整合（process 隔離）、同步策略改造、H.265/60fps 請求、與 session manager 整合搶佔。
4. **P3 打磨**：PIN 配對、投屏需確認、丟包降碼率、tearing 選項、統計 overlay（延遲/碼率/fps）。
5. **評估期**：Miracast、延伸桌面（IddCx）、macOS/Linux 移植、SRTP 加密。
6. **下一期：Android / Android TV**（見 §13）。Windows alpha 實機測過後開始；先做 Android TV Viewer（只收自家協議），再做手機 Publisher。

---

## 10. 驗收標準

| 項目 | 標準 |
|---|---|
| 自家協議延遲 | 區網 1080p60，glass-to-glass ≤ 25ms（高速攝影或時間戳量測） |
| 音畫同步 | 音畫差 ≤ ±10ms，連續播放 30 分鐘無漂移累積 |
| 搶佔切換 | 新投屏擠掉舊的，黑屏 ≤ 500ms，舊 publisher 收到通知 |
| iPhone 投屏 | AirPlay 連線成功，延遲 ≤ 50ms，音畫差 ≤ ±15ms |
| 發現 | Viewer 上線後 Publisher 列表 3 秒內出現；狀態變更 3 秒內反映 |
| 穩定性 | 連續投屏 2 小時無崩潰、無明顯掉幀（區網丟包 <0.1% 時） |
| 視窗投屏 | 指定視窗投屏，視窗移動/縮放即時跟隨，音訊為該 process 音訊 |
| 待機 | Viewer 待機 CPU <1%，投屏中 publisher CPU <15%（硬編路徑） |

---

## 11. 已知風險

- **編碼器調校**：各家硬編低延遲參數行為不一，NVENC/AMF/QuickSync 需逐一驗證延遲與畫質。
- **視窗擷取音訊**：process loopback 在部分 Windows 版本/情境不穩定，需 fallback 系統音訊。
- **UxPlay 授權與維護**：GPL 隔離設計與上游同步成本。
- **Wi-Fi 抖動**：無線區網丟包/抖動會直接反映在畫面（不重傳策略的代價）；有線 viewer 體驗最佳，文件需明示。
- **防火牆**：首次執行需引導使用者允許區網 UDP/TCP 與 mDNS（UDP 5353）。

---

## 12. 補充設計（v1.1，2026-12-18 追加）

### 12.1 監聽網卡選擇
- 設定中可選監聽網卡：自動（預設）/ 指定單一網卡 / 全部網卡。
- 自動模式：優先有線，其次 Wi-Fi，排除 VPN 虛擬網卡（Tailscale、WireGuard 等 100.64.0.0/10 與虛擬介面預設不廣播，避免流繞遠路或跨網段洩漏發現資訊）。
- 指定模式：mDNS 廣播、signaling 監聽、媒體接收全部綁定該介面 IP；Publisher 端同理，發現與推流走同一張卡，避免非對稱路由。
- 網卡狀態變更（拔線、切 Wi-Fi）時自動重新綁定並重新廣播，active session 中斷時通知對方並回待機，不靜默掛死。
- AirPlay adapter 同步套用網卡選擇（Bonjour 廣播介面一致），避免 iPhone 看得到卻連不上。

### 12.2 時鐘同步與漂移校正
- 不假設兩端時鐘一致。Signaling 建立時做 NTP 式往返量測估計時鐘偏移，之後每 10 秒 ping/pong 重新校正。
- 音訊對齊以校正後時間戳為準；校正值緩慢套用（slew）不跳變，避免音訊爆音。
- 驗收補充：連續投屏 2 小時音畫差仍 ≤ ±10ms。

### 12.3 滑鼠游標合成
- DXGI Desktop Duplication 的畫面不含游標。雙方都宣告 `cursor-overlay` 且投整個螢幕時，Publisher 把游標從畫面拿掉，另開 UDP `StreamKind::Cursor = 3` 傳送位置、可見性與形狀；Viewer 在 letterbox 後的畫布上疊加。
- 游標封包（小端）：`u64 pts_us | i32 x | i32 y | u8 visible | u8 has_shape`，若 `has_shape=1` 再接 `u64 shape_id | u32 width | u32 height | u32 hotspot_x | u32 hotspot_y | u32 pixels_len | pixels`。`pixels` 為 BGRA，長度 `width * height * 4`；`pixels_len = 0` 表示沿用 Viewer 已快取的同一 `shape_id`。
- `shape_id` 為寬、高、熱點與像素的 FNV-1a。形狀不變時只送參考；Publisher 至少每秒重送一次完整點陣圖，避免 UDP 丟包或傳送佇列滿了之後 Viewer 一直沒有游標圖。讀取 DXGI 游標形狀失敗時沿用上一張，不因此重建擷取。
- 舊版對端、視窗投屏、Linux/macOS，以及 DXGI 退回 WGC 時，游標仍畫進畫面（WGC 由系統合成游標）。
- 視窗投屏時游標座標換算到視窗相對座標，游標在視窗外不顯示。
- 設定可關閉游標顯示（看影片場景）。

### 12.4 來源消失與解析度變更
- 投屏視窗被關閉：Publisher 通知 Viewer 來源結束，Viewer 回待機，Publisher UI 提示重新選擇。
- 解析度/刷新率變更、全螢幕遊戲切換導致 DXGI duplication 失效：自動重建擷取與編碼器，Viewer 端以新參數重建解碼器，切換黑屏 ≤ 1 秒，不斷 session。
- Viewer 比例不一致：一律 letterbox 保持比例不裁切，黑邊填滿；直式來源置中。

### 12.5 關鍵幀與丟包恢復
- 搶佔切換、解碼錯誤、丟包恢復需要 I-frame 時，優先 intra refresh（漸進刷新）避免單幀爆量塞爆 Wi-Fi；不支援 intra refresh 的編碼器才出完整 I-frame 並暫時降碼率一幀。
- Viewer 偵測解碼花屏持續 >500ms 才請求關鍵幀，避免請求風暴。

### 12.6 編碼器降級路徑
- 能力協商順序：HEVC 硬編 → H.264 硬編 → H.264 軟編（x264 veryfast，延遲預算放寬並在 UI 明示「軟體編碼，延遲較高」）。
- 硬編初始化失敗（驅動問題）自動降級並記錄原因，不直接報錯結束。

### 12.7 電源與待機
- Viewer 待機時阻止螢幕休眠（可設定，預設開）；投屏中一律阻止休眠。
- Publisher 筆電闔蓋/休眠：session 視為結束，Viewer 回待機；喚醒後不自動恢復投屏，需手動重新投。

### 12.8 錯誤訊息與相容策略
- 連線失敗分級提示：找不到裝置（檢查同一區網/網卡選擇）、防火牆疑似阻擋（附檢查指引）、版本不相容（提示更新）、編碼不支援（自動降級後仍失敗才提示）。
- 協議相容：proto 版本相同大版號可互通，小版號差異以能力協商降級；大版號不同明確提示更新，不嘗試硬連。

### 12.9 隱私提示
- Publisher 投屏中 UI 常駐顯示「正在投屏到 <設備名>」與停止按鈕；整螢幕投屏首次使用提示通知可能被看到，建議視窗投屏。

### 12.10 自適應碼率（ABR）
- 區網場景採簡單階梯式 ABR，不做 WebRTC 式精密擁塞控制（TWCC/GCC 屬網際網路場景，過度工程）。
- 固定高碼率起步（1080p60 約 15Mbps、1440p60 約 25Mbps、4K60 約 45Mbps）；Viewer 回報丟包率，丟包 >2% 降一階（45→30→20→12→8Mbps），穩定 10 秒升一階。編碼器即時改碼率不重建（NVENC/AMF/QuickSync 皆支援）。
- 碼率降到地板仍丟包：降解析度或 fps，優先保 fps（文字糊一點比卡頓好）。
- 有線區網預期全程最高階；ABR 主要應付 Wi-Fi 抖動。

### 12.11 GStreamer 使用邊界
- 自家協議核心（擷取→編碼→UDP→解碼→呈現）原生實作（DXGI + 硬編 + D3D11），不經 GStreamer：避免 runtime 體積（數百 MB）與 pipeline buffer 延遲。
- GStreamer 僅存在於 AirPlay adapter 的獨立 process 內（UxPlay 依賴），授權與體積一併隔離。
- 驗證期可用 GStreamer pipeline 快速驗證概念與延遲量測方法，P0 通過後換原生路徑。

### 12.12 AirPlay 2 範圍與純音訊模式
- AirPlay 支援範圍：UxPlay 的 AirPlay 2 Legacy Protocol，螢幕鏡像（含音訊）與純音訊皆可；iPhone/iPad/Mac 連線投屏無礙。
- 不支援 AirPlay 2 多房間音訊同步播放（需 shairport-sync + PTP，非本產品場景，明確排除）。
- 純音訊模式：iPhone 音樂 App 選 AirPlay 輸出至 Viewer，ALAC 無損串流；Viewer 待機畫面顯示封面與曲名 metadata。iOS 端約 2 秒緩衝為蘋果行為，聽音樂可接受；看影片需音畫同步時引導使用者改用鏡像模式。
- 純音訊 session 進 session manager 搶佔邏輯：投屏進來擠掉音樂，反之亦然。Viewer 待機三態：閒置 / 投屏中 / 純音訊播放中。

### 12.13 統一 PIN 存取控制
- Viewer 設定單一 4 位 PIN，自家協議與 AirPlay 共用同一組，設定改一次兩邊生效。
- 自家協議：Publisher 首次連線輸入 PIN 配對，交換共享密鑰後免輸；AirPlay：UxPlay 固定 PIN 模式（`-pin nnnn`）傳入同一組數字，iPhone 配對後建立信任免重輸。兩邊皆配對制，行為一致。
- 模式切換：固定 PIN（方便，預設）或隨機 PIN（每次連線 Viewer 待機畫面顯示新碼，防蹭投，會議室場景）；隨機模式自家協議同步顯示動態 PIN。
- PIN 可完全關閉（家用區網預設關，開啟後才要求配對）。
- 信任清單可檢視與撤銷（自家協議密鑰清單 + UxPlay `-reg` 註冊檔統一呈現）。

### 12.14 競品盤點（2026-12-18 查證）
- Viewer 端成熟方案：AirShow（AirPlay/Google Cast/Miracast/DLNA 多協議 receiver，Miracast 僅 Linux）、Mirlow（iPhone/Android 投 Windows，28ms，同步策略為本規格 §5.2 改造依據）、一票 UxPlay 封裝（AirPlay-Windows、Popyachsa、LiteMirror、OpenMirrorPhone）。
- Publisher 端：TailRemote（原生 host，控制導向）、Sunshine/Moonlight（控制導向）、Screego（瀏覽器分享，房間模型）。
- 本產品差異化：同應用雙角色（Publisher/Viewer 一體、mDNS 互發現）、自家極限協議與 AirPlay 共用搶佔 session、只投屏不控制的極限效能。零件皆有前例，產品形態無直接競品。

### 12.15 裝置命名與 AirPlay 開關（v1.3）
- 預設裝置名稱帶「ZapCast」字樣，例如「客廳電視 ZapCast」（Windows 為「電腦名稱 ZapCast」）。電視本身也有 AirPlay 時，iPhone 的 AirPlay 清單會同時出現兩台，名稱帶 ZapCast 才分得清；同名時 iOS 會自動加「(2)」，更難辨認。
- 電腦投屏不受影響：Publisher 只找 `_zapcast._tcp`，看不到電視內建的 AirPlay。
- Viewer 設定提供「接收 AirPlay」開關（預設開）。關掉後只收自家協議，不啟動 UxPlay、不廣播 AirPlay 服務；給本身已有 AirPlay 的電視或不想讓 iPhone 看到的場合。Windows alpha 即提供。

---

## 13. Android / Android TV（v1.3，2026-12-18 追加，下一期）

不在 Windows alpha 範圍內，等 Windows alpha 實機測過再開工。

### 13.1 共用與替換
- **直接共用（Rust 核心）**：自家協議訊息與相容判斷、UDP 分包與重組、Session Manager 與搶佔、ABR、時鐘同步、音訊跟隨視訊、PIN 配對與信任清單、網卡選擇邏輯。這些都在 `zapcast-core` / `zapcast-net`，不碰任何 Windows API。
- **按平台替換**：擷取、編解碼、音訊進出、呈現、UI、電源管理。
- **開發約束（現在就遵守）**：`zapcast-core`、`zapcast-net`、`zapcast-airplay` 保持平台中立；Windows API 只出現在擷取 / 編碼 / 呈現 / 平台層（`zapcast-media` 的 Windows 實作、`zapcast-app` 的 `power` 等）。Android 移植以新增平台實作為主，不改核心。

### 13.2 Android 平台層
| 層 | Android 做法 | 注意 |
|---|---|---|
| 擷取 | MediaProjection | 每次投屏系統都會跳授權框，無法繞過 |
| 編解碼 | MediaCodec（硬編 / 硬解） | 各家 SoC 硬編延遲差很大，需逐台實測；低延遲旗標支援不一 |
| 系統音訊 | AudioPlaybackCapture | Android 10 以上才有；App 可拒絕被錄（例如 Netflix），屬已知限制 |
| UI | Tauri 2（支援 Android）或沿用桌面版的 egui | TV 版需遙控器 D-pad / Leanback 導覽，介面另外調 |
| mDNS | Android NsdManager 或沿用 Rust mdns-sd | 需 Wi-Fi multicast lock |

### 13.3 範圍與順序
1. **Android TV Viewer 優先**：電視盒接上就是接收器，正好取代 Miracast。第一步只收自家協議。
2. **AirPlay 延後**：UxPlay 依賴 GStreamer，搬到 Android 成本高，先不做；Android TV 上的 AirPlay 另行評估。真的做到那步時，沿用 §12.15 的「接收 AirPlay」開關，電視內建 AirPlay 的機型預設關閉。
3. **手機 Publisher**：MediaProjection + MediaCodec 推流到 Windows / TV Viewer。
4. **驗收**：沿用 §10 的延遲與穩定度標準，另加遙控器能完成所有 Viewer 操作（待機、設定、PIN、信任清單）。

