// The rows of the page, each a kind of what is mixed; made by a script as they
// are the same for each mode.
const modes = ["multiply", "screen", "overlay", "darken", "lighten", "color-dodge", "color-burn",
  "hard-light", "soft-light", "difference", "exclusion", "hue", "saturation", "color",
  "luminosity", "plus-lighter"];
// Those that don't divide: of what is mixed already, a level or two apart.
const steady = ["multiply", "screen", "darken", "lighten", "difference", "exclusion",
  "soft-light", "plus-lighter"];
const under = "<div class=s><div></div></div>";
const cell = (group, inner) => `<div class="cell ${group}">${under}${inner}</div>`;
const mixed = (mode, kind = "", inner = "") =>
  `<div class="m ${kind}" style="mix-blend-mode: ${mode}">${inner}</div>`;
document.body.innerHTML = [
  ...modes.map((mode) => cell("", mixed(mode))),
  ...modes.map((mode) => cell("isolated", mixed(mode))),
  ...modes.slice(0, 8).map((mode) => cell("isolated", mixed(mode, "filtered"))),
  ...modes.slice(8).map((mode) => cell("", mixed(mode, "path", under))),
  ...steady.map((mode, i) => cell("isolated",
    mixed(mode, "", under + mixed(modes[i + 8])))),
].join("");
