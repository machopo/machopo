// Answers a ping, and echoes what comes on a port it is sent.
onmessage = event => {
  if (event.data === 'ping') postMessage('pong');
  const port = event.ports && event.ports[0];
  if (port) port.onmessage = message => port.postMessage(message.data);
};
