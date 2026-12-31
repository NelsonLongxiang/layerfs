// Assemble a local Windows installation from one locked Cargo build.
// node api/scripts/winfsp-stage.mjs <target/release> <new directory>
import { copyFileSync, constants, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { render } from "./node-types.mjs";

if (process.platform !== "win32" || process.arch !== "x64") {
  throw new Error("the WinFsp installation requires x64 Windows");
}
if (process.argv.length !== 4 || process.env.LAYERFS_NATIVE) {
  throw new Error("unset LAYERFS_NATIVE and run node winfsp-stage.mjs <target/release> <new directory>");
}
const artifacts = resolve(process.argv[2]);
const output = resolve(process.argv[3]);
const source = fileURLToPath(new URL("../node/", import.meta.url));
const manifest = JSON.parse(readFileSync(join(source, "package.json"), "utf8"));
if (manifest.name !== "@layerfs/node") throw new Error("unexpected Node package");
const bin = join(output, "bin");
const addon = join(output, "node_modules", "@layerfs", "node");
const copy = (from, to) => copyFileSync(from, to, constants.COPYFILE_EXCL);
mkdirSync(output);
mkdirSync(bin);
mkdirSync(join(addon, "src"), { recursive: true });
copy(join(artifacts, "layerfs.exe"), join(bin, "layerfs.exe"));
for (const destination of [bin, addon]) {
  copy(join(artifacts, "layerfs-service.exe"), join(destination, "layerfs-service.exe"));
}
copy(join(artifacts, "layerfs_node.dll"), join(addon, "layerfs.node"));
for (const file of readdirSync(join(source, "src"))) {
  if (file.endsWith(".js")) copy(join(source, "src", file), join(addon, "src", file));
}
for (const key of ["libc", "publishConfig", "scripts"]) delete manifest[key];
Object.assign(manifest, {
  os: ["win32"], cpu: ["x64"], private: true,
  description: "LayerFS local Windows SDK for WinFsp",
  files: ["src", "layerfs.node", "layerfs-service.exe", "LICENSE"],
});
copy(join(source, "LICENSE"), join(addon, "LICENSE"));
writeFileSync(join(addon, "package.json"), JSON.stringify(manifest, null, 2) + "\n", { flag: "wx" });
const { table } = await import(pathToFileURL(join(addon, "src", "index.js")).href);
writeFileSync(join(addon, "src", "index.d.ts"), render(table), { flag: "wx" });
console.log("Staged the Windows CLI and Node SDK in", output);
