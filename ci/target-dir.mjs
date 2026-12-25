// Prints the folder cargo builds this workspace into. A
// linked worktree shares the main checkout's (tools/worktree-setup.sh).
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const metadata = execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
  cwd: root,
  encoding: "utf8",
  maxBuffer: 1 << 26,
});
console.log(JSON.parse(metadata).target_directory.replaceAll("\\", "/"));
