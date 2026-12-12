// Writes the licenses of all libraries in the installers to a text file.
// Usage: node scripts/third-party-notices.mjs <output file>
// It needs the Cargo packages (cargo fetch) and ui/node_modules (npm ci).
// The list is for the platform of this computer, because the release workflow builds each installer on its platform.
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const output = process.argv[2];
if (!output) throw new Error("usage: node scripts/third-party-notices.mjs <output file>");
const run = (cmd, args) => execFileSync(cmd, args, { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 });

/** The license files in the directory of a package. */
function licenseTexts(dir) {
  return readdirSync(dir, { withFileTypes: true })
    .filter((f) => f.isFile() && /^(licen[cs]e|copying|notice|unlicense|copyright)/i.test(f.name) && !/\.(rs|js|json|toml|html)$/i.test(f.name))
    .map((f) => readFileSync(join(dir, f.name), "utf8").replace(/\r\n/g, "\n").trim())
    .filter(Boolean)
    .sort();
}

function cargoPackages() {
  const host = /^host: (.+)$/m.exec(run("rustc", ["-vV"]))[1].trim();
  const meta = JSON.parse(run("cargo", ["metadata", "--locked", "--format-version", "1", "--filter-platform", host]));
  const packages = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  // Follow only the normal dependencies. Build tools and test tools are not in the installers.
  const seen = new Set();
  const todo = meta.packages.filter((p) => ["tabellica", "tabellica-mcp"].includes(p.name) && p.source === null).map((p) => p.id);
  while (todo.length) {
    const id = todo.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const d of nodes.get(id).deps) if (d.dep_kinds.some((k) => k.kind === null)) todo.push(d.pkg);
  }
  return [...seen]
    .map((id) => packages.get(id))
    .filter((p) => p.source !== null)
    .map((p) => ({
      name: `${p.name} ${p.version}`,
      license: p.license ?? "see the license text",
      url: p.repository ?? `https://crates.io/crates/${p.name}`,
      authors: p.authors.map((a) => a.replace(/\s*<.*>/, "")).join(", "),
      texts: licenseTexts(dirname(p.manifest_path)),
    }));
}

function npmPackages() {
  const lock = JSON.parse(readFileSync(join(root, "ui/package-lock.json"), "utf8"));
  return Object.entries(lock.packages)
    .filter(([path, p]) => path && !p.dev && existsSync(join(root, "ui", path)))
    .map(([path]) => {
      const dir = join(root, "ui", path);
      const p = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
      const author = typeof p.author === "string" ? p.author : p.author?.name;
      return {
        name: `${p.name} ${p.version}`,
        license: typeof p.license === "string" ? p.license : (p.license?.type ?? "see the license text"),
        url: `https://www.npmjs.com/package/${p.name}`,
        authors: (author ?? "").replace(/\s*[<(].*/, ""),
        texts: licenseTexts(dir),
      };
    });
}

const unique = new Map([...cargoPackages(), ...npmPackages()].map((p) => [p.name, p]));
const all = [...unique.values()].sort((a, b) => (a.name < b.name ? -1 : 1));
const byText = new Map();
for (const p of all) for (const text of p.texts) byText.set(text, [...(byText.get(text) ?? []), p.name]);

const line = "=".repeat(80);
const out = [
  "THIRD-PARTY NOTICES FOR TABELLICA",
  "",
  "Tabellica contains the libraries in this list. Their source code is available at the given addresses.",
  "Tabellica also contains SQLite, which is in the public domain (https://www.sqlite.org/copyright.html).",
  "The license texts come after the list. A library without its own license file uses the standard text of its license.",
  "Tabellica itself has the MIT license.",
  "",
  ...all.map((p) => `${p.name}\n    License: ${p.license}${p.authors ? `\n    Authors: ${p.authors}` : ""}\n    ${p.url}`),
];
for (const [text, names] of byText) out.push("", line, `License text of: ${names.join(", ")}`, line, "", text);
writeFileSync(output, `${out.join("\n")}\n`);

const missing = all.filter((p) => !p.texts.length);
console.log(`${all.length} libraries, ${byText.size} license texts. Without a license file: ${missing.map((p) => `${p.name} (${p.license})`).join(", ") || "none"}`);
