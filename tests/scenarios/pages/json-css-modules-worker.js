import cfg from "data:application/json,%7B%22name%22%3A%22machopo%22%2C%22count%22%3A42%7D" with { type: "json" };

(async () => {
  let cssErr = "none";
  try {
    await import("./json-css-modules-theme.css", { with: { type: "css" } });
  } catch (e) {
    cssErr = e.name;
  }
  self.postMessage(`${cfg.name}:${cfg.count}:${cssErr}`);
})();
