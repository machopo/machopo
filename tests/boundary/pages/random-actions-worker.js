// Answers a ping, echoes what comes on a port (and nested transferred ports),
// and churns a WebSocket when asked.
let socket = null;
onmessage = event => {
  if (event.data === 'ping') postMessage('pong');
  if (event.data && typeof event.data === 'object' && 'ws' in event.data) {
    if (socket) socket.close();
    socket = new WebSocket('ws://' + location.host + '/ws?mib=0.001&count=' + event.data.ws);
    socket.onopen = () => {
      try { socket.send('hi'); } catch {}
    };
    socket.onmessage = () => {};
    socket.onerror = () => {};
  }
  const port = event.ports && event.ports[0];
  if (port) {
    port.onmessage = message => {
      const nested = message.ports && message.ports[0];
      if (nested) nested.postMessage('nested');
      port.postMessage(message.data);
    };
  }
};
