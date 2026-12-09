# RFC 0179 的進度：`XMLHttpRequest` 與 `<img crossorigin>`

- 開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：`<img crossorigin>`（CORS 載入、`ImageCacheKey`、per-request `origin_clean`、`relevant-mutations`） | 進行中 | — |
| 第 2 段：非同步 `XMLHttpRequest`（`Window`／`DedicatedWorker`／`SharedWorker`） | 待辦 | — |
| 第 3 段：同步 `XMLHttpRequest`、Basic Auth、`about:demo`／情境與收尾 | 待辦 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `<img crossorigin>` | `ImageCacheKey { url, cors, origin }` 隔離、per-request `origin_clean`、併發 `no-cors`/`cors` 回報配對與 `relevant-mutations` 去重 | 待第 1 段驗證 |
| `<img crossorigin>` | 跨源 `anonymous`／`use-credentials` 載入、`Sec-Fetch-Mode: cors`、canvas taint 與 `loading="lazy"` `crossorigin` 變更 | 待第 1 段驗證 |
| 非同步 `XMLHttpRequest` | 核心狀態機、events、headers、CORS preflight、`responseType` 與 worker 暴露 | 待第 2 段 |
| 同步 `XMLHttpRequest` | Worker 與 Window 同步 XHR、timeout、Basic Auth 與全站收斂 | 待第 3 段 |

## 做過的檢查

- 2026-12-09：草稿定案（確認 `S-A`、`SCOPE-A` 與第 1 段 `1A`/`2A`/`3A`），準備開始第 1 段。
