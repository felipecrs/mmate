// Windows lets a running program be renamed but not replaced, so `cargo install` fails while a router
// or an editor's `mmate attach` runs from ~/.cargo/bin. Move the old binary aside first, as `install`
// does for the shim (docs/adr/0006). The router sees the new file and takes over.
import { existsSync, renameSync, rmSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";

const root = process.env.CARGO_INSTALL_ROOT ?? process.env.CARGO_HOME ?? join(homedir(), ".cargo");
const binary = join(root, "bin", process.platform === "win32" ? "mmate.exe" : "mmate");

if (existsSync(binary)) {
  // An earlier aside that is still running cannot be removed: take the next free name.
  const aside = (n = 0): string => {
    const path = n === 0 ? `${binary}.old` : `${binary}.old.${n}`;
    try {
      rmSync(path, { force: true });
      return path;
    } catch {
      return aside(n + 1);
    }
  };
  renameSync(binary, aside());
}
