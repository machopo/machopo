// Answers each message with how many it has had.
onconnect = event => {
  const port = event.ports[0];
  let got = 0;
  port.onmessage = () => port.postMessage(++got);
};
