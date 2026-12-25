# ZapCast Android / Android TV

原生 Android 應用，協議與桌面版 `zapcast-core` / `zapcast-net` 對齊，可與 Windows、macOS、Linux 上的 ZapCast **雙向互通**。

- **手機／平板**：投影端。用 `MediaProjection` 擷取螢幕、`MediaCodec` 硬編 H.264 / HEVC，並可用 `AudioPlaybackCapture` 分享系統聲音。
- **Android TV / Google TV**：偵測 `FEATURE_LEANBACK` 後進入接收端。待機畫面顯示裝置名稱、本機 IP、PIN 與設定；投影中按返回鍵結束、按 OK 鍵顯示解析度、流量、掉包與解碼延遲；投影來源是手機時，左右鍵旋轉、上下鍵開關自動去黑邊（Amlogic 晶片預設關閉，因為要讀回畫面）；`MediaCodec` 硬解到 `SurfaceView`，`AudioTrack` 播放 Opus。
- **不裝 App 也能投**：待機畫面的 QR 碼讓手機或電腦用瀏覽器投過來（需要先編原生程式庫，見下）。
- 手機也可以切到「接收」。找不到 mDNS 時可手動輸入 IP（跨子網 / ZeroTier）。

本目錄是獨立 Gradle 專案；只有瀏覽器投影用到根目錄 Cargo workspace 的 `crates/zapcast-android`。

## 協議對齊

| 項目 | 實作 |
|---|---|
| mDNS | `_zapcast._tcp.`，TXT：`name` `id` `proto` `caps` `state` `pin` `airplay` `busy_by` |
| Signaling | TCP 一行一則 JSON，預設埠 `47800` |
| 握手 | `hello` / `welcome` / `pair` / `start` / `start-ok` / `encryption-ready` |
| PIN | HMAC-SHA256，`zapcast-pair-v1`，配對後 signaling 帶 MAC |
| 媒體 | UDP 32-byte 大端 header，`magic=0x5A43` |
| `enc-v1` | X25519 + HKDF-SHA256（`zapcast-media-v1`）+ ChaCha20-Poly1305 |
| 搶佔 | 新投影擠掉舊的，舊端收到 `preempted` |
| 心跳 | `ping` / `pong`，約 5 秒沒消息視為斷線 |

共用協議在 `:protocol`（純 JVM），可用單元測試對 Rust 黃金向量比對位元組。

## 用 Android Studio 建置

1. 安裝 Android Studio Ladybug 或更新版本，SDK 35、Build-Tools 35。
2. 開啟 `apps/android/`。
3. 選 `app` 設定，執行到手機或 Android TV 模擬器／實機。

手機安裝後預設是投影端；電視會自動進接收端。

## 用命令列建置 APK

需要 JDK 17+ 與 Android SDK（`ANDROID_HOME` 或 `local.properties` 的 `sdk.dir`）。

```bash
cd apps/android
./gradlew test                 # 協議層單元測試（不需實機）
./gradlew :app:assembleDebug   # 產生 app/build/outputs/apk/debug/app-debug.apk
```

瀏覽器投影沿用桌面版的 Rust 程式（`crates/zapcast-android`）。要有這個功能，組 APK 之前先編一次；沒編的 APK 只是少了 QR 碼：

```bash
rustup target add armv7-linux-androideabi aarch64-linux-android x86_64-linux-android i686-linux-android
ANDROID_NDK_HOME=<NDK 路徑> ./build-native.sh   # 產生 app/src/main/jniLibs/*/libzapcast_android.so
```

安裝：

```bash
# 手機
adb install -r app/build/outputs/apk/debug/app-debug.apk

# Android TV / Google TV（同一支 APK，Leanback launcher 會出現圖示）
adb connect <電視IP>:5555
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

電視請先打開「開發人員選項 → USB / 網路偵錯」。

## 使用

1. 電腦開 ZapCast 並切到「接收」，或打開 Android TV 上的 ZapCast。
2. 手機開 ZapCast，清單會出現接收端；選一台，允許擷取螢幕。
3. 若接收端開了 PIN，輸入手機／電視畫面上的 4 位數。
4. 電腦投影到 Android TV：電腦選清單裡的電視名稱即可。

第一次投影時系統會跳出螢幕擷取授權，這是 Android 規定，無法略過。Android 10 以上才能擷取系統聲音；部分 App（例如部分串流服務）會禁止被錄。

## 權限

- `INTERNET`、Wi-Fi multicast：區網發現與傳輸
- `FOREGROUND_SERVICE_MEDIA_PROJECTION`：Android 10–15 投影前景服務
- `RECORD_AUDIO`：系統聲音擷取
- `WAKE_LOCK` / 接收畫面 `FLAG_KEEP_SCREEN_ON`：接收時避免休眠

## 測試說明

`:protocol:test` 會驗證：

- UDP header / 分包與 Rust 位元組完全一致
- PIN HMAC、signaling JSON（含 serde 欄位順序）
- `enc-v1` ChaCha20-Poly1305 封包
- 本機 loopback 握手 + 加密視訊

完整 APK 建置需要 Android SDK。沒有 SDK 時至少跑：

```bash
cd apps/android && ./gradlew :protocol:test
```
