# RFC 0149：Popup Blocker 提示與手動放行 UI

- 開始日期：2026-12-01
- 狀態：✅ 已完成：2026-12-02
- 細節：`details.md`
- 進度：`progress.md`

[RFC 0135](../0135-oopif-roadmap/README.md) 路線圖的 **`W3`**（接續已完成的 `W1` [RFC 0139](../0139-same-site-window-open/README.md)，為 M3 體驗打磨，不阻塞 M4 其他項目）。

## 摘要

[RFC 0139](../0139-same-site-window-open/README.md) 已於 `WebContents::create_new_window` 實作 popup blocker，但沒有 transient user activation 的 `window.open` 或腳本觸發的新分頁連結目前只會靜默回傳 `null`，使用者無從得知有彈窗被擋下，也無法手動開啟需要的彈窗（例如登入、支付或下載回呼視窗）。

本份補齊完整的 Popup Blocker 提示與手動放行體驗：在 `WebContents` 依頁面生命週期記錄被封鎖的彈窗（上限 25 筆，入清單前先跑 `page_may_navigate_to` 過濾，跨文件主框架導覽與主行程崩潰清空、同文件導覽保留）；於 `StoragePartition`／`Profile` 建立輕量 per-origin `ContentSettings`（`<profile>/ContentSettings` SQLite）供切換「一律允許彈出視窗」或「繼續封鎖」；在 `Omnibox` pill 右側內嵌跨 Horizontal／Sidebar 雙版面與明暗主題的提示圖示按鈕；並擴充 `crates/ui` 支援 `Position::Absolute`，讓浮動氣泡以標準 `ui::Element`＋`ui::ScrollView`＋`paints_to_layer` 納入 `Chrome` `ViewTree`，由 `BrowserView` 置於所有網頁 `Layer::Surface` 與浮動側邊欄之上呈現。

## 動機

現況盤點（2026-12-01，`main` `a5f0ca7b`；詳細行號與程式盤點見 `details.md` 的「現況盤點」）：

- **已有可直接複用的地基**：
  - `WebContents::create_new_window`（`crates/browser/src/web_contents.rs`）是所有無手勢彈窗（含 `window.open` 與腳本 `a.click()` 開 `_blank`/具名新窗，並同時涵蓋同行程與 `--site-per-process` 跨行程子 frame）的唯一閘門；無 `allow-popups` 的 sandboxed iframe 則已在 renderer 層攔截並寫入 console（不進 popup blocker UI，與 Chrome 一致）。
  - `BrowserView::open_from`（`crates/shell/src/browser_view.rs`）已可接收 `OpenUrlParams` 開啟前景新分頁並帶入 `initiator`、`sandbox` 與 `policy_container`，可直接供事後重開已封鎖彈窗復用。
  - `crates/browser` 已直接依賴 `crates/sql` 且透過 `StoragePartition::close()` 統一管理 Profile 資料庫的關機寫回（10 秒 deadline）。
  - `crates/ui` 已具備宣告式 `Element`／`describe` diff、Flex／Grid 排版、`ScrollView`、`paints_to_layer` 獨立 `FrameLayer`、`is_within` 抽取浮動層、`TokenTable` 編譯期強制雙主題與 debug recording 自動檢查；僅缺 `Position::Absolute` 即可直接承載定位於錨點下方的浮動 Chrome 氣泡。
- **目前缺口**：
  1. `create_new_window` 擋下時直接回 `CreateNewWindowReply::Blocked`，沒有記錄被擋網址與安全導覽參數。
  2. 網址列沒有任何視覺提示，使用者看不出彈窗曾被封鎖，也無法點開清單手動重開。
  3. `Profile` 尚無 per-origin content settings，常用彈窗的網站每次開啟都被擋下。
  4. 自動化與情境測試模式預設 `automation = true` 一律放行彈窗（比照 wptrunner），尚無在情境測試裡明確啟用 popup blocker 以驗證 UI 與真視窗互動的開關。

**目標**

1. 當頁面因缺少 transient user activation 而被 popup blocker 擋下時，`WebContents` 記錄安全的重開參數（先經過 `page_may_navigate_to` 檢查，單頁上限 25 筆），並於主框架跨文件導覽（含 reload、跨文件 history traversal、error page）或主行程崩潰時清空，同文件導覽（`#fragment`、`pushState`）與子 frame 導覽則保留。
2. 於 `StoragePartition` 新增 per-origin `ContentSettings`（記憶體 `O(1)` 查詢＋背景執行緒寫入 `<profile>/ContentSettings` SQLite；僅接受頂層 tuple origin，in-memory profile 僅存當次 session）。
3. 在 Horizontal 與 Sidebar（展開及收合浮出）兩套版面、淺色與深色兩套主題下，當目前分頁有被擋彈窗（或當頁已切換為「一律允許」）時，於 `Omnibox` pill 內部右側顯示清楚的圖示按鈕，點擊時不搶走網址列輸入焦點。
4. 擴充 `crates/ui` 支援 `Position::Absolute`，以標準 `ui::Element`＋`ui::ScrollView`＋`paints_to_layer` 建構浮動氣泡並由 `BrowserView` 繪製於所有網頁 `Layer::Surface` 與浮動側邊欄之上，支援單次點擊開啟前景分頁並自清單移除、以及為頂層 tuple origin 切換「一律允許／繼續封鎖」。
5. 氣泡在按 `Escape`、點擊氣泡外區域、再點圖示按鈕（防重開）、切分頁、關分頁、切換版面、視窗改大小、視窗失焦、主框架跨文件導覽、開啟 `<select>` 下拉選單或主行程崩潰時正確收合；在收合 Sidebar 浮出狀態下開啟氣泡時，側邊欄不因指標移進氣泡而意外縮回。
6. 自動化與既有 WPT／wdspec 預設行為零回歸，並透過 `window block-popups=on|off`（內部 `Machopo` domain 命令，不污染 `machopo --help` CLI）讓 `tests/scenarios/` 的 headless 與 `--window` 真視窗完整驗收。

**不在範圍內**

- **全域設定頁（`about:settings`）管理或清除歷史權限清單**：目前 machopo 沒有瀏覽器設定頁面，本份僅提供在網址列氣泡內針對目前網站切換允許／封鎖（管理介面留待日後設定頁）。
- **其他網站權限（通知、定位、麥克風、剪貼簿等）與 WebDriver `Set Permission`**：`ContentSettings` 的 schema 預留 `setting` 欄位方便擴充，但本份僅實作 `popups` 單一權限。
- **反重新導向／Framebusting intervention（`docs/limitations.md`「連結導航和 hit testing」）**：屬於導覽保護議題，不在本份範圍。
- **首次封鎖時的短暫膠囊文字動畫（「Pop-up blocked」展開再縮回圖示）**：延續 machopo UI 零動畫慣例（同浮出側邊欄），直接顯示靜態圖示。

要解決的 `docs/limitations.md` 項目：

- `docs/limitations.md`「連結導航和 hit testing」中關於「沒有 transient user activation 的 `window.open` 或 script 觸發的開窗連結會被 popup blocker 靜默擋下回傳 `null`（目前尚無網址列的封鎖提示圖示與手動重開 UI，自動化模式比照 Chrome wptrunner 預設放行）」的括號限制。

## 設計概要

給使用者：

- 網頁在沒有使用者點擊／按鍵手勢的情況下呼叫 `window.open("https://example.com/login")`（或由腳本呼叫 `<a target="_blank">.click()`）時，彈窗照常被擋下，但網址列 pill 右側會立刻出現「已封鎖彈出視窗」圖示。
- 點擊該圖示會在網址列旁展開浮動氣泡：
  - 上半部顯示「Pop-ups blocked」標題與關閉按鈕，以及（若頂層頁面具 tuple origin）兩組切換選項：「Always allow pop-ups from `<origin>`」與「Continue blocking pop-ups from `<origin>`」。
  - 下半部以可捲動清單列出被封鎖的網址（長網址自動裁切淡出，超過 25 筆時底部顯示 `"+N more blocked"`）；點擊任一筆立即在旁邊開啟前景新分頁並從清單移除該筆。
- 若將該網站切為「一律允許」，此後該網站（含同源重新造訪與重開瀏覽器後）無手勢開窗將直接放行；該次頁面停留期間網址列仍保留圖示（改為無紅叉的允許樣式）方便隨時切回「繼續封鎖」。
- 在 Horizontal 版面、展開 Sidebar 與收合浮出 Sidebar、淺色與深色主題下，圖示與氣泡皆正常對齊與辨識；按 `Esc` 或點擊外部即關閉氣泡。

給改程式碼的人（主要改動邊界）：

- **`browser`**：
  - 新增 `browser::content_settings` 模組（`content_settings.rs`，掛於 `StoragePartition`，記憶體 `RwLock` 查詢＋背景執行緒寫入 `<profile>/ContentSettings` SQLite，納入 `StoragePartition::close()` 10 秒 deadline）。
  - `WebContents` 新增 `blocked_popups: Vec<BlockedPopup>`、`blocked_popup_total: u32`、`block_popups_override: Option<bool>` 與 `popup_allowed_on_page: bool`；於 `create_new_window` 依頂層 origin 查 `ContentSettings`、先過 `page_may_navigate_to` 再記錄被擋彈窗（上限 `MAX_BLOCKED_POPUPS = 25`）；於主框架 `DidCommitNavigation` 與 `renderer_gone` 清空；提供 `blocked_popups()`、`take_blocked_popup(index)` 與頂層 origin 權限讀寫方法。
- **`ui`**：
  - 於 `crates/ui/src/tree.rs` 實作 taffy `LayoutContainingBlock` 並於容器排版後以 `compute_oof_layout` 排版 `Position::Absolute` 子節點，更新 `crates/ui/README.md` 與單元測試（含絕對定位、層抽取、`hit_test`、局部重繪與 `ScrollView` 搭配）。
- **`shell` & `protocol`**：
  - `theme.rs` 新增氣泡與封鎖圖示所需 `ColorToken`／`SizeToken`（同步定義 Light 與 Dark 值）。
  - `omnibox.rs` 支援可選 trailing icon 子 view（`PopupBlockedButton`）並調整 `text_area()` 右緣 `trailing_inset`，Horizontal 與 Sidebar 共用同一元件。
  - 新增 `shell::popup_bubble` 模組（`popup_bubble.rs`），以標準 `ui::Element`／`ui::Component`＋`ui::ScrollView`＋`paints_to_layer` 建構浮動氣泡並掛進 `Chrome` root（透過 `Position::Absolute` + `inset` 錨定）；外層透明 `padding: 12px` 容納 `DrawShadow` 不裁切陰影。
  - `browser_view.rs` 透過既有的 `tree.is_within(owner, bubble)` 將氣泡層與其 `ScrollView` 抽到 `Layer::Surface` 與浮出 `Sidebar` 之上，協調氣泡開關、toggle 去重、`hit_test` 優先權、`Escape` 與鍵盤攔截、`sidebar_floats()` 保持浮出、各項自動收合時機、重開分頁（復用 `open_from`）與權限切換。
  - `protocol::automation`／`automation_session.rs`／`automation.rs`／`scenario.rs`／`windowless.rs`／`crates/shell/tests/scenarios.rs` 新增 `Machopo.setBlockPopups` 與 `window block-popups=on|off` 供 headless 與真視窗情境驗收。

## 詳細設計

以下四項核心設計選擇皆已於 2026-12-01 定案（見「已決定的事項」第 1 至 4 條；完整選項比較與幾何規格見 `details.md`）。

### 1. Browser 層封鎖記錄、安全過濾與生命週期（已決定的事項第 1、4 條）

- **觸發閘門（`WebContents::create_new_window`）**：
  - 若 `!self.opens_windows`：嵌入者不開窗，維持靜默回 `Blocked` 且**不記錄**。
  - 計算是否放行：`let allow_by_policy = asked.user_gesture || self.allows_unprompted_popups() || self.popup_allowed_for_top_origin();`。
    - `allows_unprompted_popups()`：若設有 `block_popups_override` 則為 `!override`，否則等同 `self.launch.flags.automation`。
    - `popup_allowed_for_top_origin()`：取 `self.frame_tree.origin(self.frame_tree.root())`，若為 tuple origin 且在 `self.partition.content_settings()` 中允許彈窗則回 `true`（並設 `self.popup_allowed_on_page = true`，通知 UI 維持允許態圖示）。
  - 若被擋下：
    1. 立即回送 `CreateNewWindowReply::Blocked`（維持同步 IPC 零延遲）。
    2. **安全過濾**：先以發起者 `origin.local` 執行 `self.page_may_navigate_to(asked.url, true, origin.local)`（與 `noopener` 路徑一致）。空字串或不允許導覽的 URL（如 `about:crash`、`data:`、無權限 `file:`）皆正規化為 `url = ""`、顯示 `"about:blank"`，確保清單絕不顯示或事後重開危險 URL。
    3. 建構 `BlockedPopup`：保留 `OpenUrlParams`（`disposition: NewForegroundTab`、`has_user_activation: true`、原 `initiator`、經傳播規則計算後的 `propagated_sandbox` 與 `policy_container`）與顯示用字串 `display_url`；`blocked_popup_total` 飽和加 1，若 `blocked_popups.len() < MAX_BLOCKED_POPUPS`（25）則推入。
- **清空時機**：
  - `RendererHostMsg::DidCommitNavigation` 且 `node == self.frame_tree.root()`：清空 `blocked_popups`、`blocked_popup_total = 0`、`popup_allowed_on_page = false`。
  - `WebContents::renderer_gone`（主行程崩潰／`about:crash`／主行程 bad message）：同上清空。
  - `RendererHostMsg::DidCommitSameDocumentNavigation` 與子 frame 導覽／崩潰：**不清空**。
- **手動重開流程**：
  - `WebContents::take_blocked_popup(index)` 移除並回傳該筆 `OpenUrlParams`；`BrowserView` 直接呼叫既有 `self.open_from(tab, params)` 開啟前景新分頁（獨立 `noopener`，不重建跨分頁 `opener` 參照，與 Chromium `PopupBlockerTabHelper::ShowBlockedPopup` 一致）。

### 2. Per-Origin `ContentSettings` 與 Profile 持久化（已決定的事項第 1 條）

- 新增 `browser::content_settings` 模組（`content_settings.rs`），掛載於 `StoragePartition`（`Arc<ContentSettings>`，隨 `StoragePartition::clone()` 共享於所有 `WebContents`）。
- 記憶體狀態：`RwLock<HashSet<String>>`（存 `origin.ascii_serialization()`，僅接受 `origin.is_tuple()`；opaque origin 拒絕寫入並於 UI 隱藏「一律允許」radio 選項）。
- 持久化（僅當 `profile.dir().is_some()`）：
  - 使用 `crates/sql::Database::open(dir, "ContentSettings")` 與 `Database::migrate` 建立表：
    ```sql
    CREATE TABLE content_settings (
        origin TEXT NOT NULL,
        setting TEXT NOT NULL,
        value INTEGER NOT NULL,
        PRIMARY KEY (origin, setting)
    ) WITHOUT ROWID;
    ```
  - 啟動時同步載入；變更時先更新記憶體 `RwLock`，再經 channel 送背景執行緒寫入 SQLite；`StoragePartition::close()` 與 `DomStorageContext`／`NetworkContext` 共用 `shutdown::PROFILE_LIMIT`（10 秒）等待寫完。
  - `Profile::in_memory()` 不開檔、不啟寫入執行緒，僅使用記憶體集合。

### 3. `Omnibox` 內嵌圖示按鈕（已決定的事項第 2 條）

- 新增 `PopupBlockedButton`（`ui::View`），尺寸 `24×24`，畫出「視窗框＋右下角紅叉（封鎖態）」或「視窗框（本頁已允許態）」向量路徑（`gfx::Path` + `PaintOp::DrawPath`）。
- `Omnibox` 透過 `OmniboxProps` 接收 `trailing_inset: f32`（`PopupIndicator` 非 `Hidden` 時為 `OmniboxActionButton + OmniboxActionInset = 28.0` px，否則 `0.0`），並由 `chrome::omnibox_element()` 在 `PopupIndicator::{Blocked, Allowed}` 時將 `PopupBlockedButton` 掛為 `Omnibox` 的唯一子節點（Horizontal 與 Sidebar 共用）：
  - `Omnibox` 採 `FlexDirection::Row, JustifyContent::FLEX_END, AlignItems::CENTER, padding.right: OmniboxActionInset (4.0)`。
  - `Omnibox::text_area()` 右緣扣除 `trailing_inset`，文字繪製裁切與滑鼠點擊選字皆受此邊界保護。
  - 依 `crates/ui` `hit_test_in` 順序，點擊圖示先命中 `PopupBlockedButton` 並回 `Handled::Yes` 消費事件、送出 `UiMessage::TogglePopupBubble`，不會冒泡進 `Omnibox`（不誤觸焦點或文字全選），游標為 `Default`。
- `theme.rs` 新增語意 `ColorToken`（`PopupBadge`、`PopupBadgeGlyph`、`BubbleBackground`、`BubbleBorder`、`BubbleText`、`BubbleMutedText`、`BubbleLink`、`BubbleRowHover`、`BubbleDivider`、`BubbleRadioBorder`、`BubbleRadioActive`）與 `SizeToken`（`OmniboxActionButton`、`OmniboxActionInset`），並同步定義 Light 與 Dark 值。

### 4. `crates/ui` `Position::Absolute` 與 `ViewTree` 內浮動氣泡（已決定的事項第 3 條）

- **`crates/ui` 擴充（`crates/ui/src/tree.rs`）**：
  - 於 `Node` 增補 `hoisted: Vec<taffy::NodeId>`、`containing_block: Option<taffy::NodeId>` 與 `grid_info: Option<taffy::GridItemInfo>`，替 `LayoutPass` 實作 `taffy::LayoutContainingBlock`，並於 Flex／Grid 容器（及 root 初始 containing block fallback）完成一般排版後對收集到的 `Position::Absolute` 子節點執行 `compute_oof_layout`。
  - `absolute_origin`、`paint`、`hit_test_in` 與 `detach` 皆依 `containing_block` 與 `hoisted` 處理（out-of-flow 子節點畫於與命中於同層 in-flow 子節點之上，移除時即時清理 `hoisted`）；外層加透明 `padding: 12px`（`SHADOW_MARGIN`）的 `paints_to_layer` 容器即可完整容納卡片 `DrawShadow` 不被 `FrameLayer` 裁切。
- **氣泡元件（`shell::popup_bubble`）**：
  - 根節點為 `PopupBubble`（`paints_to_layer() == true`，置於 `Chrome` 根層級，採 `Position::Absolute` + `inset: { left, top }` 錨定至視窗座標），內部為標準 `ui::Element` 樹：
    - 卡片背景（圓角 `8px`、`DrawShadow`、`BubbleBackground`、`BubbleBorder`）
    - 標題列（粗體 `"Pop-ups blocked"` / `"Pop-ups allowed"` + 關閉鈕 `×`）
    - （當 `origin.is_some()`）兩個 `RadioRow` 元件（`Always allow pop-ups from <origin>`／`Continue blocking pop-ups from <origin>`）
    - 分隔線 ＋ 內建 `ui::ScrollView` 裝載 `PopupLinkRow` 清單（長網址裁切淡出，最多顯示 25 筆，超過則附 `"+N more blocked"` 提示）
  - **雙版面定位**（卡片寬 `320px`，最大高 `320px`）：
    - 開啟時由 `chrome.popup_indicator_rect()` 取得圖示按鈕在視窗中的 rect（收合側邊欄隱藏時回傳 `None`），透過 `anchor_card_origin()` 算好 `(card_origin, card_max_height)` 存入 `BrowserView` 狀態交給 `UiState`：圖示下方 `4px`，優先右緣對齊圖示右緣並夾入視窗安全邊界 `[8.0, window_width - 8.0]`（窄側邊欄自然靠左對齊 `8.0` 並向右延伸覆蓋於網頁卡片上方）。
- **`BrowserView` 層抽取與事件整合**：
  - `BrowserView::update()` 透過 `chrome.popup_bubble_view()` 與既有 `tree.is_within(owner, bubble)` 將氣泡與其內部 `ScrollView` 抽到 `bubble_layers`，排在所有網頁 `Layer::Surface` 與浮出 `Sidebar` 之上（與 `<select>` `PopupMenu` 互斥）。
  - `BrowserView::hit_test()` 在 `floating_sidebar()` 與 `web_views` 之前先檢查 `point_in_popup_bubble(point)` 命中即回 `Target::Chrome`。
  - `BrowserView::mouse_input_with_count()`：點擊氣泡卡片外時自動關閉氣泡；若點擊剛好落在圖示按鈕 rect 內，於 `Down` 直接關閉氣泡並吞掉該次事件，避免按鈕於 `Up` 立刻重開。
  - `BrowserView::key()`：氣泡開啟時最優先攔截 `Escape`（關閉氣泡），不漏進網頁。
  - `BrowserView::sidebar_floats()`：納入 `|| self.popup_bubble.is_some()`，防止收合浮出側邊欄中指標移進延伸於網頁上方的氣泡時側邊欄瞬間縮回。
  - 在 `show_active_tab`、`close_tab`、`resize`、`set_window_focused(false)`、`ToggleSidebar`、`ToggleSidebarCollapsed`、`set_ui_layout`、主框架 `DidCommitNavigation`、`renderer_gone` 與 `ShowPopupMenu` 時自動關閉氣泡；開啟氣泡時同步關閉 `PopupMenu` 與 `chrome.blur_omnibox()`。

### 測試

- **單元測試**：
  - `crates/ui`：`Position::Absolute` 在 Flex／Grid 容器中的定位、含 `paints_to_layer`＋`ScrollView` 巢狀子層、hit-test 優先權、局部 damage 與 debug recording 檢查。
  - `browser::content_settings`：tuple origin 允許／封鎖切換、opaque origin 拒寫、SQLite 跨重開持久化、in-memory 模式與關機 flush。
  - `crates/browser/src/web_contents.rs`：被擋彈窗記錄、`MAX_BLOCKED_POPUPS = 25` 上限、`page_may_navigate_to` 非法 URL 過濾、主框架跨文件導覽／reload／崩潰清空、同文件 `#fragment`/`pushState` 與子 frame 導覽保留、命中 `ContentSettings` 直接放行與 `block_popups_override`。
  - `crates/shell/src/chrome.rs` & `omnibox.rs` & `popup_bubble`：Horizontal／Sidebar 雙版面下圖示顯示／隱藏座標、`trailing_inset` 保護文字區、點擊圖示不聚焦 `Omnibox`、氣泡錨點與邊界夾住、點擊重開／切換 radio／滾輪捲動、深淺色全重繪與零 `stale_views`。
  - `crates/shell/src/scenario.rs` & `windowless.rs`：`window block-popups=on|off` 解析與轉發。
- **整合與像素測試（`crates/shell/tests/it/browser_view.rs`）**：
  - 無手勢 `window.open` 與腳本 `a.click()` → 網址列出現圖示（局部重繪不整頁重畫）→ 點擊展開氣泡（像素確認蓋在網頁之上）→ 點擊清單項開啟前景分頁並從清單移除；
  - Horizontal 與 Sidebar（展開＋收合浮出，移進氣泡側邊欄不縮回）× Light／Dark 主題像素檢查；
  - 切換「一律允許」後無手勢 `window.open` 直接放行、切回「繼續封鎖」後重新攔截、跨分頁共享與跨 `Profile` 重開持久化；
  - 各種自動收合條件（`Esc`、外部點擊、再點圖示 toggle 不重開、切分頁、導覽、改大小、失焦、開 `<select>`）；
  - 搭配 `--site-per-process` 驗證跨行程 OOPIF 無手勢 `window.open` 同樣走入頂層分頁的封鎖清單與頂層 origin 允許檢查。
- **情境與真視窗測試（於 `tests/scenarios/` 新增 `popup-blocker.txt`）**：
  - 以 `window block-popups=on` 跑 `python scripts/test.py scenarios popup-blocker` 與 `python scripts/test.py scenarios --window popup-blocker` 並檢視截圖（橫式＋側邊欄切換、封鎖圖示、展開氣泡、單次重開與切換「一律允許」）。
- **Mutation test**：每段皆配 `mutants-stage*.toml` 驗證關鍵邊界（含 `Position::Absolute`、URL 安全過濾、25 筆上限、跨文件清空／同文件保留、點擊圖示不聚焦 Omnibox、toggle 防重開、`sidebar_floats` 保護與 `ContentSettings` 持久化）。

### 分階段

預計分 3 段推進（每段完成即跑測試與 mutation test）：

1. **第 1 段：Browser 封鎖清單、安全過濾與 `ContentSettings`（`crates/browser`）**
   - 新增 `content_settings.rs` 掛入 `StoragePartition`（含 SQLite 持久化與關機 flush）。
   - `WebContents` 實作被擋清單記錄、`MAX_BLOCKED_POPUPS = 25`、`page_may_navigate_to` 過濾、`ContentSettings` 查詢、`block_popups_override`、導覽／崩潰清空與 `take_blocked_popup`。
2. **第 2 段：`crates/ui` `Position::Absolute`、雙版面網址列圖示與 `ViewTree` 浮動氣泡（`crates/ui`、`crates/shell`）**
   - `crates/ui` 實作 `Position::Absolute` 排版與測試。
   - `theme.rs` 雙主題 token、`Omnibox` trailing icon 子 view（`PopupBlockedButton`）、`popup_bubble.rs` 標準 `ui::Element`＋`ui::ScrollView` 浮動氣泡、`BrowserView` 浮動層抽取與完整事件／收合／重開／權限切換整合。
3. **第 3 段：情境開關、端對端像素／真視窗驗收與文件收尾**
   - `protocol::automation`／`automation_session.rs`／`scenario.rs`／`windowless.rs`／`crates/shell/tests/scenarios.rs` 新增 `Machopo.setBlockPopups` 與 `window block-popups=on|off`、於 `tests/scenarios/` 新增 `popup-blocker.txt` 並跑 headless 與 `--window` 真視窗截圖核對、更新 `docs/limitations.md`、`docs/architecture.md`、`crates/ui/README.md`、`crates/shell/README.md` 與 `rfcs/` 狀態。

## 缺點

- **新增一個 Profile SQLite 檔案（`<profile>/ContentSettings`）與背景寫入執行緒**：每個開磁碟 Profile 的視窗多一條輕量待機執行緒與一個小 SQLite 檔案（僅變更權限時寫入，關機納入既有 10 秒 deadline）。
- **錨點座標跨一次排版取得**：開啟氣泡時讀取 `chrome.popup_indicator_rect()` 計算絕對 `(left, top)` 交給下一次 `sync_ui()` 排版；當視窗縮放、切換版面或側邊欄拖寬改變座標時採直接關閉氣泡（與 Chrome 相同），避免追蹤即時錨點漂移的複雜度。
- **不重建 `opener` 參照**：事後從氣泡重開的彈窗以獨立前景分頁開啟（`opener == null`），若極少數網站仰賴被擋下後手動點開仍存取 `window.opener`，須先切為「一律允許」再重新觸發（與 Chrome 行為一致）。

## 理由和其他做法

- 完整選項比較、效能與維護成本評估見 `details.md` 的「待決定事項的比較」。
- 核心原則：與 Chrome 的 `PopupBlockerTabHelper` + `LocationBarView` + `ContentSettingBubbleContents` 保持心智模型一致，同時藉 `W3` 補齊 `crates/ui` 的 `Position::Absolute` 能力，讓 Chrome 浮動氣泡直接複用 `ui::Element`、`ui::ScrollView`、`BrowserTheme` 與 `paints_to_layer`（免去每個氣泡重複手刻命令式排版與滾輪），並確保 `WebContents` 端的 URL 安全過濾與 `StoragePartition` 持久化完全守住既有不變式。
- 不做本份的話，真實使用 machopo 瀏覽網站時，所有仰賴非直接點擊回呼（如 `fetch().then(() => window.open(...))`）開啟的登入／下載／支付視窗都會靜默消失且無救濟管道。

## 先例

- **Chromium**：
  - `components/blocked_content/popup_blocker_tab_helper.cc`：每 `WebContents` 記錄最多 `kMaximumNumberOfPopups = 25` 筆被擋彈窗，`PrimaryPageChanged` 清空、同文件導覽保留；`ShowBlockedPopup` 以 user gesture 開前景分頁。
  - `chrome/browser/ui/views/location_bar/content_setting_image_view.cc` 與 `ContentSettingBubbleContents`：Omnibox 內右側圖示按鈕＋懸浮氣泡，提供單次開啟與針對頂層網站切換「一律允許／繼續封鎖」。
  - `components/content_settings/core/browser/host_content_settings_map.cc`：Profile 層依頂層 origin 持久化站點權限。
- **Firefox**：同樣在網址列內部右側顯示封鎖提示圖示與「允許來自此網站的彈出視窗」／單次開啟被封鎖網址的選單。
- **刻意簡化處**：不實作首次封鎖時的展開文字動畫與全域設定管理頁；事後重開固定不保留 `opener`；不實作 framebusting intervention。

## 已決定的事項

草稿列的四項設計選擇已於 2026-12-01 逐條確認（完整選項比較見 `details.md` 的「待決定事項的比較」）：

1. **完整版功能範圍：當頁被擋清單單次重開 ＋ `StoragePartition`／`<profile>/ContentSettings` SQLite per-origin「一律允許」持久化**（方案 A，2026-12-01）：以頂層 tuple origin 為鍵提供記憶體 `RwLock<HashSet<String>>` `O(1)` 查詢與背景執行緒 SQLite 寫入（opaque origin 僅支援單次重開），`content_settings(origin, setting, value)` 表預留 `setting` 欄供日後網站權限與 WebDriver `Set Permission` 復用，並納入 `StoragePartition::close()` 的 10 秒 deadline。不選極簡版（方案 B：常用彈窗網站每次重整／重開皆須重複手動重開）。
2. **封鎖提示圖示置於 `Omnibox` pill 內部右側作為 trailing 子 view**（方案 A，2026-12-01）：`Omnibox` 以 Flex Row 在右側掛可選 `24×24` `PopupBlockedButton` 並扣除 `text_area()` 的 `trailing_inset`，Horizontal 與 Sidebar 共用同一元件且不誤觸 `Omnibox` 聚焦或改動焦點環。不選置於 `Omnibox` 外部或移至上方按鈕列（方案 B1／B2：雙版面分歧或壓縮窄側邊欄網址列）。
3. **擴充 `crates/ui` 支援 `Position::Absolute`，浮動氣泡以標準 `ui::Element`＋`ui::ScrollView`＋`paints_to_layer` 納入 `Chrome` `ViewTree`**（方案 B，2026-12-01）：於 `crates/ui` 實作 taffy `LayoutContainingBlock`／`compute_oof_layout`，讓氣泡直接複用宣告式 Flex 排版、`ui::ScrollView`、共用 `TextContexts`、`BrowserTheme` 深淺色與 `paints_to_layer`／`tree.is_within` 浮動層抽取（置於網頁 `Layer::Surface` 與浮出 `Sidebar` 之上，收合側邊欄期間 `sidebar_floats()` 維持 `true` 防縮回），並成為日後其他 Chrome 浮動 UI 的通用底座。不選仿 `PopupMenu` 獨立於 `ViewTree` 手刻排版與滾輪（方案 A：後續每個 Chrome 氣泡皆須重複手寫）。
4. **每頁保留上限 25 筆 ＋ 入清單前先跑 `page_may_navigate_to` 過濾 ＋ `window block-popups=on|off` 情境開關**（方案 A，2026-12-01）：對齊 Chromium `kMaximumNumberOfPopups = 25`（超過時飽和計數顯示 `"+N more blocked"`）；先過 `page_may_navigate_to` 攔下 `about:crash`、`data:`、無權限 `file:`；維持自動化模式預設放行零回歸，並透過內部 `Machopo.setBlockPopups` 命令支援 `tests/scenarios/` 的 headless 與 `--window` 真視窗截圖驗收（不污染 `machopo --help` CLI）。不選缺少真視窗情境驗證的做法（方案 B）。

## 之後的可能

- **全域設定與權限管理 UI（`about:settings`）**：列出、搜尋與撤銷所有已儲存於 `<profile>/ContentSettings` 的網站權限。
- **擴充 `ContentSettings` 供其他網站權限與 WebDriver `Set Permission` 共用**：`content_settings` 表已預留 `setting` 欄位，日後可低成本承接通知、剪貼簿等權限。
- **復用 `crates/ui` `Position::Absolute` ＋ 氣泡卡片模式**：日後實作網址列自動完成下拉、下載清單、書籤編輯與網站權限請求泡泡時可直接沿用同一套 `ViewTree` 浮動層框架。
