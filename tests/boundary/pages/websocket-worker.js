// Opens WebSockets and closes them a moment later, until it is ended.
const open = () => {
  const socket = new WebSocket('ws://' + location.host + '/ws?count=0&n=' + Math.random());
  setTimeout(() => { try { socket.close(); } catch {} }, Math.random() * 4);
};
open();
open();
setInterval(open, 1);
postMessage('started');
