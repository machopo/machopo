# ui

machopo 自己的 UI 框架：瀏覽器的分頁列、工具列、網址列是用它做的，但它不知道瀏覽器是什麼，不依賴瀏覽器的 crate（只依賴 `base`、`gfx`、`compositor_paint`、`text`、`taffy`，`python3 scripts/sanity.py deps` 檢查；renderer 那一側不能依賴它，`sanity.py boundary` 檢查）。位置相當於 Chromium 的 `//ui/views`，設計照 machopo 自己的目標比較（彈性、效能、成本、當成 GUI API 好不好用、好不好測、不靠 `Rc` / `RefCell`），Views 只是參考之一。瀏覽器用它的部分在 `shell` 的 `chrome.rs`。

## 怎麼運作

- **樹**：`ViewTree<A>` 把 view 存在一個 arena（`Vec`）裡，用帶世代的 id 指：`ViewId<T>` 拿到的就是 `T`（插入時就定了型別），`AnyViewId` 是不管型別的。拿掉的 view 的 id 查不到東西，那一格給新的 view 重用時也查不到。父、子、焦點、收住指標的 view 都只是 id。
- **App**：`A: App` 帶兩個型別：view 送出的訊息（`Message`）和畫的時候用的主題（`Theme`）。
- **排版**：每個節點有一個 taffy 的 `Style`。樹實作 taffy 的低階 trait（和 `layout` crate 的 `BoxTree` 同樣的做法）：有子節點的是 flex 或 grid 容器，沒有子節點的是葉子，由 view 的 `measure` 量；`position: absolute` 的節點透過 `LayoutContainingBlock` 交給最近的已定位祖先（或根節點）排在 in-flow 子節點之上，不影響周圍版面；結果在整棵樹上快取。bounds 是 f32 的 CSS px，相對於它的 containing block（in-flow 節點即父 view）。
- **畫**：每個 view 錄自己的 display list（自己的座標，不含子 view），留到它要求重畫或大小變了為止。整棵樹組成一個 layer（`Frame` 的第一個），附上變了的範圍：重畫的 view 的舊位置和新位置、搬動的 view 的兩個位置、拿掉和隱藏的 view 原本的位置，夾在 layer 裡。使用的一方交給 compositor，只重 raster 碰到的 tile。
- **捲動**：`View::scroll_offset` 回傳 `Some` 的 view（`ScrollView`）的子 view 畫在另一個 layer：layer 有內容的大小、畫在哪裡（樹的座標，已經扣掉位移）和裁切的範圍（那個 view 的範圍，再和外層的裁切取交集），變了的範圍算在那個 layer 自己的座標裡。捲動只改位移：沒有 view 重畫，只給一個新的 `Frame`，每個 layer 變了的範圍是空的。hit test、`absolute_bounds` 和事件的座標都扣掉位移。版面排完之後，大小或內容的大小變了的 view 收到 `on_layout`，`ScrollView` 在那裡把位移夾回範圍裡。
- **自己的 layer**：`View::paints_to_layer` 回傳 `true` 的 view 和它的子 view 畫在另一個 layer（它自己的大小和位置），使用的一方可以把它放在別的東西上面（瀏覽器把側邊欄和氣泡放在網頁上面）；`ViewTree::is_within` 判斷一個 layer 的 view 在不在它裡面。
- **事件**：指標給收住它的 view，或 hit test 找到的最深的 view，不處理（`Handled::No`）就往父 view 找；處理了按下的 view 收住指標，直到那個按鈕放開。滾輪（`PointerEvent::Wheel`，CSS px，正的往右、往下）一律給指標底下的 view，不管誰收住指標，往上找到能捲的 `ScrollView`（捲到底的不收，交給外層），捲完再算一次 hover。hover 的進出比較前後兩次指標下面的路徑（離開的從深到淺，進來的從淺到深）。按鍵和輸入法給有焦點的 view，同樣往上找。
- **焦點**：一次一個 view 有。`View::is_focusable` 回傳 `true` 的是 `Tab` 會停的；`View::cycles_focus` 回傳 `true` 的 view（對話框的卡片）把 `Tab` 留在自己裡面：沒有 view 要的 `Tab`、`Shift+Tab`，由樹把焦點移到最近的這種 view 裡的下一個、上一個，照畫的順序，過了頭尾就繞回去，隱藏的跳過。外面沒有這種 view 時 `Tab` 不處理，交給使用的一方（瀏覽器的網址列就是這樣把焦點交給網頁）。使用的一方也可以自己移：`ViewTree::advance_focus`、`set_focus`。
- **宣告式的一層**：app 從它的狀態描述 UI，是一棵 `Element` 的樹（每個節點是一種 view 的 Props、它的 `Style`，可以帶 key 和名字），交給 `ViewTree::describe`。比對前一次的描述：同一種 view、同一個 key（沒有 key 的照兄弟之間的位置）的留著，Props 不相等才呼叫它的 `set_props`，換了位置的搬過去；其他的建新的，或拿掉。名字在描述裡唯一，`find::<T>(名字)` 拿到帶型別的 id，給命令式的操作（讓網址列取得焦點）和測試用；`find_all::<T>()` 照畫的順序拿到某一種 view 的全部（瀏覽器用它收集網頁的位置）。用描述管理的子 view 不要再用 `append_child` 手動加。
- **訊息**：view 處理事件時 `ctx.submit(message)`，使用的一方在分派完之後 `take_messages()`，照順序處理。元件內部的狀態（編輯中的文字、hover 的樣子）留在 view 自己。
- **動畫**（`animation.rs`）：view 把要動的數字留成 `Animated`，用 `ctx.animate(&mut 值, 目標, 動作)` 送去目標；之後每一格收到 `on_animation_frame`，在裡面 `ctx.advance(&mut 值, step)`，有變就 `request_paint`。
  - 走法是彈簧，一種動作有一個時間長度：不會彈的（臨界阻尼，平常用這種）過了那麼久還剩 1.4%；`Motion::with_bounce` 的會衝過頭一點再回來（0.2 是 1.5%）。中途換目標時從當下的位置和速度接著走，不會跳。每一格照經過的時間直接算出位置，所以 60 和 120 Hz 走的路一樣，掉了幾格也不會走偏。
  - 動作分 `Motion::moves`（位置和大小，CSS px）、`Motion::scales`（畫的時候放大多少，1 是排版的大小）和 `Motion::fades`（透明度，0 到 1）；有哪些動作、各多久由 app 定。
  - 時間由使用的一方給：`wants_animation_frame` 是 `true` 時，在螢幕的下一格呼叫 `animation_frame(時間, 一格多長)` 再 `paint`；沒有東西在動時就不用再要。測試自己給時間，不等真的時間。
  - `set_animation_mode`：`Off`（預設，一格到位）、`Reduced`（只留淡入淡出，給請系統減少動態效果的使用者）、`Full`。
  - 樹的大小變了，或使用的一方呼叫 `finish_animations`（拖邊的時候）時，正在動的直接到結尾。
- **換位置**：`Element::animate_moves(動作)` 的 view 排到別的地方時，從現在畫在那裡的地方走過去，不是跳過去。排版照舊只算最後的位置，每一格不重新排版、也不重錄。
  - 第一次出現、從隱藏變成顯示、換到別的父 view 底下時直接在那裡；大小一律馬上換。
  - 外面的清單因為內容變少而捲回來時，從看到的地方接著走。只是捲動不算換位置。
  - 新的 view 加進一個本來就在的父 view 時收到 `on_added`，可以在那裡淡入自己；父 view 也是新的就沒有，整個清單剛出現時不會每一列都淡入。
- **進場和退場**（`transition.rs`）：`paints_to_layer` 的 view 用 `layer_transition` 說它的 layer 從哪裡進來、往哪裡離開（`LayerTransition`：往右的位移、縮放、透明度）。view 照樣馬上在或不在，樹只是把 layer 畫在別的地方：
  - 每一格只有 `FrameLayer::effect` 變，裡面的東西不重畫，變了的範圍是空的。使用的一方照它移動、縮放、淡化；同一個 `effect.view` 的 layer（它的和裡面會捲動的）要先合起來再一起淡。
  - 拿掉或隱藏的 view，樹留著它最後畫的樣子（`FrameLayer::leaving`）直到走完，排在樹的 layer 之後、其他的之前。這時 view 可能已經不在樹裡，`is_within` 查不到，疊在哪要先記著。它點不到，也沒有焦點。
  - 走到一半又出現的 view 從當下的位置和速度接回來。
  - 變的是別的東西、它只是跟著在或不在時（瀏覽器換版面時的側邊欄），先呼叫 `ViewTree::skip_transition`，下一次畫時它直接在或不在。
- **點到的是畫在那裡的**：換位置和進退場的途中，hit test 和事件的座標照現在畫的位置算；`absolute_bounds` 是排版的位置。東西可能自己移到不動的指標底下（`is_moving`），使用的一方要再送一次指標的位置，hover 才會跟上。
- **主題**：app 用 `tokens!` 宣告 token 的 enum，`TokenTable` 是每份主題的值（用 `match` 建，少一個 token 編不過）。
- **通用元件**（`controls.rs`）：
  - `Paragraph`：寬度多少就換成幾行的文字，`\n` 也換行。在字和字之間斷，一個字就比一行長時在字裡面斷，所以標題和說明都用它：翻譯過的句子長短不一，切掉的可能正是要緊的那幾個字。顏色是一般的或次要的（`color`）。每一段照開頭的字決定從左邊還是右邊開始。
  - `Separator`（分隔線）、`CloseButton`（`×`，點了送 Props 裡的訊息）。
  - `Button`：一行字，一般的有邊框，`prominent` 的填滿強調色。點它、或有焦點時按空白鍵，就送 Props 裡的訊息；`Enter` 在 macOS 上留給外面（對話框的預設動作），其他平台上也算按它（`mac`）。按住不放只算一次。點它不會拿走焦點。
  - `Checkbox`：方框和文字，放不下就換行，方框對齊第一行。點哪裡都算，有焦點時按空白鍵也是。勾了沒有是它自己的狀態，要用的時候問 `is_checked`。
  - `TextField`：一行文字的輸入框。內容是它自己的狀態，要用的時候問 `text`。拿到焦點時全選，用滑鼠點進來的則把游標放在點的地方；`Enter`、`Esc`、上下鍵、`Tab` 留給外面。
- **元件的顏色**：元件不認得 app 的 token，畫的時候用 `ControlTheme` 問主題每一種顏色（`ControlColor`），所以用到它們的 app 的主題要實作它。顏色不放在 Props：換主題只重畫，不重新描述。和瀏覽器無關的元件放這裡，瀏覽器自己的放 `shell`。
- **文字**：樹擁有一份 `TextContexts`（`text` 的字型和 shaping 快取），view 在量測、畫、處理事件時借；樹外面要畫字的也可以借（`ViewTree::text`）。建一份 `FontContext` 就重新掃一次系統字型，所以不要每個 view 各建一份。`TextContexts::lines` 把文字斷成行：每一行都從頭試，給人讀的長度夠用，不要拿來排整頁的文字。單行純文字編輯狀態在 `text_editor::SingleLineEditor`（游標、選取、視覺 Bidi 方向鍵與 IME preedit）。把鍵盤、滑鼠、剪貼簿和輸入法接到它上面、捲動和畫出來的是 `TextInput`：`TextField` 用它，外觀不一樣的輸入框（網址列）也用它，自己只決定外框和 `Enter`、`Esc` 這些鍵。 漢字的字形照語言不同：`ViewTree::set_language` 換語言，用系統給那種語言的字型，全部重新量、重新畫；view 自己留著的行到文字變了才換字型，所以最好在畫任何東西之前就設好。

## 用法

```rust
struct MyApp;
impl ui::App for MyApp {
    type Message = Command;
    type Theme = MyTheme;
}

let mut tree = ui::ViewTree::<MyApp>::new(MyTheme::light(), ui::TextContexts::new(false));
tree.set_size(SizeF::new(800.0, 40.0));

// 從狀態描述 UI；狀態變了就再描述一次，只有 Props 變了的 view 被碰到。
fn describe(state: &MyState) -> ui::Element<MyApp> {
    ui::Element::container()
        .style(Style { flex_direction: FlexDirection::Row, ..Style::default() })
        .child(ui::Element::new::<MyButton>(MyButtonProps { enabled: state.can_go_back }).name("back"))
}
tree.describe(describe(&state));
let back: ui::ViewId<MyButton> = tree.find("back").unwrap();

// 命令式地改（描述管不到的、view 自己的狀態）：view 自己判斷有沒有變，有變才要求重畫。
tree.update(back, |button, ctx| button.flash(ctx));

// 事件：座標是樹的 CSS px。
tree.pointer(PointerEvent::Down { position, button: PointerButton::Primary, click_count: 1, modifiers });
for message in tree.take_messages() { /* … */ }

// 畫：沒有變的時候是 None。
if let Some(frame) = tree.paint() { /* frame.layers[0].display_list、invalidation */ }
```

## 寫一個 view 的規則

- **改了畫出來的樣子就 `ctx.request_paint()`，改了影響大小的就 `ctx.request_layout()`**：事件處理和 `ViewTree::update` 拿到的是同一種 `EventCtx`。debug build 的每次 `paint` 都讓每個 view 重錄一次，和留著的比較，不一樣就 panic（`set_check_recordings` 可以關，只給數 paint 次數的測試用），所以漏了會在測試裡被抓到。
- **`paint` 只依賴 view 的狀態和 context**（大小、焦點、主題）：同樣的狀態要錄出同樣的 display list。可以在 paint 裡更新只為了畫的狀態（網址列捲動的位置），但重錄一次要得到一樣的結果。
- **畫的 op 帶它的範圍**（`push_op` 或 `push(op, Some(rect))`）：沒帶範圍的 op 可能畫在任何地方，那個 view 一變就整個 layer 重新 raster。
- **座標都是 view 自己的**：左上角是 (0, 0)，大小是 `ctx.size()`；畫到 bounds 外面（例如焦點的外框）也可以，範圍照實帶上。
- **給描述用的 view 實作 `Component`**：`Props`（`PartialEq`）、`create(props, ctx)`、`set_props(props, ctx)`。`set_props` 只在 Props 不相等時被呼叫，照樣要自己判斷畫出來的樣子有沒有變。
- **葉子實作 `measure`**；有子 view 的節點用 `Style` 決定怎麼排，不用 `measure`。
- **狀態當下就換，只有畫面慢慢跟上**：`Animated` 的值只拿來畫，能不能點、送什麼訊息看 view 自己的狀態。很快的時候改去近的目標會衝過頭一點，寬度和透明度這種有範圍的值在畫的時候夾住。
- 只想收子 view 的事件、自己不被點到的容器，`hit_test` 回傳 `false`（`Container` 就是）。

## 還沒有的

- 排版：block 的容器、自己寫排法的容器（排版時 view 要能叫子 view 排）。
- 動畫：排版的大小變了是一格跳過去（只有位置能慢慢走）；沒有自己的 layer 的 view 拿掉時馬上不見，不能退場。有 `layer_transition` 的 view 裡面不能再有一個。
- 畫在 `ScrollView` 或 `paints_to_layer` 的 view 之後、和它重疊的 view（後面的兄弟）在樹的 layer 裡，被它的 layer 蓋住。捲軸、平滑捲動、捲動的動畫。
- 無障礙、拖放。文字框的游標不會閃爍，沒有雙擊選詞、三擊全選、右鍵選單和復原。

## 測試

`cargo test -p ui`：描述（第一次建立、Props 相等不碰、新的 Props、有 key 的搬動、沒有 key 的照位置、換型別、拿掉、名字）、id 和世代、flex 的排版和要求重排、hit test、事件往上找、收住指標（連同那個 view 被拿掉時）、hover 的順序、焦點和按鍵、`Tab` 走訪（順序、繞回去、隱藏的、巢狀的、沒有地方停、帶修飾鍵的）、游標、只重畫變了的 view 和各種變了的範圍、debug build 的錄製檢查、token 表；文字斷行；通用元件（每種顏色、換主題、點擊、滑過和有焦點的樣子、按鍵照平台、文字框的編輯、剪貼簿、輸入法和捲動、多行文字）；捲動（滾輪捲到底交給外層、子 view 自己的 layer 和裁切、捲動不重畫、layer 裡的變了的範圍、hit test 和位置跟著位移、捲完的 hover、收住指標時的滾輪、內容變小時夾住、捲到看得到、巢狀的裁切和位移）；動畫（彈簧的位置、停在目標、中途換目標、60 和 120 Hz 一樣、時間倒退和隔很久、三種模式、每格只動一次、停了就不再要、view 在動時被拿掉、大小變了直接到結尾、會彈的）；換位置（不重錄、變了的範圍、點到的是畫在那裡的、中途又換、第一次出現和換父 view 的不算、三種模式、清單捲回來時接得上、`on_added`）；進場和退場（只有畫法變、留著最後的樣子到走完、點不到、點到的是畫在那裡的、走到一半接回來、三種模式、大小變了直接到結尾、只換 layer 的不算）。瀏覽器的 view 的測試在 `shell` 的 `chrome.rs`、`omnibox.rs`、`tab_strip.rs` 和整合測試的 `browser_view`。
