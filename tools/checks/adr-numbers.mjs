// ADR numbers are unique (docs/adr/README.md).
//
//   node tools/checks/adr-numbers.mjs
//
// Fails when two files under docs/adr/ start with the same four-digit number, as happens
// when two branches each add "the next" ADR. Only files named `NNNN-*.md` count.
import { readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

/** Numbers used by more than one ADR file, as `{ number, files }`, in number order. */
export function findDuplicateAdrNumbers(root) {
  // A folder that cannot be read must fail the check, not pass it.
  const names = readdirSync(join(root, "docs", "adr")).sort();
  const byNumber = new Map();
  for (const name of names) {
    const match = /^(\d{4})-.+\.md$/.exec(name);
    if (match) byNumber.set(match[1], [...(byNumber.get(match[1]) ?? []), name]);
  }
  return [...byNumber].filter(([, files]) => files.length > 1).map(([number, files]) => ({ number, files }));
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const duplicates = findDuplicateAdrNumbers(root);
  for (const { number, files } of duplicates) {
    const message = `ADR number ${number} is used by ${files.join(", ")}. Renumber the newer one and update its links. See docs/adr/README.md.`;
    console.error(process.env.GITHUB_ACTIONS === "true" ? `::error file=docs/adr/${files[0]}::${message}` : message);
  }
  if (duplicates.length === 0) console.log("Every ADR number is unique.");
  process.exitCode = duplicates.length === 0 ? 0 : 1;
}
