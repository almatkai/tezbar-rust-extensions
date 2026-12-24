import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [input, output] = process.argv.slice(2);
const load = async (name) => import(pathToFileURL(join(input, name + ".mjs")));
const save = (name, value) => writeFileSync(join(output, name + ".json"), JSON.stringify(value) + "\n");

const versions = {};
for (let version = 0; version <= 4; version++) {
  versions["v" + version] = (await load("v" + version + "-tailwind-css")).default;
}
save("tailwind-docs", versions);
const format = (part) => part.split("-").map((w) =>
  ["ui", "faq", "cta"].includes(w) ? w.toUpperCase() : w.charAt(0).toUpperCase() + w.slice(1)
).join(" ");
const { default: components } = await load("tailwind-ui");
save("tailwind-components", components.filter(({ loc }) => loc.startsWith("https://tailwindui.com/components"))
  .map(({ loc }) => {
    const [category, section, title] = loc.split("/").slice(-3).map(format);
    return { category, section, title, url: loc };
  }));

const { default: colors } = await load("colors");
const { converter, formatHex } = await load("culori");
const rgb = converter("rgb");
const hsl = converter("hsl");
const oklch = converter("oklch");
save("tailwind-colors", Object.fromEntries(Object.entries(colors).filter(([, shades]) => typeof shades === "object")
  .map(([name, shades]) => [name, Object.fromEntries(Object.entries(shades).map(([shade, value]) => {
    const { r, g, b } = rgb(value);
    const { h, s, l } = hsl(value);
    const o = oklch(value);
    return [shade, {
      hex: formatHex(value),
      rgb: "rgb(" + [r, g, b].map((v) => Math.round(v * 255)).join(",") + ")",
      hsl: "hsl(" + Math.round(h ?? 0) + "," + Math.round(s * 100) + "%," + Math.round(l * 100) + "%)",
      oklch: "oklch(" + +(o.l * 100).toFixed(2) + "% " + +o.c.toFixed(4) + " " + +(o.h ?? 0).toFixed(2) + ")",
    }];
  }))])));
