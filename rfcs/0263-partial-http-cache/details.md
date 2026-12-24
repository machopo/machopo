# RFC 0263 的細節：HTTP cache 存檔案的一部分

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 原本的 machopo

開始之前的樣子，2026-12-23 讀 `main`（`384320eb`）和 `0260` branch（`9de5081a`）：

- **`Range` 完全繞過**：`request_headers.rs` 的 `header_flag` 看到 `Range` 就是 `Disable`，不讀也不存。`transaction.rs` 的 `keep` 看到 `206` 會把同一個 key 的 entry 丟掉。
- **只有整份**：`entry.rs` 的 `StoredResponse` 帶著整個 body（`Vec<Bytes>`）。`Recorder` 在 body 收完時才算數，中途取消就丟掉寫過的。
- **磁碟**：`sql_store.rs` 的 `blobs` 表每列是 `(res_id, start, blob)`，收到 512 KiB 寫一列，所以位置本來就有。`resources` 表的 `complete` 是 0 的列讀不到，下次啟動時刪掉。
- **讀**：`Op::Read` 把 head 和全部的 `blobs` 一次讀回來，`304` 更新時也整份複製一次。
- **大小**：一個 entry 最多是 cache 的 1/8 或 5 MiB。資料夾裡的 profile，Windows 的 cache 最多 320 MiB（一個 40 MiB），macOS、Linux 最多 1280 MiB（一個 160 MiB）。記憶體的是 50 MiB（一個 6.25 MiB）。
- **鎖**：`HttpCache::begin` 一個 key 只給一個 `Slot`，跟著 `Recorder` 到 body 結束。等的人沒有時限。
- **影音怎麼要**（`0260` branch 的 `download.rs`、`media_player.rs`）：
  - 第一個請求不帶 `Range`，之後的是 `bytes=<從哪裡>-`。
  - 前面有 2 MiB 就不再收。沒播過的馬上取消請求，播了再暫停的 15 秒後取消，正在播的讓連線開著。
  - 2 MiB 以下的一定只有一個請求，本來就進得了 HTTP cache。
  - 接下去的回應要是同一個檔案：總長度、`ETag`、`Last-Modified` 對得上，不然就是網路錯誤。

## 實測

### 同一個長檔案同時要兩次

2026-12-23，Windows 11，`main`（`384320eb`），記憶體的 cache。暫時的測試（沒有留下）：3 MiB、可以 cache、有 `ETag` 的檔案。第一個請求收到 header 之後不讀 body，像夠播了的播放器；再送第二個。

| | 結果 |
| --- | --- |
| 第二個在 5 秒內收到 header | 沒有 |
| 這段時間 server 收到幾次 | 1 |
| 取消第一個之後 | 第二個馬上收到（15 ms 內），server 收到第 2 次 |

所以只要第一個停著，第二個就一直等。body 的 pipe 是 512 KiB，比它小的檔案沒有人讀也收得完，不受影響。

第 1 段修好了：一樣的情形現在是測試（`cargo test -p net --test it a_large_file_being_loaded`），第一個停著時第二個收得到整份，也存得下來。

Chromium 遇過同一個問題（`http_cache_transaction.cc` 的註解，crbug.com/31014：同一個影片不能同時播兩個），因此讓帶 `Range` 的只等 25 ms。

### 短的音效帶 `bytes=0-`

2026-12-24，Windows 11，第 2 段做完之後。一個 32 KB 的音效載入 5 次，server 收到幾次（已決定的事項第 12 條的理由）。前兩欄用暫時的測試量，沒有留下；最後一欄現在由測試守著（`net` 的 `a_short_file_is_loaded_once_by_who_asks_for_all_of_it_by_a_range`、`browser` 的 `a_short_sound_is_loaded_once`）：

| | 不帶 `Range` | 帶 `bytes=0-`，cache 沒有改 | 帶 `bytes=0-`，cache 改了 |
| --- | --- | --- | --- |
| 5 個同時 | 1 | 5 | 1 |
| 一個接一個，強的 `ETag` | 1 | 1 | 1 |
| 一個接一個，弱的或沒有 `ETag` | 1 | 5 | 1 |

## 做法的比較

開始之前寫的。編號和 `README.md` 的「已決定的事項」一樣，七件都選了 A（第 7 件是放寬）。

### 1. 存什麼

| | A. 任意幾段 | B. 從頭的一段 | C. 範圍一樣才用 |
| --- | --- | --- | --- |
| 播到一半，下次再播 | 接下去 | 接下去 | 第一個請求一樣時才有用 |
| 拖到後面 | 存 | 不存 | 存，但下次拖的位置不同就用不到 |
| 從完整的 entry 切 | 做得到 | 做得到 | 不做 |
| 要寫的 | 算哪幾段有、接起來 | 只記到哪裡 | 幾乎沒有 |
| 誰這樣做 | Chromium | Firefox | WebKit |

B 省下的不多：確認檔案沒換、body 一半來自磁碟一半來自網路，這兩件最麻煩的事 B 一樣要做。Firefox 用 B 夠了，是因為影音另外有自己的快取。WebKit 用 C 夠了，是因為它不存影音。

### 2. 下載到一半的 `200`

Chromium 分兩種：`200` 收到一半標成 `truncated`，`206` 存成 sparse。`truncated` 的 entry 遇到帶 `Range` 的請求時不用（`UpdateFromStoredHeaders` 的註解：不知道對方是不是要做 sparse 的 entry）。

machopo 的 `blobs` 本來就記位置，兩種存起來一模一樣，分開反而要多寫。合起來還有一個好處：那時 `<audio>` 的第一個請求不帶 `Range`、之後的帶，正好是兩種混著來。

### 3. 怎麼確認檔案沒換

假設要整個檔案，有前面 10 MB、缺後面 20 MB：

| | A. 先問有的 | B. 直接要缺的 | C. 先給再說 |
| --- | --- | --- | --- |
| 第一個位元組之前 | 一次來回 | 一次來回 | 沒有 |
| 到缺的地方時 | 再一次來回 | 已經在等了 | 一次來回 |
| 播放器慢慢讀前 10 MB 時 | 沒有連線 | 一條連線停著 | 沒有連線 |
| 檔案換了 | 頁面看不出來 | 頁面看不出來 | 給了一半才發現，報錯 |

- 10 MB 的 MP3 播 10 分鐘。B 的連線早就被 server 斷開（Apache 和 nginx 預設都約 60 秒），到時候還是要再要一次。
- 一般下載讀得快，B 比較好；但是為了省一次來回要有兩套規則，先不做。
- A 在檔案剛好在中間換掉時仍然會報錯，三種都避免不了。
- Chromium 對 `truncated` 的先問一個位元組（`bytes=n-n` 加 `If-Range`），成本和 A 一樣。

### 4. 同時的請求

| | A. 只等 header | B. 25 ms 後繞過 | C. 跟著讀 | 原本 |
| --- | --- | --- | --- | --- |
| 兩個同時從頭播 | 各下載各的，都進同一個 entry | 第二個不經過 cache | 只下載一次 | 第二個卡住 |
| 第二個晚一分鐘開始 | 有的從 cache，缺的才下載 | 第一個的請求還開著時，全部重新下載 | 有的從 cache，之後一起等 | 第二個卡住 |
| 第一個停下來 | 沒影響 | 沒影響 | 要換人繼續收 | 第二個卡住 |
| 複雜度 | 中 | 低 | 高 | |

A 做得到，是因為每一段是資料庫裡獨立的一列，寫的時候帶著 entry 的號碼就好，不必鎖住整個 entry。號碼一直往上數，資料庫壞掉重來時也不從頭，所以不會寫到別人的 entry。

小的檔案維持等第一個收完：RFC 0113 第 3 條要的是 server 只收到一次。界線用 2 MiB，和播放器「一定一個請求就下載完」的界線相同。

### 5. 上限

一個 entry 最多留多少，換算成時間：

| | MP3（128 kbit/s） | 1080p（5 Mbit/s） |
| --- | --- | --- |
| Windows，1/8（40 MiB） | 44 分鐘 | 1 分鐘 |
| Windows，1/10（32 MiB） | 35 分鐘 | 54 秒 |
| macOS、Linux，1/8（160 MiB） | 2.9 小時 | 4.5 分鐘 |
| macOS、Linux，1/10（128 MiB） | 2.3 小時 | 3.6 分鐘 |

- 順著播時，「離現在寫的地方最遠的先丟」就是留最近聽過的那一段。
- Chromium 的 Simple Cache 和 SQL backend 都是 1/10，超過時把 entry 裡除了正在寫的以外全部丟掉，所以留下的在 0 和 1/10 之間來回。
- D（比上限大的不存）省下丟的程式和白寫的磁碟。但是 25 MiB 以上的 `<audio>`，播放器自己只留前後各 2 MiB（RFC 0260 第 20 條），往回拖要靠 HTTP cache；用 D 的話 Windows 上 40 MiB 以上的 podcast 就沒有幫助。

### 6. 記憶體的 backend

算「有哪幾段、缺哪一段」的程式兩種共用，記憶體的只多一個照位置排的表。它是自動化和測試的 profile 用的，WPT 也是。只做磁碟的話，兩種 profile 的行為不同，在測試裡看不到使用者會遇到的事。

### 7. 什麼時候做完

RFC 0260 第 17 條寫「在 `<video>` 開始之前做」。`<video>` 用的是和 `<audio>` 同一套下載，只看得到「比較常重新下載」的差別，不會因為沒有它就寫不下去。改到的檔案也不重疊，所以可以同時做。

## 先例：原始碼怎麼寫

2026-12-23 讀三家的 `main`：Chromium `25ecbea6`、Firefox `0b0e034a`、WebKit `bf5d4263`。

### Chromium

- `net/http/partial_data.cc` 的 `PartialData`：把一個請求拆成好幾個，`GetAvailableRange` 找下一段有的，沒有的去要。只收一個範圍的 `Range`，其他的不經過 cache。
- `UpdateFromStoredHeaders`：`206` 的 entry 要有強的驗證；`Vary` 有 `Range` 就放棄。`ResponseHeadersOK`：`206` 要正好是要的那一段，總長度要一樣，否則當成錯誤。
- `http_cache_transaction.cc`：
  - `ConditionalizeRequest`：有的那一段用 `If-None-Match`，沒有的用 `If-Range`。
  - `first_read_of_incomplete_sparse_entry`：要的沒有全部在 cache 時，新鮮也先問一次，「之後才發現就太晚了」（crbug.com/888742、902724）。
  - `ValidatePartialResponse`：檔案換了、還沒給任何東西時，丟掉 entry、照原本的請求重送；已經在讀時就只能結束。
  - 帶 `Range` 的請求等別人寫 25 ms，其他的等 20 秒，之後不經過 cache。
- `http_cache_writers.cc` 的 `ShouldTruncate`：下載中斷時，有長度、有強的驗證、沒有 `Content-Encoding`、沒有 `Accept-Ranges: none` 才留。
- 大小：`simple_entry_impl.cc` 的 `kMaxSparseDataSizeDivisor` 和 SQL backend 的 `kSqlBackendMaxSparseDataRatioDenominator` 都是 10。一般的 entry 是 1/8。
- SQL backend 的 `blobs` 有 `start`、`end`，寫到重疊的地方時切開舊的（`TrimOverlappingBlobs`）；`doomed` 的列留到沒有人用為止。
- 播放器（`resource_multi_buffer_data_provider.cc`）每個請求都帶 `Range: bytes=<從哪裡>-`，第一個也是。

### Firefox

- `nsHttpChannel.cpp` 的 `IsSubRangeRequest`：帶 `Range` 的只有 `bytes=0-` 進 HTTP cache。
- `IsResumable`、`SetupByteRangeRequest`：存的比 `Content-Length` 短時，用 `Range: bytes=<長度>-` 加 `If-Range` 接下去。弱的 `ETag`、有 `Content-Encoding`、`no-store` 的不接。
- `ProcessPartialContent`：`206` 的 header 來了之後，先停住網路，給完 cache 裡的再繼續。
- 別人正在寫時：接得下去的跟著讀，接不下去的等它寫完，導覽不等。
- 影音另外有 `dom/media/MediaCache.cpp`：8 MiB 以下在記憶體，更大的在一個暫存檔，全部合計 500 MiB（`media.cache_size`）。

### WebKit

- `NetworkCache.cpp` 的 `makeCacheKey`：`Range` 的字串直接放進 key，註解寫著只有一模一樣的範圍才用得到。
- `makeStoreDecision`：影音的請求一律不存（`NoDueToStreamingMedia`），理由是很快就把 cache 塞滿、又很少再用。
- 這是 Network process 的 cache。macOS 上影音由系統的播放器自己下載，那一邊沒有讀。

## WPT

`fetch/http-cache/partial.any.js` 的九個子測試，原本都不過：

| 子測試 | Chrome 158 | 結果 |
| --- | --- | --- |
| 從完整的 entry 切一段（四個） | 過三個 | 四個都過 |
| 從一段切更小的（三個）、同一段再用一次 | 不過 | 不過：server 說給 `bytes 4-9/10`（六個位元組），body 只有五個；也沒有 `ETag` |
| 存了一段，再要整個檔案 | 不過 | 不過：沒有 `ETag`，不能接 |

## 參考資料

- RFC 9110 第 14 節（Range Requests）和 13.1.5（`If-Range`）、RFC 9111 第 3.3、3.4 節（存不完整的回應、合併）。
- `net/http/partial_data.cc`、`net/http/http_cache_transaction.cc`、`net/http/http_cache_writers.cc`、`net/disk_cache/sql/`（Chromium）。
- `netwerk/protocol/http/nsHttpChannel.cpp`、`dom/media/MediaCache.cpp`（Firefox）。
- `Source/WebKit/NetworkProcess/cache/NetworkCache.cpp`（WebKit）。
