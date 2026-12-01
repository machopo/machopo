# RFC 0149 細節：現況盤點、選項比較與設計規格

## 現況盤點

基準：`main` `a5f0ca7b`（2026-12-01）。

### 1. Popup 攔截與開窗入口

| 位置 | 現況行為 | 與本份關係 |
| --- | --- | --- |
| `crates/dom_api/src/frame.rs:638-789` | `window.open` 若命中既有具名視窗走導覽（不進 popup blocker）；否則經 `open_new_window` 檢查 `SandboxFlags::POPUPS`（無 `allow-popups` 寫 console security error 並回 `None`），通過才送同步 `CreateNewWindow`；僅在 `Opened`/`Ignored` 時消耗 transient user activation | 維持不變；sandbox 阻擋不進 popup blocker UI（對齊 Chrome） |
| `crates/dom_api/src/hyperlink.rs:386-470` | 真人修飾鍵／中鍵開連結走 `OpenUrl`（不經 popup blocker）；其餘 `_blank`／未命中具名連結（含腳本 `a.click()`）走 `open_new_window` → `CreateNewWindow` | 腳本 `a.click()` 無手勢時自動與 `window.open` 匯流至同一 Browser 閘門 |
| `crates/browser/src/web_contents.rs:2101-2234` | `WebContents::create_new_window` 在 `2153` 以 `if !self.opens_windows \|\| !(asked.user_gesture \|\| self.launch.flags.automation)` 擋下並回 `Blocked`；`page_may_navigate_to` 在 `2195`（閘門之後） | **唯一攔截點**：擋下前先查 `ContentSettings`；記錄進被擋清單前**必先**呼叫 `page_may_navigate_to` 防非法 URL 進入清單 |
| `crates/browser/src/web_contents.rs:5935-5939, 5951-6002, 6794-6843` | 主框架跨文件導覽走 `DidCommitNavigation`（含 reload、跨文件 history、error page）；同文件導覽走 `DidCommitSameDocumentNavigation`；主行程崩潰走 `renderer_gone` | 清空掛鉤點：`DidCommitNavigation`（`node == root`）與 `renderer_gone`；`DidCommitSameDocumentNavigation` 與子 frame 事件保留清單 |
| `crates/shell/src/browser_view.rs:621-709` | `open_from` 接受 `OpenUrlParams` 開新分頁、呼叫 `navigate_opened` 並插在 opener 右側 | 事後從氣泡單次重開直接復用 `open_from`，不重建 `opener` |

### 2. Profile 持久化現況

| 位置 | 現況 |
| --- | --- |
| `crates/browser/src/profile.rs` | `Profile { dir: Option<Arc<ProfileDir>> }`，磁碟模式獨佔 `<dir>/lock`，測試與自動化用 `Profile::in_memory()`（`dir == None`） |
| `crates/sql/src/lib.rs` | 已封裝 `rusqlite`（`Database::open`、`Database::migrate`、損毀自動更名重建），`crates/browser/Cargo.toml` 已依賴 `sql` |
| `crates/browser/src/storage_partition.rs` | `StoragePartition` 隨 `Clone` 共享給同視窗全部 `WebContents`；`close()` 以 `shutdown::PROFILE_LIMIT`（10 秒）等待所有背景資料庫執行緒結束 |

### 3. Shell Chrome、`Omnibox`、雙版面與浮動覆蓋層現況

| 位置 | 關鍵尺寸與約束 |
| --- | --- |
| `crates/shell/src/chrome.rs`（Horizontal） | `TabStrip` 高 `34px`，`ToolbarRow` 高 `40px`（padding `6px`，gap `4px`），3 顆 `28×28` `NavButton`，`Omnibox` 高 `30px`、`flex_grow: 1`（800px 寬視窗時 `Omnibox` 寬 `688px`） |
| `crates/shell/src/chrome.rs`（Sidebar） | `SidebarPanel` 預設寬 `260px`（拖曳範圍 `200..600`，padding `8px`，內寬 `184..584px`），依序放 3 顆 `NavButton`、`Omnibox`（拉滿內寬、高 `30px`）、`NewTabRow` 與 `ScrollView` 分頁列；收合時設 `Display::None` 保留 `Omnibox` 狀態 |
| `crates/ui/src/tree.rs` | 有子節點的 `View` 仍會執行自身 `paint()`，子節點畫在父節點上且 `hit_test_in` 子優先於父；子節點對 `PointerEvent::Down` 回 `Handled::Yes` 即阻斷冒泡並由 `ViewTree::cursor` 回子游標；`crates/ui` 無 `position: absolute` |
| `crates/shell/src/browser_view.rs:2195-2346` | Layer 由下到上：`LayerId(1)` UI 根層 → `LayerId(1000..)` 非浮動 UI 子層 → `LayerId(100..)` Sad tabs → `LayerId(2..)` 網頁 `Layer::Surface` → `floating_layers`（浮出 Sidebar） → `LayerId(50)` `PopupMenu` |
| `crates/shell/src/browser_view.rs:2030-2041` | `sidebar_floats()` 依 `p.x < sidebar_width \|\| omnibox_focused() \|\| captured` 決定是否維持浮出；若浮出氣泡向右延伸超出側邊欄寬度，須加入 `\|\| self.popup_bubble.is_some()` |
| `crates/shell/src/theme.rs` | `BrowserTheme` 透過 `TokenTable::new` 編譯期強制所有 `ColorToken` 同時提供 Light 與 Dark 值 |

---

## 待決定事項的比較

### 決定 1：功能範圍 — 是否納入 `Profile` 層 per-origin「一律允許彈出視窗」

| 面向 | 方案 A：完整版（清單單次重開 ＋ `<profile>/ContentSettings` 持久化）（建議） | 方案 B：極簡版（僅當頁清單單次重開） |
| --- | --- | --- |
| 使用者體驗 | 常用彈窗網站點一次「一律允許」即可跨重整／跨重開持續放行，對齊 Chrome／Firefox | 每次重新整理或下次開啟瀏覽器仍會被擋，需重複手動重開 |
| 效能與成本 | 查詢為 `RwLock<HashSet<String>>` 純記憶體 `O(1)`，不拖慢同步 `CreateNewWindow`；寫入走背景 thread + 既有 `crates/sql`，約 150 行、零新 crate 依賴 | 省去約 150–200 行程式與一個 SQLite 檔 |
| 擴充性 | 表結構 `(origin, setting, value)` 預留 `setting` 欄，日後其他網站權限與 WebDriver `Set Permission` 可直接複用 | 日後需要任何站點權限時仍得從頭設計與建表 |
| 安全邊界 | 僅接受 tuple origin（`is_tuple()`）；opaque origin（`file:`、`data:`、`about:blank`、無 `allow-same-origin` sandbox）不提供持久化放行 | 無持久化風險 |
| 對照 Chromium | `PopupBlockerTabHelper` + `HostContentSettingsMap` | 僅相當於一半的 `PopupBlockerTabHelper` |

### 決定 2：網址列封鎖提示圖示擺放位置

| 面向 | 方案 A：置於 `Omnibox` pill 內部右側（trailing 子 view）（建議） | 方案 B：置於 `Omnibox` 外部作為兄弟按鈕 |
| --- | --- | --- |
| 雙版面一致性 | Horizontal 與 Sidebar 共用同一 `Omnibox` 元件，零版面分歧；最窄 Sidebar（內寬 184px）仍保有完整 pill 視覺 | Horizontal 放 `ToolbarRow` 右側；Sidebar 需外包 `Row` 壓縮網址列至 152px 或移往上方 `NavButton` 列破壞語意 |
| 既有測試與焦點環 | 不改 `Chrome::omnibox` 結構、`ime_area` 與 focus ring（`Omnibox` 仍自己畫 focus ring）；子按鈕消費點擊不觸發 `Omnibox` 聚焦 | 改變既有 `ToolbarRow`／`SidebarPanel` 子節點結構 |
| 實作細節 | 需於 `Omnibox` 加入 `trailing_inset` 調整 `text_area()` 與水平捲動寬度，清楚且局部 | 不改 `Omnibox`，但需改兩套版面容器 |
| 對照 Chromium | 與 Chrome `LocationBarView` 內的 `ContentSettingImageView`／`PageActionIconView` 一致 | 非主流瀏覽器作法 |

### 決定 3：浮動氣泡元件歸屬與雙版面定位

| 面向 | 方案 B（已採用）：擴充 `crates/ui` 支援 `Position::Absolute`，氣泡進 `Chrome` `ViewTree` | 方案 A：獨立於 `ViewTree`、仿 `PopupMenu` 由 `BrowserView` 手繪 `Layer::Picture` |
| --- | --- | --- |
| 元件複用與維護性 | 氣泡內直接用標準 `ui::Element`、Flex 排版、`ui::ScrollView`（捲動不重畫＋自動重算 hover）、共用 `TextContexts`、`BrowserTheme` 深淺色自動同步與 debug recording 檢查 | 氣泡內 radio、清單列、hover、滾輪與主題刷新全手刻；之後每增一個 Chrome 氣泡須重複實作 |
| `crates/ui` 改動量 | 約 60–80 行（`Node::absolute` + `LayoutContainingBlock` + `compute_oof_layout`），順帶解決 `crates/ui/README.md` 列明的 `position: absolute` 缺口 | 零改動 `crates/ui` |
| Z-order 與網頁嵌合 | 氣泡根設 `paints_to_layer() == true` 並加透明 `padding: 12px` 容納 `DrawShadow`，`BrowserView::update` 以既有 `tree.is_within` 抽到 `Layer::Surface` 與浮出 `Sidebar` 之上（與浮出 `Sidebar` 完全同一套機制） | 獨立 `LayerId(51)` 畫在最頂層 |
| 窄側邊欄相容性 | `Position::Absolute` 掛在 `Chrome` 根層級而非 `SidebarPanel` 內，寬 `320px` 可自由向右延伸蓋在網頁上；搭配 `sidebar_floats()` 維持 `true` 不縮回 | 同樣可向右延伸 |
| 長期底座價值 | 未來網址列自動完成、下載、書籤、權限氣泡全數直接複用 | 僅解決單一氣泡 |
| 對照 Chromium | 相當於 `//ui/views` 內建的 `BubbleDialogDelegateView` 元件體系 | 較接近低階手畫選單 |

### 決定 4：每頁保留上限、URL 安全過濾與自動化測試開關

| 面向 | 方案 A（已採用）：上限 25 筆 ＋ 入清單前過濾非法 URL ＋ `window block-popups=on|off` 情境開關 | 方案 B：較大上限，不加情境開關（僅在 `browser_view` 測試驗證） |
| --- | --- | --- |
| 記憶體與濫用防護 | 對齊 Chromium `kMaximumNumberOfPopups = 25`，惡意迴圈 `window.open` 不會膨脹記憶體與 UI 清單，另以計數提示剩餘被擋數 | 若不設小上限，惡意腳本易造成清單與渲染負擔 |
| 導覽安全性 | 入清單前即過 `page_may_navigate_to`（擋下 `about:crash`、`data:`、非法 `file:`，比照 `noopener` 路徑清空為 `about:blank`），不向使用者展示或事後重開危險 URL | 若延後到重開才擋，使用者會看到無效或誤導性 URL |
| 自動化與真視窗驗收 | 預設 `automation = true` 維持放行（WPT／wdspec 零回歸）；情境檔宣告 `window block-popups=on` 經內部 `Machopo.setBlockPopups` 命令開啟（不污染 `machopo --help` CLI），同時支援 headless 與 `--window` 真視窗截圖檢查 | 缺乏真視窗 `--window` 情境覆蓋 |

---

## 建議實作細節與幾何規格

### 1. `BlockedPopup` 與 `WebContents` API 草案

```rust
pub const MAX_BLOCKED_POPUPS: usize = 25;

#[derive(Debug, Clone)]
pub struct BlockedPopup {
    /// Display string shown in the bubble (sanitized target URL or `"about:blank"`).
    pub display_url: String,
    /// Pre-validated parameters ready for `BrowserView::open_from` on user click.
    pub open_params: OpenUrlParams,
}
```

- `WebContents` 新增方法：
  - `pub fn set_block_popups_override(&mut self, block: Option<bool>)`
  - `pub fn blocked_popups(&self) -> &[BlockedPopup]`
  - `pub fn blocked_popup_total(&self) -> u32`（本次文件期間累計被擋次數，飽和計數）
  - `pub fn popup_allowed_on_page(&self) -> bool`（本頁曾命中或手動設為允許，供 UI 維持允許態圖示）
  - `pub fn top_popup_permission_origin(&self) -> Option<String>`（頂層文件為 tuple origin 時回傳序列化 origin，例如 `https://example.com`；opaque 回 `None`）
  - `pub fn is_popup_allowed_for_top_origin(&self) -> bool`
  - `pub fn set_popup_allowed_for_top_origin(&mut self, allowed: bool)`（更新 `StoragePartition::content_settings()` 與 `popup_allowed_on_page`）
  - `pub fn take_blocked_popup(&mut self, index: usize) -> Option<OpenUrlParams>`

### 2. 圖示與氣泡視覺規格

- **圖示（`PopupBlockedButton`，`24×24` CSS px）**：
  - 外框：圓角矩形代表瀏覽器視窗（`14×11`，上緣標題橫線，線寬 `1.5`，顏色 `ColorToken::Icon`）。
  - 封鎖態（`PopupIndicator::Blocked`）：右下角加上小紅圓底＋白色 `×` 徽章（Light: `rgb(217, 48, 37)` Google Red 600；Dark: `rgb(242, 139, 130)` Google Red 300）。
  - 本頁已允許態（`PopupIndicator::Allowed`）：只畫乾淨視窗圖示（無紅叉）。
- **氣泡（`PopupBlockerBubble`，寬 `320px`、最大高 `320px`、圓角 `8px`、padding `12px`、外陰影擴張 `12px`）**：
  - 頂部標題列：粗體 `"Pop-ups blocked"`（或 `"Pop-ups allowed"`）與右側小關閉鈕 `×`。
  - （當 `top_origin.is_some()` 且採方案 A 時）兩列 radio 選項（每列高 `26px`）：
    - `Always allow pop-ups from <origin>`
    - `Continue blocking pop-ups from <origin>`
  - 分隔線 + 可捲動清單區（當 `!blocked_popups.is_empty()`）：
    - 每筆高 `28px`、滑過顯示 `BubbleRowHover`、文字以 `BubbleLink` 呈現並裁切＋淡出（或省略號）；點擊即開啟前景分頁並移除該筆。
    - 若 `blocked_popup_total > blocked_popups.len()`，底部加一行次要提示 `"+N more blocked"`。
  - 若使用者剛切為「一律允許」且清單清空：顯示提示 `"Pop-ups from <origin> are now allowed."`（仍可隨時切回「繼續封鎖」）。

### 3. `BrowserView` 關閉氣泡的完整檢查表

所有可能使錨點座標失效、所屬分頁改變或頁面內容換掉的入口皆呼叫 `close_popup_bubble()`：
1. `Escape` 鍵（氣泡開啟時於 `BrowserView::key()` 最前攔截）
2. 滑鼠點擊氣泡外部（若點在圖示按鈕 rect 內則關閉並吞掉事件避免 toggle 彈回）
3. `show_active_tab()`（切分頁）／`close_tab()`
4. `resize()`
5. `set_window_focused(false)`
6. `ToggleSidebar`、`ToggleSidebarCollapsed`、`set_ui_layout()`
7. 主框架 `DidCommitNavigation` 與主行程 `renderer_gone`（`on_contents_event` 偵測目前分頁 blocked 狀態被頁面重置）
8. `ShowPopupMenu`（開啟 `<select>` 下拉選單時互斥關閉氣泡；反過來開啟氣泡時亦呼叫 `close_popup()` 並 `chrome.blur_omnibox()`）
