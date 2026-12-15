// A shared worker that fetches, one after the other, until its process's
// rings run out, and keeps the answers unread: it tells each client how
// many it kept and how many failed once it is done.
const other = 'http://' + (location.hostname === 'localhost' ? '127.0.0.1' : 'localhost') + ':' + location.port;
const kept = [];
let failed = 0;
const holding = (async () => {
  for (let i = 0; i < 520; i++) {
    try {
      kept.push(await fetch(other + '/big?mib=0.001&gzip&n=holder' + i));
    } catch (error) {
      failed++;
    }
  }
})();
onconnect = event => {
  const port = event.ports[0];
  holding.then(() => port.postMessage(kept.length + ' ' + failed));
};
