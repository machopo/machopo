# RFC 0174 的進度：DOM 這一側剩下的小項

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. 文件留著解析好的 URL | 完成（留） | 2026-12-08 |
| 1b. origin 是建文件時定下來的物件 | 未開始 | |
| 2. collection 的走訪 | 未開始 | |
| 3. `querySelector` 每個元素的成本 | 未開始 | |
| 4. `input.value` 的 getter | 未開始 | |
| 5. 字串和屬性的表示法 | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 每段的行為不變 | 改到的 crate 的測試、相關目錄的 WPT |
| 1b 的同源判斷不變 | 改之前寫好的表格式測試，改完同一份通過；不同的逐一列出 |
| 每段少做了工 | 受影響的 suite 上和上一版輪流取樣三輪，那個 API 底下的 cycle |
| 1a：解析好的 URL 跟著文件的 URL | `cargo test -p dom --test it a_documents_parsed_url_follows_its_url` |
| origin 來自哪份文件（frame 的 owner、明確的來源、sandbox） | `cargo test -p dom --test it a_document_has_its_origin_from_its_frames_owner_or_its_source` |

## 做過的檢查

### 排程前（2026-12-08，Linux x86-64）

- 重新取樣和照 API 歸戶、各項的拆解：`details.md` 的「取樣（2026-12-08）」和「各項的拆解」。
- 新 wrapper 的 realm 規則的上限：`details.md` 的「上限的實驗（2026-12-08，丟掉不留）」；不換。

### 1a（2026-12-08，Linux x86-64）

做了什麼：文件資料的 URL 改成字串加解析好的 `url::Url`（`DocumentUrl`），`Cx::set_document_url` 是唯一寫入的地方、在那裡解析一次。`Cx::with_parsed_document_url`（借用）和 `parsed_document_url`（複製）；改成讀它的：`origin_document` 的 scheme 判斷、`document_origin`、base URL 的三處（`fallback_base_url`、`keep_about_base_url`、`copy_about_base_url`、`with_document_base_url` 的 `about:` 路）、`dom_api` 的 `history::document_url`、`location` 的 getter（`with_url` 借用，不複製）、cookie、fragment 導覽、style sheet 的 URL context、document loader 的兩處，renderer 第一次 style update 的 URL context。

新的測試：

- `dom` 的 `a_documents_parsed_url_follows_its_url`：沒有 URL 時沒有；設了之後各部分、origin、base URL 是它的；再設一次跟著換；解析不了的沒有、字串照留；字串是設定時的樣子、不是解析後的。
- `dom` 的 `a_document_has_its_origin_from_its_frames_owner_or_its_source`：`origin_document` 的每條路（自己、`about:`／`javascript:` 經過 frame 的 owner 一路往上、自己的 URL、明確設的來源和來源的來源、sandbox 成 opaque 之後是自己、原本經過它的跟著變）。原本 `dom` 沒有 origin 的測試。

mutation test（`mutants.toml`，8 條，全部抓到）：

| 弄壞了什麼 | 哪個測試失敗 |
| --- | --- |
| 設定時不解析 | `a_documents_parsed_url_follows_its_url` |
| 再設一次時留著第一次解析的 | 同上 |
| `location` 不管文件的 URL 都讀 `about:blank` | `dom_js` 的 `location` 各測試 |
| `about:`／`javascript:` 的文件不經過 frame 的 owner | `a_document_has_its_origin_from_its_frames_owner_or_its_source` |
| `javascript:` 的文件不經過 frame 的 owner | 同上 |
| `document_origin` 一律沒有 | `a_documents_parsed_url_follows_its_url` |
| srcdoc 的文件在 iframe 放開它時不留 base URL | `dom`、`dom_api`、`dom_js` 的測試 |
| `about:blank` 的文件不拿 about base URL | 同上 |

第四條第一次沒抓到：`dom_api` 和 `dom_js` 的測試全部通過，表示建文件的地方幾乎都明確設了來源（`set_origin_source`），經過 frame 的 owner 的後備路沒有測試走到。補了上面第二個測試之後抓到。哪些實際的路徑靠這條後備路，1b 開始時查。

量測：`bench.py speedometer --sample --against HEAD --suites NewsSite-Next,TodoMVC-jQuery,TodoMVC-Angular-Complex-DOM --iterations 10`，`HEAD` 是 `fcf1648e`，兩個版本輪流各三輪（樣本，一百萬個 cycle 一個）：

| 三個 suite 合計 | 改之前 | 改之後 | 中位數 |
| --- | --- | --- | ---: |
| `same_origin_domain` 底下的 cycle | 137、155、117 | 4、7、10 | 137 → 7 |
| `origin_document` 底下的 cycle | 114、116、90 | 4、7、10 | 114 → 7 |
| `location` 底下的 cycle | 68、79、74 | 6、3、5 | 74 → 5 |
| URL 的解析（`ParseOptions::parse`）的 cycle | 197、223、180 | 10、7、14 | 197 → 10 |
| 全部的 cycle | 10653、10751、10665 | 10383、10404、10366 | −2.6% |
| 全部的指令 | 29601、29589、29543 | 29057、29054、29013 | −1.8% |

每個 suite 的 cycle（中位數和範圍）：NewsSite-Next 3280（3270–3317）→ 3128（3103–3236），−4.6%；TodoMVC-jQuery 4196（4172–4228）→ 4090（4076–4092），−2.5%；TodoMVC-Angular-Complex-DOM 1416（1401–1421）→ 1365（1305–1379），−3.6%。三個 suite 兩邊的範圍都不重疊。留。

1a 之後 `same_origin_domain` 底下剩 7 個樣本（三個 suite、10 個 iteration）：1b 在速度上能再拿的不超過這個數字。

跑過的檢查：`cargo test -p dom -p dom_api -p dom_js -p renderer`（321、238、692、164 個通過，另外幾個小的 binary 也通過）、`cargo fmt --check`、`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`；`test.py wpt html/browsers/origin/ html/browsers/history/the-location-interface/` 沒有預期以外的結果（`same-hash.html` 的 7 個 subtest 是清單上已知不穩定的）。
