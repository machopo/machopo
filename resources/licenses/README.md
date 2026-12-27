# Licenses that machopo's dependencies don't bring themselves

What people download has the license of everything in it (`scripts/licenses.py`, which `scripts/dist.py package` calls). Almost all are read from the crates and libraries as they are built. Kept here is what none of them has:

| Folder | What | From |
| --- | --- | --- |
| `v8/` | The licenses of V8 and of what it is built with: the prebuilt library has none. `VERSION` is the version of the `v8` crate they were read for | The submodules of our [rusty_v8](https://github.com/wusyong/rusty_v8), at the commits its release was built from. After another V8, `python3 scripts/licenses.py v8` reads them again; until then no download is packed |
| `spdx/` | One text for each license that some crate names in its `Cargo.toml` without a file of it. `<copyright holders>` becomes the crate's authors | [spdx/license-list-data](https://github.com/spdx/license-list-data), without the year; `Apache-2.0 WITH LLVM-exception` is wasmtime's `LICENSE` |

The files are as they were found, but for line ends and spaces at the end of a line.
