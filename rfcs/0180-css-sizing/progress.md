# RFC 0180 的進度：CSS Sizing（Intrinsic／`stretch` 關鍵字、`aspect-ratio` 與 `contain-intrinsic-size`）

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 0 步（前置）：升級 `../third_party/taffy` fork 至上游 `6d53ad8f15`（2026-12-08） | 待辦 | |
| 第 1 段：Sizing 關鍵字（`min-content`、`max-content`、`fit-content`、`fit-content(<lp>)`、`stretch` 與 `-webkit-*`） | 待辦 | |
| 第 2 段：`aspect-ratio` | 待辦 | |
| 第 3 段：`contain-intrinsic-size` 與收尾 | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| （尚未開始實作） | |

## 做過的檢查

- 2026-12-09：完成現況盤點、上游 `DioxusLabs/taffy` commit 比對（`4aca4f4933..6d53ad8f15`，30 commits）、Chromium `main` Blink 原始碼核對（`length.h`、`css_parsing_utils.cc`、`style_builder_converter.cc`）與 `1A`/`2C`/`3A`/`4C` 設計確認。
