import { STEP } from "./shared-worker-step.js";

let count = 0;
let clients = 0;
const ports = [];

function broadcast() {
  const text = `count=${count}, clients=${clients}`;
  for (const port of ports) {
    port.postMessage(text);
  }
}

self.onconnect = (event) => {
  const port = event.ports[0];
  clients += 1;
  ports.push(port);
  port.onmessage = (msg) => {
    if (msg.data === "inc") {
      count += STEP;
      broadcast();
    }
  };
  broadcast();
};
