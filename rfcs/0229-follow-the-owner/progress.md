# RFC 0229 的進度：跟著主人結束

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-17

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 子資源：沒有人在等的由 renderer 取消 | ✅ | 2026-12-17 |
| 2 WebSocket、frame sink、port 和授權（附模型）、每個 worker 的紀錄 | | |
| 3 `keepalive` 的個數和期限 | | |

## 驗收

mutation test 的 spec 是 `mutations.toml`（RFC 做完時刪掉），結果在下面「做過的檢查」。

### 第 1 步：沒有人在等的子資源

| 項目 | 怎麼驗證 |
| --- | --- |
| 換頁時上一頁還在載入的圖片、script、stylesheet，伺服器在頁面結束之前看到被放棄 | `cargo test -p shell --test it -- unwanted_loads::a_document_left_takes_its_loads_with_it` |
| `<img>` 換 `src` 時舊的圖片、拿掉的 `<link>` 的 sheet 被放棄；移出文件的 `<img>` 照樣載完、發 `load` | `cargo test -p shell --test it -- unwanted_loads::an_img_given_another_src_and_a_link_taken_out_cancel_theirs` |
| 另一份文件還在等的圖片不取消 | `cargo test -p shell --test it -- unwanted_loads::an_image_another_document_waits_for_loads_on` |
| 拿掉的 `<link>` 不再擋 `load`；擋 parser 的 script 的，parser 接著跑 | `cargo test -p shell --test it -- unwanted_loads::a_link_taken_out_delays_load_no_more network::a_removed_links_sheet_stops_blocking_the_parsers_scripts documents::a_child_frames_script_goes_on_once_its_blocking_sheet_is_gone` |
| 同一個 renderer 的另一個 local root 送的載入，由它自己取消（A→B→A 的 frame） | `cargo test -p shell --test it -- unwanted_loads::a_load_is_cancelled_by_the_local_root_that_sent_it` |
| DOM 的判斷：同一個 task 裡又要回來的不算；pending request、背景圖、adopt 過去的元素、lazy 的 request；`<link>` 離開文件、到別的文件、不再是 stylesheet、文件 discard；script 只在文件不在時；每個呼叫的一方只拿自己的 | `cargo test -p dom --test it -- unwanted_loads::` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 步

2026-12-17，Linux x86_64（Fedora 45）。

- 新的測試：
  - `dom` 的 `unwanted_loads` 12 個：`src` 換掉的圖片拿一次、再要時重新抓；同一個 task 裡又要回來的不算，排著還沒送的不送；移出文件的 `<img>` 照樣要；pending request 在等的算；lazy、deferred 的 request 不算在等，取消之後不替它留 pending image；文件 shutdown 時拿它用的，另一份文件的元素還在等的不拿；背景圖在它的文件還在時要；adopt 到別的文件的 `<img>` 不因舊文件 shutdown 被拿；每個呼叫的一方只拿自己的；`<link>` 移出、放回、`disabled`、到別的文件，取消之後不再擋 `load` 和 render、旗標清掉、說它擋過 script；discard 的文件的 sheet 和 script，script 的 pending fetch 也忘掉（`Dom::scripts_fetching_for_testing`）。
  - `shell` 的 `unwanted_loads` 5 個，從伺服器那一側看：換頁、`src` 換掉、`<link>` 拿掉的請求在頁面結束之前被放棄，移出文件的 `<img>` 照樣發 `load`；兩份文件共用的圖片不取消；拿掉的 `<link>` 不再擋 `load`；A→B→A 的 frame 裡最裡面那個（和最上層同一個 renderer 的另一個 local root）送的，由它自己取消。頁面等伺服器看到請求到了、被放棄了才往下走，不等時間。
  - `net` 的 `test_server`：`Gate` 擋著的請求，用戶端放棄時當場記成 `abandoned`（以前要等 gate 打開）。
- mutation test（`mutations.toml`，31 個）：全部抓到。第一輪沒抓到的兩個：
  - 「`wait_for` 把 deferred 的 request 算成在等」：`wait_for` 和 `waited` 各寫了一份同樣的條件；接不到（載入中的那一筆的等待名單裡只有沒 deferred 的 request），改成從 `waited` 推出來，這個 mutant 跟著不見。
  - 「`waited` 把 deferred 的 request 算成在等」：接得到。在等 a.png 的 `<img>` 換成 lazy 的 b.png，a.png 取消之後會替 b.png 留著 pending image；補了 `a_lazy_request_waits_for_nothing`。
  - 另外先補了測試才放進 spec 的：「`forget_fetch` 拿掉」（取消的 script 在 `fetching` 留一筆永遠不清的紀錄）、「取消之後不 `finish_loads`」（`a_link_taken_out_delays_load_no_more`）、「local root 拿別人的」（A→B→A 的測試）。
- 找到的：
  - 擋 parser 的 script 的 `<link>` 被拿掉時，parser 停住（`shell` 現有的 `network::a_removed_links_sheet_stops_blocking_the_parsers_scripts`、`documents::a_child_frames_script_goes_on_once_its_blocking_sheet_is_gone` 失敗）：`RetryBlockedScripts` 只看還有擋 script 的 sheet 在載入的 frame，取消把那一筆拿掉了，就沒有人排重試。改成 DOM 說取消的 sheet 裡有擋 script 的（`UnwantedLoads::scripts_unblocked`），renderer 排一次重試，重試時看每個 parser 或 deferred script 在等的 frame（Blink 的 `Document::DidLoadAllScriptBlockingResources` 也是排一個 task）。
  - 載入中被 adopt 到別的文件的 `<img>`，新的文件不在那張圖的使用者裡，舊文件 shutdown 時會被取消：`image_adopted` 讓新的文件也用它等的圖。
  - 取消的 script 不會再有回應，`ScriptFetches::fetching` 的那一筆永遠不清：`forget_fetch`。
- 不穩定的測試：`shell` 的 `lazy_images::which_lazy_images_load` 在整套跑的第一輪失敗一次（`assert_no_dom_task_lost`），之後兩輪整套都過；`docs/test-gaps.md` 已經記著，`main` 上也會。
- WPT：
  - `include.txt` 裡 `html/semantics/document-metadata/`、`html/semantics/scripting-1/the-script-element/`、`html/semantics/embedded-content/`、`css/cssom/`、`html/browsers/browsing-the-web/`、`html/webappapis/scripting/` 的 1,144 個測試：9 個不照預期。其中 8 個（`css/cssom/property-accessors.html`、`history-traversal/api-availability.html`、`the-link-element/document-without-browsing-context.html`、`the-iframe-element/` 的 4 個 sandbox 下載和 `sandbox-inherit-to-blank-document-unsandboxed-frame.html`）在拿掉 `after_task` 裡取消那一行的 build 上一樣（各 2 輪），不是這一步造成的。第 9 個 `the-img-element/decode/image-decode-iframe.html` 的第一項偶爾通過（之後的第二項逾時）：和別的測試一起跑時，有取消的 3 輪 2 次、沒有的 2 輪 0 次；單獨跑兩邊各 6 輪都是 0 次；下面 `--all` 的 4 輪也都照預期。通過是對的結果，它看 iframe 的 srcdoc 先 commit 還是圖片先載完。
  - `html/semantics/embedded-content/the-img-element/`、`html/semantics/document-metadata/the-link-element/` 用 `--all` 跑，有取消、拿掉取消各 2 輪：178 個測試、1,987 個 subtest，4 輪完全一樣。
- K2：`python3 scripts/test.py boundary image-removed script-left-behind` 照預期通過（兩個情境的說明改成 renderer 取消；量的是記憶體：Browser 多 9 MiB、8 MiB）。
- `docs/test-gaps.md` 的「只靠審查」多一條：local root 不在之後，它的載入在 DOM 的紀錄由下一個 local root 拿走。
- 跑過的檢查：`dom`、`dom_api`、`dom_js`、`renderer`、`net`、`shell` 的測試全部通過（`dom` 的整合測試 371 個、`shell` 的 1,083 個）；`sanity.py` 的 `deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`；這幾個 crate 的 clippy（`--all-targets -D warnings`）和 `cargo fmt --check`。
