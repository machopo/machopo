// What whoever broke V8 has: all of V8's sandbox to write, from this thread
// and another (`--sandbox-testing`). Random DOM calls on objects, strings and
// buffers whose fields in V8's heap are written over: no access may be
// outside of the sandbox (V8's crash filter tells).
const mem = new DataView(new Sandbox.MemoryView(0, 0x100000000));
const r32 = a => mem.getUint32(a, true), w32 = (a, v) => mem.setUint32(a, v >>> 0, true);
function rng(seed) { let s = seed >>> 0 || 1; return n => { s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0; return s % n; }; }
const addr = o => { try { return Sandbox.getAddressOf(o); } catch { return 0; } };
const size = a => { try { return Math.min(Sandbox.getSizeOfObjectAt(a), 256); } catch { return 0; } };
