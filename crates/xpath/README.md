# `xpath`

XPath 1.0 裡和 DOM 無關的部分，對應 Blink 的 `core/xml` 的 `xpath::Parser`、`xpath::Expression` 和 `xpath_functions.cc` 裡數字、字串的規則。不依賴 workspace 的其他 crate，純 safe Rust。沿著樹走、比對節點、排序在 `dom_api`（`xpath.rs`、`xpath/evaluate.rs`），名稱換成 DOM 的編號之後的樣子和結果的物件在 `dom`（`xpath.rs`）。

## 內容

- `Expression`：解析好的運算式。節點都在一個 `Vec`，用 `ExprId` 指；同一級的運算（`1 + 1 + …`、`a | b | …`、`a and b and …`）、路徑的步驟和連續的負號各是一串，不是一層包一層，所以遞迴多深只看括號、`[…]` 和函式的參數包了幾層。
  - `Expression::parse()` 解析並化簡：`//x` 變成一步的 `descendant::x`（後面的條件和位置無關時）、條件是固定的數字時（`[1]`）記成 `PredicateTest::At`，走到第幾個就可以停。`parse_unsimplified()` 照寫的樣子，debug build 用它比對化簡有沒有改變答案。
  - `names()`：名稱比對的清單，照出現的順序。前綴是哪個命名空間由呼叫端去問，填在自己的清單的同一個位置。
  - `type_of()`：每個運算式的型別在解析時就知道。型別不合的（`count(1)`、`1 | 2`）照 Blink 算到才是錯，`may_fail()` 說會不會。
- `MAX_DEPTH`：最多包 1,000 層，再多是 `SyntaxError`。計算和釋放不會用完 stack。
- `value` 的函式：`number_from_str`、`number_to_string`（照規範寫出全部位數，不用科學記號）、`round`、`substring`、`translate`、`normalize_space`、`is_language`……位置照 UTF-16 的 code unit 數（Blink 也是），但不把一個字元切成兩半。

## 改的時候

- 加一種化簡：`parser.rs` 在步驟和條件解析完時做，只在答案不變時做。`dom_api` 的 debug build 會拿不化簡的再算一次比對，`crates/dom_js/tests/it/xpath/` 有九百條 Chrome 的答案。
- 加一種包起來的語法：要算進深度（`parser.rs`），`dom_js` 的 `deep_expressions_fit_the_main_threads_stack` 加一條。

## 測試

```sh
cargo test -p xpath
cargo test -p dom_js --test it xpath
```
