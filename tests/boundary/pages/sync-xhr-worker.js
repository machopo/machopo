// A synchronous XHR of `mib` MiB on this worker's thread: its status.
onmessage = event => {
  try {
    const xhr = new XMLHttpRequest();
    xhr.open('GET', '/big?mib=' + event.data, false);
    xhr.send();
    postMessage(String(xhr.status));
  } catch (error) {
    postMessage('threw ' + error);
  }
};
