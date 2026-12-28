# The macOS app's resources

`machopo.entitlements` is what `Machopo.app` is allowed beyond what the [hardened runtime](https://developer.apple.com/documentation/security/hardened-runtime) lets every program do. Apple checks a download only if its programs have that runtime, and it takes away the memory that a JIT writes its code to and runs it from. `scripts/dist.py` gives them to `codesign`, whoever it signs as.

- `com.apple.security.cs.allow-jit`: memory mapped with `MAP_JIT`, which is how V8 has its code. Without it, a page with a script crashes.
- `com.apple.security.cs.allow-unsigned-executable-memory`: other memory, made executable once it is written, which is how wasmtime has the code of wasm scripts. Without it, a page with one crashes.

An app has them for the whole of its executable, and machopo's browser, renderers and GPU process are one executable. `scripts/dist.py smoke` opens a page of each kind, so it fails without either.
