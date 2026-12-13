// Uploads `mib` MiB from a worker, and says what the server answered.
onmessage = async event => {
  const body = new Uint8Array(event.data * (1 << 20));
  try {
    postMessage(await fetch('/sink', { method: 'POST', body }).then(response => response.text()));
  } catch (error) {
    postMessage('threw ' + error);
  }
};
