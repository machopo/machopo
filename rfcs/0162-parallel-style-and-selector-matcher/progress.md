# RFC 0162 的進度：統一 Bytecode Selector Matcher、Style 膠合層瘦身與按需 `FlatTree` 平行 Style 引擎

開始日期：2026-12-06
完成日期：2026-12-06（macOS 26.7.3，Apple M4 / arm64，`rustc 1.99.0`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：Walk／Cascade／動畫膠合層止血與低開銷 `recalc_style`（1A-a、1B-a） | 完成 | 2026-12-06 |
| 第 2 段：統一純 Safe Rust Bytecode Selector Matcher 與 `Walk::matching`／桶收集瘦身（2A-a、2B-a） | 完成 | 2026-12-06 |
| 第 3 段：`SelectorQuery` 全面加速（3A-a） | 完成 | 2026-12-06 |
| 第 4 段：`Sync` 底座、實例擁有 `StylePool` 與 Pass 1／Pass 2 解耦（4A-a、4B-a） | 完成 | 2026-12-06 |
| 第 5 段：按需輕量 `FlatTree`（SoA）＋ `rayon` 多核平行 Style ＋ 並發 L1/L2 雙表 MPC（5A-a、選項 A 微調） | 完成 | 2026-12-06 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| DOM 快篩位元與 `StyleRecalcRoot` | `Node::more` 新增 `HAS_ANIMATIONS`、`HAS_PSEUDO_ANIMATIONS`、`CHILD_HAS_EXPLICIT_INHERITANCE` 與 `Node::recalc: Cell<u8>`（嚴格維持 `size_of::<Node>() == 56`）；`dom` 零配置快路徑（`removed_since_styled`、`keep_detached_animations`、`forget_removed`、`clear_style_flags`、`shadow_pseudo_id`、`has_own_blocking_wheel_listener`、`is_slot`、`has_class_without_alloc`、`for_each_attribute_raw`、`has_any_attribute_fast`）；`DocumentData::style_recalc_root` LCA 追蹤、保守退回、批次異動早退與 `siblings_changed_under` 零祖先走訪快路徑，及 `Walk::recalc_root_ancestors`/`invalidate_from_root`/`restyle_from_root` 局部起動與 debug 全樹清零斷言 `assert_tree_style_clean` | `cargo test -p dom --test it -- style:: events:: ua_shadow::`、`cargo test -p style --test it recalc::` + debug build `HAS_ANIMATIONS`/`CHILD_HAS_EXPLICIT_INHERITANCE`/`assert_tree_style_clean` 全量斷言 |
| 動畫／transition 快路徑與 Walk 瘦身 | `css::interpolate` 編譯期常數 `PHYSICAL_ANIMATABLE_TABLE`、`for_each_longhand_of` 零配置展開與 `#[inline]` `diff_groups`/`style_group` 群組 `Arc::ptr_eq` 跳過；`animation::timing::milliseconds` 64-byte 堆疊緩衝與 `0.0` 早退；`ElementAnimations::style_change` 單筆／≤16 筆具名 `transition-property` 堆疊快路徑與線性去重；`animation_style::may_start_change` 早退、純 transition 堆疊快路徑與 `CssAnimations::style_change` 空清單早退；非 host／非 `<slot>` 直接子節點走訪（`invalidate_children_direct`/`restyle_children_direct`）、葉／單一非元素子節點跳過 `StyleBloom::push`/`pop`、`CHILD_HAS_EXPLICIT_INHERITANCE` 懶清除、文件層級活躍動畫旗標與 `&UrlContext` 借用 | `cargo test -p css --lib`、`cargo test -p animation --lib`、`cargo test -p animation --test it transitions::`、`cargo test -p style_resolver --lib animation_style::`、`cargo test -p style --test it -- animations:: recalc::` + debug build `diff_groups` 跳過屬性 `same_value` 斷言 |
| 統一 Bytecode Selector Matcher 與 `RuleIndex` | 純 Safe Rust `style::matcher`（`MatchElement`/`MatchSink` trait、12-byte `Op`、`Send + Sync` `BytecodeStore`、全部 30 種 `Component`（窮舉無 wildcard）與 24 種 `SimplePseudoClass`、interned 位址比對、quirks `:hover`/`:active`、DevTools 強制狀態、`:nth-*`/`of S`（含 O(1) `is_edge`）與 `:has()` 跨 `RuleIndex` `store_addr` 隔離快取、無遞迴貪婪 `Descendant` 與深層回溯、`DomMatchElement`/`DomSink` 批次 subject `state_dependencies` 寫回）；`RuleIndex` 24-byte `HotEntry`／20-byte `ColdEntry` 冷熱分離、`attrs`（`attr_bits`＋UA 三屬性快濾）、`marker`（延後至 `display: list-item`）與 `selection` 專桶、`:is()` 標籤聯集與 `:link`/`:any-link` 展開、頂層不可達 `:visited` 剪枝、`eval_covered` 全分支零 fallback、`SkipKey` 跳首指令與精確互斥 `COLD_MULTI_SELECTOR` | `cargo test -p style --lib -- matcher:: rule_index::`、`cargo test -p style --test it -- matching:: explain::`（`fallback_selectors_for_testing() == 0`）+ debug build 與 `selectors::matching::matches_selector` 逐筆交叉斷言 |
| `SelectorQuery` 全面加速 | 全面切入統一 `BytecodeStore`＋`NoopSink`（預編譯非 pseudo-element 選擇器並 pin 字串位址，免建 `SelectorCaches`/`MatchingContext` 與 `&mut dyn FnMut`）；全 pseudo-element 清單 O(1) 短路；修正 quirks mode `query_first("#id")` 大小寫 bug；單 compound 零配置 `walk_single_compound`、多 compound `SmallVec`、非元素跳過 `first_child`、`Compound` interned 位址與 `has_class_without_alloc` 不物化 `CLASSES_STALE` `ClassList`；一般走樹以 subject `list_bloom` 交集剪枝、`matches`/`closest` 單 compound 快路徑 | `cargo test -p dom --test it style::has_class_without_alloc`、`cargo test -p style --test it query::`（`fallback_matches_for_testing() == 0`）+ debug build `StyleElement::verify_only` 交叉核對 |
| `Sync` 底座、`StylePool` 與 Pass 1／Pass 2 解耦 | `dom::names::Arc<NameSnapshot>`（`Send + Sync`、惰性失效重建）；`PinnedRuleIndex { Arc<RuleIndex>, Rc<[DomString]> }`；`WholeElementPresentationCache` 改 `Box<str>`＋`SvgHintTable` 預建＋無鎖唯讀 `get_readonly`；移除 `RefCell<MatchedPropertiesCache>` 並補齊 MPC／`PresentationAttributeCache` 無鎖唯讀查詢與 L1/L2 合併；實例擁有惰性 `StylePool`（8 MiB stack、預設總執行緒 `(cores / 2).clamp(1, 4)` 建 `N - 1` 條 `StyleWorker`、`<= 1` 永不開執行緒、零全域靜態 pool、`RendererFlags::num_style_threads` 與 `--num-style-threads N`）；`StyleFlags::LOCAL_STYLE_RECALC` 拆分 Pass 1（`invalidate_*`，`force` 或乾淨 `StyleRecalcRoot` O(1) 跳過，slotted 與 `<slot>` `::slotted()` 前移）與 Pass 2（純 `restyle_*`，徹底移除尾端二次走樹） | `cargo test -p dom --lib names::`、`cargo test -p style_resolver --lib -- hints:: cascade::`、`cargo test -p style --lib -- hints:: rule_index:: pool::`、`cargo test -p style --test it -- recalc:: invalidation:: shadow::`、`cargo test -p shell --bin machopo` + `sanity.py boundary`／`unsafe` |
| 按需 `FlatTree` 多核平行 Style 與並發 L1/L2 快取 | 可重用純 safe Rust SoA `FlatTreeArena`（`Send + Sync`、零 TLS、`shrink_if_large` 上限）＋有界 `reaches_parallel_threshold`（預設 `384`，`ThresholdProbe` 跳過委派容器並保留非動畫子樹平行機會）；祖先 context 前綴（含 `Features::ancestor_positional`/`ancestor_sibling_or_type` 至多 512 兄弟與任意 HTML `<table>` 屬性）與 `has_class_attr` 閘門；`pool.in_place_scope`＋共享 `Mutex<Vec<SiblingChunk>>` 動態工作竊取（`WORK_UNIT = 32`、`PARALLEL_SPLIT_MIN = 64`，`CrRendererMain` 直接參與 chunk 0，單一大子樹脊柱原地降層免喚醒）；每執行緒獨立 `Mutex<WorkerScratch>`（LCA `StyleBloom`、`64`-set L1 MPC 配 `hit_ways`＋`merge_hot_from`、惰性 `64`-set SVG L1）、`FlatMatchElement`/`FlatSink`（先讀後 `fetch_or` 原子旗標）與 `cascade_blocks_l1_l2`/`extend_declarations_l1_l2`；Phase 3 確定性寫回、inline 委派與 debug `verify_parallel_styled` 逐筆交叉核對 | `cargo test -p dom --test it style::for_each_attribute_raw`、`cargo test -p style_resolver --lib -- cascade:: hints::`、`cargo test -p style --test it parallel::`（8 組 4-thread vs single-thread 逐位元等價測試）、reftest（預設多執行緒＋debug `verify_parallel_styled`）與 WPT |

## 做過的檢查

以下均於 2026-12-06 在 macOS 26.7.3（Apple M4 / arm64，AC 供電，`rust-toolchain.toml` 釘住之 `rustc 1.99.0`）執行：

- **核心結構大小與關鍵參數**：
  - 由編譯期斷言或單元測試鎖定：`size_of::<dom::Node>() == 56`（含新增 `recalc: Cell<u8>`，55 B 欄位、零膨脹）、`size_of::<style::matcher::Op>() == 12`、`HotEntry` 24 B / `ColdEntry` 20 B；另有 16-byte `Copy` 介面型別 `DomMatchElement` / `FlatMatchElement`。
  - 平行排程與快取參數：`MAX_AUTO_STYLE_THREADS = 4`（`(cores / 2).clamp(1, 4)`，建 `N - 1` 條 8 MiB stack `StyleWorker`）、`DEFAULT_PARALLEL_THRESHOLD = 384`、`PARALLEL_SPLIT_MIN = 64`、`WORK_UNIT = 32`、`L1_MPC_SETS = 64`、`HIT_TRACK_MAX_SETS = 128`。
- **Mutation test（合計 193 / 193 抓到，100%，0 missed、0 build failed、0 等價，原檔均已還原；5 份 spec 於 RFC 完成時依規範刪除，留存於 git 歷史）**：
  - `stage1-mutants.toml`：**61 / 61**（首輪 48 條抓 45，補齊 `transition: all` 已完成項擋重啟、`sync_animation_flags` 於 target 清空而 `moved_on` 為真、`try_recalc_from_root` 獨立兄弟傳播 3 項測試並將 `PHYSICAL_ANIMATABLE_TABLE` 改純編譯期 `const` 後 48/48；第 1 段效能微調後擴至 61 條，補齊 `transition: all` 正 duration 等量負 delay 與 shadow host 跨 `<slot>` 移除兄弟 2 項測試後 61/61）。
  - `stage2-mutants.toml`：**44 / 44**（首輪 43 條抓 36，補齊兩張獨立大 `<style>` 的 `store_addr` 隔離、quirks `#MyId.on` 負例與 `subject_bloom` 飽和、`.a1 > .b1 > .c1 .d1` 深層回溯、`match_nth_inner` flags 4 項測試，並刪除 parser 已保證不可達之死碼 `component_matches_for_stateless_pseudo_element` 後 44/44）。
  - `stage3-mutants.toml`：**21 / 21**（首輪 21 條抓 15，補齊 `matches`/`closest` 單 compound 負例、逃逸空白 class、`list_bloom` 多分支不交集防 32-bit 偶發碰撞 4 項測試，並將 2 條與迴圈內檢查等價之 root-only 早退 mutant 換成子節點 bloom 剪枝與 `matched_above` 後 21/21）。
  - `stage4-mutants.toml`：**29 / 29**（首輪 29 條抓 27，補齊 `PresentationAttributeCache::get_readonly` 與 `MatchedPropertiesCache::find_hashed_readonly` 同 set 雜湊碰撞負例後 29/29）。
  - `stage5-mutants.toml`：**38 / 38**（首輪 33 條抓 29，補齊獨立 `header + main .item`、quirks 祖先 `#MyMain .item`/`.MyWrap .item` 與平行 pass 後立即 `set_viewport` 後 33/33；選項 A 微調後新增 `merge_hot_from`、`hit_ways` 重設、`skipped_light_delegate` 與 `has_class_attr` 擴至 38/38）。
- **實作期間抓到並修掉的問題與微調**：
  - 第 1 段：`PHYSICAL_ANIMATABLE_TABLE` 改為純編譯期 `const` 通過 `sanity.py boundary`；首輪 Speedometer 3.1 與 `--sample` 揭露 `TodoMVC-jQuery` `replace_all` 重複 LCA 更新及 `NewsSite-Nuxt` 具名 `transition-property` 配置，補上 `OWN_DIRTY_STYLE_MASK`/`siblings_changed_under` 與零配置 `for_each_longhand_of`/`ElementAnimations::style_change` 堆疊快路徑，對 `main` 幾何平均由 `0.993` 推進至 `0.985`。
  - 第 3 段：修正 quirks mode 下 `query_first("#id")` 誤走區分大小寫 `element_by_id` 的既有 bug。
  - 第 4 段：確認 `Node::flags` 32 bit 已滿（bit 29 為 `mutation::HAS_OBSERVERS`），改於 `Node` 原有 2-byte padding 增設 `recalc: Cell<u8>`，嚴格維持 `Node` 56 B。
  - 第 5 段：初版實測（對第 4 段 `e60690f1` 為 `1.004` / +0.4%，Complex-DOM renderer 峰值 +15–29 MB）由 `samply` 定位 4 項根因：(1) `NewsSite-Nuxt` `1.21 ms/iter` 進平行後退回動畫委派、(2) `pool.install` 主執行緒空等 `__psynch_cvwait` 且 M4 7 條 worker 落 3 顆 E-core 拖尾並增 ~28 MB mimalloc segment、(3) `React-Stockcharts-SVG` `merge_from` 拷貝一次性 SVG 幾何花 `0.49 ms/iter` 並驅逐 L2、(4) `DEFAULT_PARALLEL_THRESHOLD = 128` 過低。以選項 A（`in_place_scope`＋共享 `Mutex<Vec<SiblingChunk>>`、`(cores / 2).clamp(1, 4)` 建 `N - 1` 條 worker、`DEFAULT_PARALLEL_THRESHOLD = 384`、`PARALLEL_SPLIT_MIN = 64`、`ThresholdProbe` 跳過委派容器並保留非動畫子樹、`has_class_attr`、64-set L1 MPC＋`hit_ways`/`merge_hot_from`）修正後對第 4 段翻正至 `0.995`（−0.5%）並徹底消除記憶體暴增。
  - Workspace 高併發測試期間觀測到 2 筆與 style 無關之既有時序 flake：`ipc::inherited_pipe::children_started_at_once_each_have_their_own_ends_alone`（重跑 `ipc` 135/135 全過）與 `shell::webdriver::frames_of_another_site_are_worked_in`（無背景編譯負載下單獨連跑 3/3 通過）。
- **目標 Reftest、WPT 與 `blink-perf`（各階段驗證，全數 0 unexpected）**：
  - Reftest（`--processes 6`，`cascade invalidation shadow generated`）：第 1、2、4、5 段皆 **33 / 33** 通過（第 5 段於預設多執行緒 `StylePool`＋debug `verify_parallel_styled` 開啟下執行）。
  - WPT（`--processes 6`）：
    - 第 1 段 `css/css-transitions css/css-animations css/css-shadow css/selectors/invalidation`：**5,673 checks**（565 tests / 5,108 subtests；expected 5,625、skipped 48、0 unexpected）；
    - 第 2 段 `css/selectors css/css-shadow css/css-pseudo` **1,295 checks**（504 tests / 791 subtests；expected 1,247、skipped 48、0 unexpected）與 `css/css-lists` **1,196 checks**（224 tests / 972 subtests；expected 1,192、skipped 4、0 unexpected）；
    - 第 3 段 `dom/nodes css/selectors`：**15,910 checks**（531 tests / 15,379 subtests；expected 15,882、skipped 28、0 unexpected）；
    - 第 4 段 `css/selectors/invalidation css/css-shadow`：**474 checks**（216 tests / 258 subtests；expected 426、skipped 48、0 unexpected）；
    - 第 5 段 `css/selectors css/css-shadow css/css-pseudo css/css-transitions svg`：**7,731 checks**（755 tests / 6,976 subtests；expected 7,683、skipped 48、0 unexpected）。
  - `blink-perf css/`（`css/PseudoClassSelectors.html`，第 5 段 vs 第 4 段 `e60690f1`）：`15,096 → 15,110 runs/s`（小樹未達門檻，單核零退步）。
- **Speedometer 3.1 與 `samply` 實測（Apple M4、AC 供電、`--runs 3` 交錯、10 iters）**：

| 比較區間 | 20 套件幾何平均 | 主要時間、剖面與 Renderer 記憶體變化 |
| --- | --- | --- |
| 第 1 段微調 `2a695832` vs `main` `af82e6f4` | **`0.985`（−1.5%）** | 17 進步、3 持平、0 退步；`NewsSite-Nuxt` −4.3%、`TodoMVC-Vue` −3.5%、`Svelte` −3.3%、`Preact` −3.1%、`React-Redux` −2.8%、`NewsSite-Next` −2.5%；記憶體 −2.2% 至 +2.4% |
| 第 2 段 `473fd51a` vs 第 1 段 `2a695832` | **`0.982`（−1.8%）** | 18 進步、2 持平、0 實質退步；`Svelte` −5.3%、`Lit` −3.9%、`Preact` −3.7%、`Vue` −2.8%、`WebComponents` −2.4%、`NewsSite-Nuxt` −2.2%、`NewsSite-Next` −2.0% |
| 第 1–3 段單核半場 `e97defad` vs `main` `af82e6f4` | **`0.970`（−3.0%）** | 全 20 套件 19 進步、1 持平、0 退步；`samply` 3-run 剖面 `recalc_style` `44.80 → 34.20 ms/iter`（**−23.7%**：matching −50.0%、animations/transitions −60.6%、bucket/collect −18.5%、walk/glue −16.2%、`_platform_memcmp` 歸零），`SelectorQuery` `9.69 → 8.41 ms/iter`（**−13.3%**：`jQuery` −49%、`WebComponents` −86%） |
| 第 5 段選項 A `09b5b35a` vs 第 4 段 `e60690f1` | **`0.995`（−0.5%）** | 由初版 `1.004` 翻正並消除 Complex-DOM +15–29 MB 記憶體暴增（−5.1% 至 +5.8%）；`Charts-observable-plot` **−3.8%**（`23.9 → 23.0 ms`）、`Angular` −1.9%、`Svelte` −1.4%、`React-Redux` −1.3%、`Preact` −1.3%、`React-Stockcharts-SVG` −0.5%、`NewsSite-Nuxt` +0.3%；僅 `NewsSite-Next` +2.3% |
| **全 5 段累計 `09b5b35a` vs `main` `af82e6f4`** | **`0.964`（−3.6%）** | 20 套件總和 **`568.3 → 551.2 ms`（−17.1 ms / −3.01%）**，18 進步、2 持平、0 實質退步，峰值記憶體 −6.6% 至 +7.6%：`Svelte` **−9.2%**、`Preact` **−7.3%**、`Charts-observable-plot` **−6.9%**（初版 `samply` `recalc_style` 單套件已 −54.0%）、`NewsSite-Nuxt` **−6.2%**、`Lit` **−5.6%**、`NewsSite-Next` **−5.2%**、`Vue` **−5.2%**、`Backbone` −4.5%、`Angular` −3.5%（記憶體 −5.9%）、`React-Complex-DOM` −3.2%、`WebComponents` −3.1%、`ES6-Webpack` −2.5%、`Perf-Dashboard` −2.5%、`React-Stockcharts-SVG` −2.0%、`Editor-TipTap` −1.6%（記憶體 −6.6%）、`jQuery` −1.4%、`React-Redux` −1.2% |

- **最終全工作區驗證（2026-12-06，收尾後於 macOS 26.7.3，Apple M4，`rustc 1.99.0`）**：
  - `python3 scripts/sanity.py` 全部 7 項通過（`deps`、`spans`、`boundary`、`unsafe`、`tests`、`numerics`、`docs`：540 docs 通過）。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（0 警告）皆通過。
  - `cargo test --workspace --no-fail-fast`：**63 個 test suite、6,212 passed、0 failed、1 ignored**（全程開啟 debug build 的統一 bytecode 交叉核對、`StyleRecalcRoot` 全樹清零、Pass 1／Pass 2 唯讀驗證、`diff_groups` 跳過核對、MPC full／partial hit 與 `verify_parallel_styled` 逐筆核對）。
