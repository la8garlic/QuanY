import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";

const metadata = JSON.parse(execFileSync("cargo", ["metadata", "--locked", "--no-deps", "--format-version", "1"], { encoding: "utf8" }));
mkdirSync("release/portable", { recursive: true });
const exe = join(metadata.target_directory, "release", "quany.exe");
const target = "release/portable/QuanY.exe";
copyFileSync(exe, target);
console.log("已生成 " + target);
