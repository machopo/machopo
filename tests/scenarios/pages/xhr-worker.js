const xhr = new XMLHttpRequest();
xhr.open("GET", "xhr-payload.txt", false);
xhr.send();
postMessage(`worker:${xhr.status}:${xhr.responseText}`);
