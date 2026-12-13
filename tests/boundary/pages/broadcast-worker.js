// A receiver of the channel `boundary` in a worker.
const got = new BroadcastChannel('boundary-got');
new BroadcastChannel('boundary').onmessage = event => got.postMessage(event.data.byteLength);
got.postMessage('ready');
