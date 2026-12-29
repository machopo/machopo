// For webgl.html, in a page or a worker: a square that goes a little further each frame,
// `says` told each time how many were drawn.
function draws(canvas, says) {
  const gl = canvas.getContext("webgl2");
  let count = 0;
  gl.enable(gl.SCISSOR_TEST);
  const next = () => {
    const at = (count * 3) % 120;
    gl.scissor(0, 0, 160, 80);
    gl.clearColor(0.1, 0.2, 0.4, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.scissor(at, 20, 40, 40);
    gl.clearColor(1, 0.8, 0.2, 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    count += 1;
    says(count);
    requestAnimationFrame(next);
  };
  next();
}
if (!self.document) onmessage = event => draws(event.data.canvas, count => postMessage(count));
