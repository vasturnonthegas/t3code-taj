#!/usr/bin/env bash
# Builds Tern.app (and with --dmg a disk image) with its own server runtime in
# Contents/Resources/t3-runtime. Run from anywhere after `vp i`; see README "Packaging".
#
# Env: TERN_SIGN_IDENTITY  codesign identity (default "-" = ad hoc). A Developer ID also turns
#                          on the hardened runtime and signs the runtime with the same identity.
#      TERN_OUT_DIR        output directory (default apps/desktop-gpui/target/release/bundle).
set -euo pipefail

dmg=false
for arg in "$@"; do
  case "$arg" in
    --dmg) dmg=true ;;
    *) echo "usage: $0 [--dmg]" >&2; exit 64 ;;
  esac
done

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
workspace="$(dirname "$here")"
repo="$(cd "$workspace/../.." && pwd)"
out="${TERN_OUT_DIR:-$workspace/target/release/bundle}"
identity="${TERN_SIGN_IDENTITY:--}"
step() { printf '\n==> %s\n' "$*"; }

[[ "$(uname -s)" == Darwin ]] || { echo "build-macos.sh runs on macOS only" >&2; exit 1; }
# The release workflow builds no macOS x64 server executable; Intel Macs are not supported yet.
[[ "$(uname -m)" == arm64 ]] || { echo "only Apple Silicon (arm64) is supported" >&2; exit 1; }
want_node="$(node -p "require('$repo/package.json').engines.node")"
have_node="$(node -p 'process.versions.node')"
# The server executable embeds the Node that builds it, so it must be the pinned one.
[[ "$have_node" == "$want_node" ]] || {
  echo "node $have_node on PATH; the server runtime needs exactly $want_node" >&2
  exit 1
}
command -v vp >/dev/null || { echo "vp not on PATH (see docs/operations/00_development.md)" >&2; exit 1; }

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$workspace/Cargo.toml" | head -n 1)"
server_version="$(node -p "require('$repo/apps/server/package.json').version")"
stage="$out/.stage"
app="$out/Tern.app"
rm -rf "$stage" "$app"
mkdir -p "$stage/resource-monitor/darwin-arm64" "$stage/cli"

step "Server and web bundle"
(cd "$repo" && vp run --filter t3 build)

step "Resource monitor"
(cd "$repo" && cargo build --locked --release --manifest-path native/resource-monitor/Cargo.toml)
cp "$repo/native/resource-monitor/target/release/t3-resource-monitor" "$stage/resource-monitor/darwin-arm64/"

step "Server executable and runtime archive (scripts/build-cli-archive.ts)"
(cd "$repo" && node apps/server/scripts/cli.ts build-exe)
if [[ "$identity" != "-" ]]; then export T3CODE_CLI_MAC_SIGN_IDENTITY="$identity"; fi
(cd "$repo" && node scripts/build-cli-archive.ts --platform mac --arch arm64 \
  --version "$server_version" --resource-monitor-dir "$stage/resource-monitor" --output-dir "$stage/cli")

step "Tern $version (cargo build --release --locked)"
(cd "$workspace" && cargo build --release --locked -p t3_app)

step "Assemble $app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp "$workspace/target/release/tern" "$contents/MacOS/tern"
# The profile's strip needs rust-objcopy, which some toolchain installs lack; this is idempotent.
strip -x "$contents/MacOS/tern"
tar -xzf "$stage/cli/t3-$server_version-darwin-arm64.tar.gz" -C "$stage"
mv "$stage/t3-$server_version-darwin-arm64" "$contents/Resources/t3-runtime"
cp "$here/icon/Tern.icns" "$contents/Resources/Tern.icns"
sed "s/@VERSION@/$version/g" "$here/macos/Info.plist" > "$contents/Info.plist"
plutil -lint "$contents/Info.plist" >/dev/null
printf 'APPL????' > "$contents/PkgInfo"
node "$here/third-party-notices.mjs" --out "$contents/Resources/THIRD_PARTY_NOTICES.txt" \
  --runtime "$contents/Resources/t3-runtime" \
  --node-license "$(dirname "$(node -p 'process.execPath')")/../LICENSE"

step "Sign ($identity)"
# build-cli-archive.ts already signed every Mach-O in t3-runtime inside-out (JIT entitlements on
# t3); sealing the bundle last covers tern and the resources.
sign_args=(--force --sign "$identity")
if [[ "$identity" != "-" ]]; then
  sign_args+=(--options runtime --timestamp --entitlements "$here/macos/entitlements.plist")
fi
codesign "${sign_args[@]}" "$app"
codesign --verify --strict --deep "$app"
"$contents/Resources/t3-runtime/t3" --version

if $dmg; then
  step "Disk image"
  dmg_root="$stage/dmg"
  mkdir -p "$dmg_root"
  ditto "$app" "$dmg_root/Tern.app"
  ln -s /Applications "$dmg_root/Applications"
  hdiutil create -quiet -volname Tern -srcfolder "$dmg_root" -ov -format UDZO "$out/Tern-$version-arm64.dmg"
  if [[ "$identity" != "-" ]]; then codesign --force --sign "$identity" "$out/Tern-$version-arm64.dmg"; fi
fi

rm -rf "$stage"
step "Done"
du -sh "$app" "$contents/Resources/t3-runtime" "$contents/MacOS/tern"
if $dmg; then du -sh "$out/Tern-$version-arm64.dmg"; fi
