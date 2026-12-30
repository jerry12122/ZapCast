# Android TV 實機測試交接

給能連到電視、負責實機測試的人或 agent。先看完「現況」和「先做這一輪」，其他當參考。

狀態：2026-12-25，分支 `feature/ux-polish`（PR #51 → `develop`），測試版 `tv-5`。

## 現況

| 問題 | 狀態 |
|---|---|
| 電腦投到電視，約 10 秒後畫面凍住、聲音繼續（`wait fence timeout`） | 已修，實機確認過（tv-4） |
| 電腦投影一卡一卡 | 電腦端已修（擷取沒有真正限制幀率，170 Hz 螢幕每秒送約 165 張）。**實機還沒確認** |
| 手機或瀏覽器投影約 1 秒就斷 | tv-5 避開了最可能的原因。**原因沒有證實，實機還沒確認** |

### 「1 秒就斷」目前知道什麼

- 推測是「自動去黑邊」造成的：它每 250 ms 用 `PixelCopy` 把 `SurfaceView` 的影片畫面讀回來分析，Amlogic 的驅動可能因此讓 App 當掉。
- 支持的理由只有間接的：它只在手機或瀏覽器投影時跑，電腦投影不跑；啟動時間也吻合。**沒有實機的 log 或 tombstone 佐證。**
- 在 Android 12 TV 模擬器（x86、軟體解碼）重現不了，投影完全正常。
- 已排除：解碼器開不起來。那只會在畫面上顯示「這台裝置播不了…」，不會結束投影。
- 還沒排除：32 位元 ARM 才有的問題。`libzapcast_android.so` 的 ARM 版只編過、檢查過符號，沒有在 ARM 裝置上驗證過。

## 測試環境

- 電視：TCL P6K，Amlogic，Android 12（API 31），32 位元 `armeabi-v7a`，約 1.9 GB 記憶體，60 Hz，4K 面板、介面 1920×1080。
- 套件名稱 `com.zapcast.android`，畫面 `com.zapcast.android/.MainActivity`。
- 連接埠：原生協定 TCP 47800（影音走 UDP）、瀏覽器 HTTP 47811 與 HTTPS 47812。
- 電腦端請用包含這個分支修改的版本（`debug7` 或自己編），舊版會重現一卡一卡的問題。

已編好的檔案（不在 git 裡，向使用者拿）：

| 檔案 | SHA-256 |
|---|---|
| `ZapCast-0.2.0-android-tv-5.apk` | `42e9cc3a776855874738dddea0a74c5063eebf2cef4187f6ac354644ce96b23e` |
| `ZapCast-0.2.0-debug7-windows-x64.zip` | `c268905c7b7fa00aa37639cbbc126bc471648ac3526dbac75470b6c195cd51fd` |

版本號一直是 0.2.0，分不出測試版，請以雜湊為準。

### 安裝

```bash
adb connect <電視IP>:5555
adb install -r ZapCast-0.2.0-android-tv-5.apk
```

- 測試版用編譯那台電腦的 debug 金鑰簽名。**在別台電腦編的 APK 會出現 `INSTALL_FAILED_UPDATE_INCOMPATIBLE`**，要先解除安裝；設定、配對紀錄和 HTTPS 憑證都會消失，先問過使用者。
- 自己編的步驟見 [apps/android/README.md](../apps/android/README.md)。一定要先跑 `build-native.sh`，否則沒有 QR 碼。這台電視只需要 armeabi-v7a：

```bash
rustup target add armv7-linux-androideabi
cd apps/android
TARGETS="armv7-linux-androideabi:armeabi-v7a" ANDROID_NDK_HOME=<NDK 路徑> ./build-native.sh
./gradlew :protocol:test :app:lintRelease :app:assembleDebug
```

## 先做這一輪

目標是分辨「1 秒就斷」的原因。每一步之前先清 log，並記下開始時間。

```bash
adb logcat -G 16M
adb logcat -c
adb shell pidof com.zapcast.android        # 記下來，之後比對有沒有變
```

**A. 去黑邊關閉，手機瀏覽器投影，至少 5 分鐘**

1. 手機掃待機畫面的 QR 碼投影。多數手機瀏覽器只能投鏡頭，投螢幕要用電腦的瀏覽器。
2. **確認左上角的提示寫「自動去黑邊（關）」**。Amlogic 預設關閉，但 tv-4 按過上／下鍵的話，舊的設定會留著。寫「開」就按一次上鍵。提示約 5 秒後消失，按上／下／左／右鍵會再出現，但也會改變設定。
3. 同樣的條件，用 Android 手機的 ZapCast App 再投一次。

**B. A 穩定之後，按上鍵打開去黑邊，再觀察 1 分鐘**

結果怎麼判斷：

| A | B | 結論 |
|---|---|---|
| 穩定 | App 當掉 | 推測成立。收 tombstone，功能在 Amlogic 上維持關閉 |
| 穩定 | 穩定 | 原因不是 `PixelCopy`，或只在特定條件發生。收 log，並改用原本出問題的手機和內容再試 |
| 還是斷，pid 變了 | — | App 當掉，但推測不成立。看 tombstone 是哪個程式庫 |
| 還是斷，pid 沒變 | — | 沒有當掉，是投影被結束。看下面的「結束原因」 |

App 在去黑邊開始後約 5 秒內當掉，下次打開會自動把它關掉，並記一行 `the app went down while reading the picture back`。5 秒之後才當掉的不會自動關。

不要用 `pm clear` 重設，配對紀錄會一起消失。

### 收集資料

```bash
adb logcat -d -s ZapCast:* AndroidRuntime:E DEBUG:F libc:F
adb shell dumpsys activity exit-info com.zapcast.android     # 每次結束的原因
adb shell dumpsys dropbox --print data_app_native_crash      # 原生當機的 tombstone
adb logcat -d > full.log                                     # 需要看解碼器和驅動時
```

log 裡有裝置名稱和區網 IP。不要貼到公開的地方，也不要提交到 git。

## Log 對照

標籤都是 `ZapCast`。

| 內容 | 意思 |
|---|---|
| `decoder OMX.amlogic… for 1080x2400 h264, low latency false` | 解碼器開好了。Amlogic 應該是 `low latency false` |
| `low-latency decoder refused, trying a plain one` | 不支援低延遲設定，已改用一般設定 |
| `decoder … stalled: …` | 1.5 秒沒有輸出，會重開解碼器並要求關鍵畫面 |
| `decoder stopped working` | 解碼器丟出例外，會重開 |
| `no decoder for …` | 解碼器開不起來，畫面上會顯示說明 |
| `browser cast from X ended: 原因` | 瀏覽器投影結束。`the browser left` 是對方離開或連線中斷 |
| `web ingest ended: …` | 同上，WebRTC 那層的原因 |
| `browser cast failed` | 處理瀏覽器投影時出錯，後面有堆疊 |
| `browser cast sends {…}` | 瀏覽器每 5 秒回報的解析度、流量、受限原因 |
| `X stopped casting` | ZapCast App 主動停止投影 |
| `lost X: 原因` | 和 ZapCast App 的連線斷了，或超過 5 秒沒有消息 |
| `earlier exit: …` | 啟動時列出 App 最近 3 次結束的原因。`CRASH_NATIVE` 是原生當機 |

投影中按 OK 鍵會顯示即時數字，最後一行是：`解碼器  解碼毫秒  送入/解出/顯示`。

- 送入一直增加、解出不動：解碼器卡住。
- 解出增加、顯示不動：卡在顯示這一段。
- 三個都不動：沒有收到資料。
- 後面有 `safe`：沒有用低延遲設定，在 Amlogic 上是正常的。

## 後續要測的

- [ ] 170 Hz 電腦投影：log 裡的 `QIB` 應該約 60（之前是 163～166），畫面是否順暢
- [ ] 電腦投影 15 分鐘：不凍住、聲音不越來越落後
- [ ] 手機轉向、電視左右鍵旋轉
- [ ] 返回鍵結束投影，手機端會顯示已結束
- [ ] 投影中由另一台接手：電腦、手機 App、瀏覽器互相切換
- [ ] 手機關掉 Wi‑Fi：電視約 30 秒後回到待機畫面（目前就是這麼久，不算錯）
- [ ] 直向手機畫面，例如 1080×2400，解碼器是否接受

自動操作可以用 `adb shell input keyevent`：`KEYCODE_DPAD_UP`、`KEYCODE_DPAD_CENTER`（OK）、`KEYCODE_BACK`。

`adb exec-out screencap` 可能拍不到影片那一層而是一片黑，不能當成沒有畫面的證據。`screenrecord` 會佔用編碼器，量順暢度時不要開。

## 已知的坑

改解碼器之前先看這裡：

- **不要在 Amlogic 上打開低延遲設定**（`KEY_LOW_LATENCY` 和各家 vendor 設定），會重現 `wait fence timeout`。
- **HEVC 的參考畫面只能有 1 張**，電腦端 NVENC 已設 `dpb_size=1`。Moonlight 也記載 Amlogic 在多張時會卡死。
- **不要用影片的時間戳安排顯示時間**：那是發送端的時鐘，有些電視會一直等。
- **不要在輸入緩衝區滿時丟畫面**：之後的畫面都會壞掉，直到下一個關鍵畫面。
- **不要在 UI 執行緒等解碼器停止**：卡住的解碼器可能永遠停不下來。
- 模擬器只有軟體解碼器，測不出晶片的問題。

遇到新的解碼或擷取問題，先查 Moonlight（`MediaCodecHelper.java`、`MediaCodecDecoderRenderer.java`）和 Sunshine（`display_base.cpp`）。兩者是 GPL-3.0，本專案是 MIT／Apache-2.0：**只能參考做法，不能抄程式碼**。

還沒做、可以考慮的：

- 把電視切到符合來源的更新率（`Surface.setFrameRate` 或選擇顯示模式）。限幀後還是不順再做。
- 關鍵畫面目前每秒最多要求一次，掉包多時恢復會慢。

## 程式位置

都在 `apps/android/` 底下，除非另外註明。

| 檔案 | 負責 |
|---|---|
| `app/…/media/VideoDecoder.kt` | `MediaCodec` 設定、卡住判定、顯示 |
| `app/…/media/Playback.kt` | 解碼器和 Surface 的生命週期 |
| `app/…/media/AudioPlayer.kt` | 聲音，落後超過 0.2 秒會跳過 |
| `app/…/receiver/WebReceiver.kt` | 瀏覽器投影的流程 |
| `app/…/receiver/ReceiveForegroundService.kt` | 接收服務、Wi‑Fi 鎖 |
| `app/…/MainActivity.kt` | 畫面、遙控器按鍵、去黑邊的 `PixelCopy`（`CastPicture`） |
| `protocol/…/BlackBars.kt` | 黑邊判斷，純計算 |
| `protocol/…/Handshake.kt` | 原生協定、接手規則 |
| `crates/zapcast-android/`（根目錄） | JNI，包裝 `zapcast-web` |
| `crates/zapcast-media/src/capture/windows.rs`（根目錄） | 電腦端限幀（`Pace`） |

## 回報格式

1. APK 的 SHA-256、投影來源（機型、App 或瀏覽器）、去黑邊開或關。
2. 斷線的時間點，以及當時是整個 App 關掉，還是回到待機畫面。
3. 前後的 pid、`ZapCast` log、有的話附 tombstone。
4. 分清楚哪些是看到的、哪些是推測的。

更新這份文件的「現況」，並勾掉測過的項目。
