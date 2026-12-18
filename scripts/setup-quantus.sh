#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ] || [ "$(uname -m)" != arm64 ]; then
    echo "El motor Metal requiere macOS con Apple Silicon." >&2
    exit 1
fi

project=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
build_target="$project/target/quantus/build"
case "${1-}" in
    "") destination="$project/target/quantus" ;;
    --install) destination="$HOME/Library/Application Support/Quantus Metal" ;;
    *) echo "Uso: $0 [--install]" >&2; exit 2 ;;
esac
if [ "$#" -gt 1 ]; then
    echo "Uso: $0 [--install]" >&2
    exit 2
fi
quantus_revision=8e2d27219c93567fca67bf049f52882f6c87df35
patch_revision=ab5bee6d7676ce3dfd931994520f512282b1a2d3

mkdir -p "$destination"
work=$(mktemp -d "$destination/setup.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

curl --fail --silent --show-error --location --retry 3 \
    "https://codeload.github.com/Quantus-Network/quantus-miner/tar.gz/$quantus_revision" \
    --output "$work/quantus.tar.gz"
curl --fail --silent --show-error --location --retry 3 \
    "https://raw.githubusercontent.com/becomethesolution/macdualminer/$patch_revision/scripts/quantus-pool.patch" \
    --output "$work/pool.patch"

(
    cd "$work"
    shasum -a 256 -c <<'CHECKSUMS'
ccda432bd33bc9c6ef0717f26f56fe1144ebf520a02b832ad6cd3040c54d1eda  quantus.tar.gz
9e4d3b3b38003d0e42683732f1aeed0c88348b3833ec94df1f32ca96c6053a70  pool.patch
CHECKSUMS
    mkdir source
    tar -xf quantus.tar.gz -C source --strip-components 1
    # The archive has no .git. Prevent git apply from finding the parent
    # checkout and silently skipping every path outside target/quantus.
    export GIT_CEILING_DIRECTORIES="$(pwd -P)"
    cd source
    git apply ../pool.patch
    git apply "$project/scripts/quantus-poseidon2-metal.patch"
    git apply "$project/scripts/quantus-pipeline.patch"
    CARGO_NET_GIT_FETCH_WITH_CLI=true cargo build --release --locked -p miner-cli \
        --target-dir "$build_target"
)

install -m 755 "$build_target/release/quantus-miner" "$work/quantus-miner"
"$work/quantus-miner" pool --help >/dev/null
mv -f "$work/quantus-miner" "$destination/quantus-miner"
echo "Motor disponible en $destination/quantus-miner"
