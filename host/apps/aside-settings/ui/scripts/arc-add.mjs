// Copies Arc UI (https://uiarc.dev, MIT) components into src/ - the same thing
// `npx shadcn add https://uiarc.dev/r/<name>.json` does, without needing a shadcn/Tailwind setup.
// Usage: node scripts/arc-add.mjs switch button ...   (then `npm install` the printed deps)
import { mkdir, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";

const root = new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const seen = new Set();
const deps = new Set();

function targetPath(file) {
  const t = file.target || file.path;
  // "@components/arc/x.tsx" -> src/components/arc/x.tsx ; "@/..." -> src/...
  const p = t.replace(/^@components\//, "src/components/").replace(/^@\//, "src/").replace(/^registry\//, "src/registry/");
  return join(root, p);
}

async function add(ref) {
  const url = ref.startsWith("http") ? ref : `https://uiarc.dev/r/${ref}.json`;
  if (seen.has(url)) return;
  seen.add(url);
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  const item = await res.json();
  for (const d of item.dependencies ?? []) deps.add(d);
  for (const f of item.files ?? []) {
    const out = targetPath(f);
    await mkdir(dirname(out), { recursive: true });
    await writeFile(out, f.content);
    console.log(`  ${item.name}: ${out.slice(root.length)}`);
  }
  for (const r of item.registryDependencies ?? []) await add(r);
}

for (const name of process.argv.slice(2)) await add(name);
console.log(`\nnpm dependencies: ${[...deps].join(" ") || "(none)"}`);
