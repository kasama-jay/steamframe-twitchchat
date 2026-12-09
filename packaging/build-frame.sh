#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fetch --locked --target aarch64-unknown-linux-gnu
rust=$(dirname "$(dirname "$(rustup which rustc)")")
cache=${CARGO_HOME:-"$HOME/.cargo"}
image=localhost/steamframe-cross:bullseye
if ! podman image exists "$image"; then
    podman build --secret "id=ca,src=${SSL_CERT_FILE:-/etc/ssl/certs/ca-certificates.crt}" \
        -f packaging/Containerfile -t "$image" packaging
fi
podman run --rm --network=none \
    --volume "$rust:/opt/rust:ro" --volume "$PWD:/work:rw" --volume "$cache/registry:/cargo/registry:ro" \
    --env CARGO_HOME=/cargo --env PATH=/opt/rust/bin:/usr/bin:/bin --workdir /work "$image" \
    cargo build --locked --offline --release --target aarch64-unknown-linux-gnu --target-dir /work/target/frame
packaging/package-frame.sh target/frame/aarch64-unknown-linux-gnu/release/steamframe-twitchchat
