import { readdirSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { join } from "node:path";

function findChecks(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap(entry => {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) return findChecks(path);
    return entry.isFile() && entry.name.endsWith(".check.ts") ? [path] : [];
  });
}

const files = findChecks("ui").sort();
const result = spawnSync(process.execPath, ["--test", "--experimental-transform-types", ...files], {
  stdio: "inherit",
});
if (result.error) throw result.error;
process.exit(result.status ?? 1);
