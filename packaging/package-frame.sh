#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
binary=${1:-target/aarch64-unknown-linux-gnu/release/steamframe-twitchchat}
readelf -h "$binary" | grep -Eq 'Machine:[[:space:]]+AArch64' || { echo 'Expected an AArch64 build' >&2; exit 1; }
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
name="steamframe-twitchchat-v${version}-linux-arm64"
sdk=0924064316de3effbcd1acf1e309182a2deb1c05
hash=725fe16ed8d43b132740fab6497cd31796e2e3411c1aa069f77fea264c119957
staging=$(mktemp -d)
trap 'rm -rf -- "$staging"' EXIT
bundle=$staging/$name
mkdir -p "$bundle/licenses" dist
install -m 755 "$binary" "$bundle/steamframe-twitchchat"
install -m 755 packaging/install.sh packaging/launch.sh "$bundle/"
install -m 644 packaging/twitchchat.vrmanifest README.md "$bundle/"
install -m 644 native/LICENSE-OpenVR "$bundle/licenses/"
# Include license/notices supplied by crates linked into the application.
while read -r crate; do
    [[ -d "$crate" && "$crate" != "$PWD" ]] || continue
    for file in "$crate"/LICENSE* "$crate"/COPYING* "$crate"/NOTICE* "$crate"/THIRD-PARTY*; do
        [[ -f "$file" ]] || continue
        sub="$bundle/licenses/$(basename "$crate")"
        mkdir -p "$sub"
        install -m 644 "$file" "$sub/"
    done
done < <(cargo metadata --locked --offline --filter-platform aarch64-unknown-linux-gnu --format-version 1 | python3 -c 'import json, pathlib, sys; print(*[pathlib.Path(p["manifest_path"]).parent for p in json.load(sys.stdin)["packages"]], sep="\n")')
curl --fail --silent --show-error --location --max-time 60 \
    "https://raw.githubusercontent.com/ValveSoftware/openvr/$sdk/lib/linuxarm64/libopenvr_api.so" \
    -o "$bundle/libopenvr_api.so"
printf '%s  %s\n' "$hash" "$bundle/libopenvr_api.so" | sha256sum -c
# Do not publish local build paths or local ownership in the tarball.
tar --owner=0 --group=0 -C "$staging" -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
printf 'Created dist/%s.tar.gz\n' "$name"
