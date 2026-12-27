importScripts('attack.js');
// Writes fields and characters over and back while the page uses them.
onmessage = e => { const end = performance.now() + 60; while (performance.now() < end) for (const [at, was, v] of e.data) { w32(at, v); w32(at, was); } };
