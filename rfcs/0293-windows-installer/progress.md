# RFC 0293 的進度：Windows 的安裝程式

<!-- 設計理由寫在 README.md，查證寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2027-01-02
完成日期：2027-01-02（Windows 11；還沒看到的見「沒有驗證的」）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 在開發機上裝得起來：`installer.iss`、做安裝程式、安裝程式的 `smoke`；試 sandbox 和 Restart Manager | ✅ | 2027-01-02 |
| 2. 每天發佈：workflow、Release 的說明、下載頁 | ✅ | 2027-01-02 |
| 3. 不再發 zip（已決定的事項第 5 條） | ✅ | 2027-01-02 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 安裝 | 點兩下、按「安裝」就裝好，從開始功能表打得開 | 使用者在這台電腦上裝過兩次：自己做的，和從下載頁下載的 |
| | 安靜地裝：檔案一樣、有捷徑、登記了移除，跑得起來 | `python3 scripts/dist.py smoke <setup.exe>` |
| | 新的一版蓋過舊的，舊版才有的授權檔不見，個人資料沒動 | 同上 |
| | machopo 開著時安靜地裝和移除都失敗，不動到它 | 同上 |
| 移除 | 只剩個人資料 | 同上 |
| 發佈 | 每天自動做、自動試裝，裝不起來的那天不發佈 | `nightly-release.yml` 的「Build and pack」和「Try it」；publish 等的檔案清單由 `python3 scripts/dist_test.py` 看 |
| | 從下載頁下載、裝起來 | 使用者從 https://machopo.org/download/ 裝過一次，回報正常 |

## 做過的檢查

都是 2027-01-02，Windows 11，Radeon RX 7900 XTX。沒有改 Rust，所以沒有跑 `cargo test`、clippy 和 `cargo fmt`。

### 測試

| 跑了什麼 | 結果 |
| --- | --- |
| `scripts/dist_test.py` | 51 個，全過 |
| `dist.py package` | 約 14 分鐘，安裝程式 45,588,954 bytes，裝的 13 個檔案和之前 zip 裡的同名、不多不少。做安裝程式的那一步另外量過，23 秒 |
| `dist.py smoke <setup.exe>` | 五個步驟都過，跑完資料夾、捷徑和登記都不在。在終端機分頁裡跑，因為開發用的 app 自己的 process 寫的登記只有它自己看得到 |
| `sanity.py` 的八項 | 全過 |
| publish 看檔案齊不齊的那一段，在本機用假的檔案 | 齊全時過，少了安裝程式就停 |
| 下載頁（`machopo.org`，只有英文） | `npm run build` 過，看過截圖；上線之後下載連結都打得開 |

### 在 CI 上

兩次試做（不發佈、不簽章）和一次真的發佈：

| | 結果 |
| --- | --- |
| 有 zip 的（run 53257882735，commit `7092000c`） | 三個平台都成功。做安裝程式 31 秒，試裝 11 秒，整個 Windows 的 job 多 42 秒 |
| 第一個有安裝程式的 Release（`d7acf7b9`） | 安裝程式 45,579,402 bytes，publish 那個 job 也過了 |
| 不再發 zip 的（run 53285570273，commit `0269b5d4`） | Windows 和 Linux 成功：安裝程式 45,588,251 bytes，試裝 15 秒，五個步驟都過。macOS 的 job 一步都沒有跑：GitHub 15 分鐘內沒有空的機器，就取消了。它的步驟這次沒有改，所以不等它 |

### 手動

- **畫面**：用腳本按按鈕並截圖，五種語言的安裝頁、「還開著」、移除完的說明都看過；開著時安裝和移除都停下來、什麼都沒動，關掉之後再按一次就接下去。完成頁的「啟動」沒有按，它會用平常的個人資料。
- **使用者**：照清單試過自己做的那一份（按「安裝」、從開始功能表打開、開著時再裝、移除），再從下載頁下載裝了一次，兩次都回報正常。
- **sandbox**：從安裝的位置開視窗，看每個 process 的 token：GPU process 和 renderer 都在 AppContainer 裡，integrity 是 untrusted（0x0），Browser 是 medium。

### Mutation test

- `dist.py` 和 workflow 的 27 個，全抓到。
- `.iss` 另外弄壞五種，做成真的安裝程式跑 `dist.py smoke`，都抓到：開著照裝、開著照移除、不刪舊的授權檔、少一個檔案、沒有捷徑。句子和畫面上的按鈕 `smoke` 看不到（`docs/test-gaps.md`）。

### 為什麼不用 Restart Manager

網頁每 0.1 秒把數字寫進 cookie、localStorage 和 IndexedDB，讓它關，重開後看剩下多少。

- `CloseApplications=yes`：machopo 0.15 秒內以 0 結束，三種資料都是最後一個數字；但是它把沒有視窗的 renderer 和 GPU process 算成關不掉，安裝取消，回傳 5。
- `force`：四次都裝成功，三種 process 都以 0 結束，資料都完整。
- 但是第二次用畫面裝時，「清查與相容性評估服務」也在讀剛換上的 `machopo.exe`，`RmGetList` 說沒有權限，Inno Setup 就跳過那一頁直接裝，刪了 `licenses/` 才停在「存取被拒」。因此改成自己檢查、請人關掉。
- **關掉之後檔案多久才打得開**：剛裝好、跑 1 到 3 秒再關，連續看 4 秒，看到結果的五次裡有一次在 0.45 秒時打不開一下（不到 0.05 秒），所以連續一秒都打不開才算開著。

### 沒有驗證的

- **第一個沒有 zip 的 Release**：下一次每天的發佈（2027-01-03）才有。publish 那一段只在本機用假的檔案跑過。
- **ARM64 的 Windows 11**：准它裝，沒有這種電腦可以試。
