// Regenerates Tern.icns from tern.svg: `node apps/desktop-gpui/packaging/icon/render.mjs` (after `vp i`).
import * as NodeChildProcess from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodeModule from "node:module";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";

const here = import.meta.dirname;
const svg = NodePath.join(here, "tern.svg");
// sharp is a dependency of the repo's scripts package, not hoisted to the root.
const sharp = NodeModule.createRequire(NodePath.join(here, "../../../../scripts/package.json"))(
  "sharp",
);

const work = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "tern-icon-"));
const iconset = NodePath.join(work, "Tern.iconset");
NodeFS.mkdirSync(iconset);
for (const size of [16, 32, 128, 256, 512]) {
  for (const scale of [1, 2]) {
    const name = scale === 1 ? `icon_${size}x${size}.png` : `icon_${size}x${size}@2x.png`;
    await sharp(svg, { density: 384 })
      .resize(size * scale, size * scale)
      .withMetadata({ density: 72 * scale })
      .png()
      .toFile(NodePath.join(iconset, name));
  }
}
await sharp(svg, { density: 384 })
  .resize(1024, 1024)
  .png()
  .toFile(NodePath.join(here, "tern-1024.png"));
// iconutil writes through the system temp dir, so run this outside an agent sandbox.
NodeChildProcess.execFileSync("iconutil", [
  "-c",
  "icns",
  iconset,
  "-o",
  NodePath.join(here, "Tern.icns"),
]);
NodeFS.rmSync(work, { recursive: true, force: true });
console.log(`wrote ${NodePath.join(here, "Tern.icns")}`);
