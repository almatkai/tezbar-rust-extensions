// Regenerate with node data/export-caniuse.cjs PATH_TO_EXTRACTED_CANIUSE_LITE_PACKAGE.
const fs = require("node:fs");
const path = require("node:path");
const source = path.resolve(process.argv[2]);
const { version } = require(path.join(source, "package.json"));
if (version !== "1.0.30001810") throw new Error("Use the pinned caniuse-lite version");
const { agents, features, feature } = require(path.join(source, "dist/unpacker/index.js"));
const agentList = Object.entries(agents).map(([id, agent]) => {
  const versions = agent.versions.filter(Boolean);
  return [id, agent.browser, versions.map(v => [v, agent.release_date[v] ?? null])];
});
const catalog = Object.entries(features).sort(([a], [b]) => a.localeCompare(b, "en")).map(([id, packed]) => {
  const { title, status, stats } = feature(packed);
  const support = agentList.map(([browser, , versions]) => versions.map(([v]) => {
    const flags = (stats[browser]?.[v] ?? "u").split(" ");
    if (flags.includes("x")) return "x";
    return flags.find(flag => ["y", "a", "n", "u", "p"].includes(flag)) ?? "u";
  }).join(""));
  return [id, title, status, support];
});
fs.writeFileSync(path.join(__dirname, "caniuse.json"),
  '{"agents":' + JSON.stringify(agentList) + ',"features":[\n' +
  catalog.map(item => JSON.stringify(item)).join(",\n") + "\n]}\n");
