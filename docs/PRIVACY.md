# 隱私權政策 / Privacy policy

最後更新：2026-12-18

## 簡短版

ZapCast 只在你的區網裡運作，沒有帳號、沒有雲端、沒有統計或分析。它只會把你的畫面和聲音傳給**你自己選的**那台裝置。

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

## ZapCast 會在區網上傳什麼

| 什麼 | 傳給誰 | 什麼時候 |
|---|---|---|
| 裝置名稱、IP、連接埠、支援的協議、目前是否忙碌 | 同一個區網上的所有裝置（mDNS 廣播 `_zapcast._tcp`） | 開著「接收」時 |
| 畫面、系統聲音 | 你按「投影」時選的那台接收端 | 投影中 |
| 裝置名稱、PIN 驗證資料 | 你要投影的那台接收端 | 連線時 |
| 裝置名稱（AirPlay 用） | 區網上的 Apple 裝置（Bonjour） | 設定裡開啟「接收 AirPlay」時，由 UxPlay 廣播 |

- 這些資料都不會離開你的區網，也不會送到 ZapCast 開發者或任何第三方伺服器。
- 投影是點對點直連，沒有中繼伺服器。

## 存在你電腦上的資料

- 設定檔與信任裝置清單（配對過的電腦），存在你的使用者設定資料夾。解除安裝時可以一併刪除，見 README 的「解除安裝」。
- ZapCast 不會錄下或保存你投出去或收到的畫面。

## 第三方元件

- **UxPlay**（選用，GPL-3.0）：你自己安裝；開啟「接收 AirPlay」時由 ZapCast 啟動。它只在區網內接收 Apple 裝置的 AirPlay，隱私說明見 UxPlay 專案頁。
- **FFmpeg**：只在本機編解碼，不連網（我們的精簡版編譯時關掉了網路功能）。

## 之後如果有變動

[自動更新規劃](plan/auto-update.md)如果實作，ZapCast 會連到 GitHub 檢查新版本。那時會：

- 先更新這份政策，並在安裝程式裡顯示；
- 在設定裡提供關閉選項；
- 只送出檢查更新必要的資訊（不含任何識別資料）。

## 聯絡

隱私相關問題請在 GitHub 開 issue。
