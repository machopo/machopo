# RFC 0274 的進度：H.264 和 AAC 用系統的解碼器

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-27

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a macOS 的 AAC：`media_platform`，接進 `media` 和 renderer 的 sandbox | ✅ | 2026-12-27 |
| 1b macOS 的 H.264：小影片也交給 VideoToolbox，硬體不行時用它的軟體解碼器 | | |
| 1c `canPlayType()` 照 GPU process 說的回答 | | |
| 1d macOS 的 `grempreg` 拿掉 H.264 和 AAC | | |
| 2 Windows | | |
| 3 Linux | | |
| 4 收尾 | | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| macOS 的 AAC | LC、HE-AAC 兩版和 FFmpeg 解出來的一樣（LC 裡只說是雜音的部分除外） | `cargo test -p media_platform`，`decode.rs` |
| | 3 到 8 個聲道，每個在對的位置 | 同上，`channels.rs` |
| | 檔案沒說自己是 HE-AAC 時看得出來，5.1 的也是 | 同上，`a_packet_shows_what_it_is` |
| | 改壞的封包：是錯誤，或一樣長、都是有限的數的聲音；之後照樣解 | 同上，`bad_data.rs` |
| | 解碼器只寫它該寫的那麼多 | 同上，`nothing_is_written_but_what_was_said` |
| | MP4、`.aac` 裡的 AAC 播得了，拖曳、開頭和結尾要丟掉的都和以前一樣 | `cargo test -p media` |
| | 在 renderer 的 sandbox 裡解得了，sandbox 的設定沒有改 | `cargo test -p shell --test it a_sound_is_decoded_in_the_sandbox` |

## 做過的檢查

### 1a：macOS 的 AAC

2026-12-27，macOS 26、M4。

**測試**（最後的程式）

| 跑了什麼 | 結果 |
| --- | --- |
| `cargo test -p media_platform` | 單元 6 個、整合 13 個，都過 |
| `cargo test -p media` | 單元 240 個（新的 4 個）、整合 414 個，都過 |
| `cargo test -p shell --test it renderer_sandbox` | 15 個（新的 1 個），都過 |
| `python3 scripts/test.py players` | 21 種都過，裡面的聲音多半是 AAC |
| `media` 和 `media_platform` 給其他平台編的部分：把 `macos` 的條件暫時換掉，跑 clippy 和 AAC 的測試 | 都過。沒有在 Linux 和 Windows 上跑 |
| `cargo clippy`（三個 crate，連測試）、`cargo fmt --check`、`sanity.py` 的七項 | 都過 |

`cargo test --workspace` 等第 1 段做完再跑。

**mutation test**：56 條，加上一條編不過的（空間說小了，編譯時就擋下）。

| 在哪裡 | 幾條 | 沒抓到的 |
| --- | --- | --- |
| `media_platform`：呼叫解碼器、聲道的順序、從封包看出 HE-AAC | 39 | 第一次 6 條沒抓到。補了樣本 `starts.packets`（聲音突然開始）和一個測試；兩條是多餘的檢查，拿掉；兩條是等價的（`docs/test-gaps.md` 的「等價、不用處理的 mutation」） |
| `media`：設定怎麼變成解碼器要的、一包裡播哪一段 | 16 | 第一次 7 條沒抓到，補了 4 個測試之後都抓到 |
| `shell`：進 sandbox 之前載入 | 1 | 抓到：`a_sound_is_decoded_in_the_sandbox` |

**找到的問題**

- **系統的 `AudioFileStream` 在 sandbox 裡用不了**：原本用它看封包是不是 HE-AAC，原型裡可以，真的 renderer 裡它要連的服務被擋下，HE-AAC 就播不了。是 `a_sound_is_decoded_in_the_sandbox` 抓到的，改成自己看封包（`details.md` 的「從封包看出是不是 HE-AAC」）。
- **同樣的封包解兩次，不一定每個 bit 相同**：最後一位的捨入跟著呼叫時堆疊的位置變，最多約 0.0000003。`media` 原本要求兩次一模一樣的測試，AAC 的改成差 0.00001 以內。
- **系統的解碼器不看要幾個 frame**，照那一種的長度寫。`soundness.md` 的 A6 原本寫成照要求的，是 mutation test 看出來的；空間本來就給到最大，沒有寫出去。

**手動確認**

- 進 sandbox 之後解 HE-AACv2 的 renderer，連到的系統服務和沒有解碼的一樣：`com.apple.logd` 和 `com.apple.system.notification_center`，都是 `sandbox_init` 自己連的（在 `renderer-sandbox-probe` 裡攔下 `xpc` 和 `bootstrap` 的呼叫看的）。

**沒有試的**

- macOS 26 以外的版本，和 Intel 的 Mac。
- 在視窗裡用耳朵聽。
