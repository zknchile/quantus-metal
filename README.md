# Quantus Metal

Quantus Metal is an experimental GPU mining and proof-of-work benchmarking project for Apple Silicon. The Rust and GPUI desktop app runs a patched Quantus QPoW miner through wgpu's Metal backend. A separate command-line probe tests a Metal implementation of RandomX `rx/0` against the CPU reference.

## Install the macOS release

1. Download `Quantus-Metal-macos-arm64.zip` from [GitHub Releases](https://github.com/zknchile/quantus-metal/releases/latest), extract it, and move `Quantus Metal.app` to Applications.
2. Install stable Rust with Cargo, Git, and the Xcode Command Line Tools. Clone this repository at the matching release tag and run the engine installer from the checkout:

   ```sh
   git clone --branch v0.1.0 https://github.com/zknchile/quantus-metal.git
   cd quantus-metal
   ./scripts/setup-quantus.sh --install
   ```

3. Open **Quantus Metal** and select **Benchmark local** to test the GPU. The app keeps its engine, session logs, and saved public address in `~/Library/Application Support/Quantus Metal/`.

The release includes the Apple Silicon desktop app and its Dock icon. The installer builds the patched Quantus engine on your Mac. The app ZIP uses an ad hoc signature and is distributed without Apple notarization. The RandomX probe is available through a separate source build.

## Build and run from source

Use an Apple Silicon Mac with stable Rust, Git, and the Xcode Command Line Tools. The optional RandomX reference build also requires CMake. Run these commands from the repository root:

```sh
./scripts/setup-quantus.sh
./scripts/build-desktop.sh
open "target/desktop/Quantus Metal.app"
```

The setup script downloads and verifies a pinned revision of [Quantus Miner](https://github.com/Quantus-Network/quantus-miner) and the [MacDualMiner Stratum patch](https://github.com/becomethesolution/macdualminer/blob/ab5bee6d7676ce3dfd931994520f512282b1a2d3/scripts/quantus-pool.patch). It applies the upstream pool integration, the [Poseidon2 patch](scripts/quantus-poseidon2-metal.patch) and the [Metal batch preparation patch](scripts/quantus-pipeline.patch), then builds the engine at `target/quantus/quantus-miner`. The Poseidon2 patch changes how the GPU accumulates and reduces Goldilocks field products and adds a CPU reference comparison to the arithmetic test. It applies the S-box directly to lane zero in all rounds and processes the other eleven lanes only in full rounds.

On Metal, the CPU prepares the next command buffer while the GPU computes the current batch. The worker checks the previous result and cancellation before submitting more work. The local benchmark requests eight batches per range to exercise the same path as the pool worker.

The desktop interface is in Spanish. Use **Quantus Metal → Salir de Quantus Metal** (⌘Q), the header button, or close the window (⌘W) to exit. During a session the button reads **Detener y salir**. Exiting stops only the worker started by this window. Hiding (⌘H) or minimizing (⌘M) keeps the session running. Balance requests use a shared HTTPS client with connection pooling.

- **Benchmark local** runs for 30 seconds with one Metal GPU, two million nonces per batch, and zero CPU mining workers. It works offline without a wallet address and writes `desktop-benchmark.log`.
- **Iniciar minería** reads the current mining balance, then connects to `quantus.unmineable.com:3333` as `SOL:<address>.m1pro-metal` using your public Solana address. It displays the elapsed time and shares reported by the pool until you stop the session or close the window. It writes `desktop-pool.log` and saves the public address in `sol-address.txt`. When a session with accepted shares ends, the app checks for a balance increase for up to six minutes. Starting another session or benchmark, changing the address, or selecting **Consultar saldo** ends that background check. See the [unMineable withdrawal terms](https://unmineable.com/coins/SOL).

Source builds store these files under `target/quantus/`. Decimal amounts in the app represent the pool-reported mining balance in SOL.

## Compare two Quantus builds locally

Run `./scripts/benchmark-quantus.sh /path/to/previous/quantus-miner target/quantus/quantus-miner` with two trusted builds and no other GPU workloads. The script runs four 15-second tests in A–B–B–A order on Metal with one GPU, zero CPU workers and two million nonces per batch. It divides total hashes by total elapsed time for each build and saves the individual logs under `target/quantus/benchmark.*`. No address or pool connection is required.

## Run the experimental RandomX probe

The RandomX probe uses the CPU reference library to build the dataset. On unified-memory devices, Metal wraps page-aligned chunks and retains the dataset until the buffers are released. The short tail and incompatible allocations use a copy. The probe prints the number of MiB shared for each seed. Metal computes BLAKE2b, the AES rounds, and the eight virtual machine runs that produce each hash. The double-precision arithmetic probe runs on its own with `cargo run --release --locked`.

### Verify reference vectors

Build [RandomX v1.2.3](https://github.com/tevador/RandomX/tree/v1.2.3) and set `RANDOMX_LIB_DIR` to the directory containing `librandomx.a`:

```sh
git clone --depth 1 --branch v1.2.3 https://github.com/tevador/RandomX.git /tmp/randomx-v1.2.3
cmake -S /tmp/randomx-v1.2.3 -B /tmp/randomx-v1.2.3/build -DARCH=native -DCMAKE_BUILD_TYPE=Release
cmake --build /tmp/randomx-v1.2.3/build --parallel --target randomx
export RANDOMX_LIB_DIR=/tmp/randomx-v1.2.3/build
cargo run --release --locked --features rx0 -- rx0
```

The probe checks [eight saved vectors](tests/fixtures/randomx-rx0.json), including four from a captured unMineable job. Verification runs locally and fails if any hash byte differs from its expected value.

### Benchmark GPU batches

With `RANDOMX_LIB_DIR` set in the same shell, run:

```sh
cargo run --release --locked --features rx0 -- bench-rx0 32 90 1
```

The arguments are hashes per batch, minimum run time in seconds, and threads per group. The probe verifies the captured job vectors and runs a warm-up batch before timing. It reuses the dataset and buffers during the benchmark, then compares each measured hash with the CPU reference after timing stops.

### Check a RandomX pool connection

Set `SOL_WALLET` to your public Solana address before running these commands:

```sh
cargo build --release --locked --features rx0
./target/release/randomx-metal-probe pool-check-sol "$SOL_WALLET"
./target/release/randomx-metal-probe mine-sol "$SOL_WALLET" 300
```

`pool-check-sol` connects and receives a job. `mine-sol` runs for the requested number of seconds and reports accepted and rejected shares. Both use `rx.unmineable.com:3333` by default. The miner discards superseded jobs and verifies candidate shares against the CPU reference before submitting them.

## Repository layout

| Path | Contents |
| --- | --- |
| `desktop/` | Rust and GPUI app, macOS bundle metadata, icon, and balance client |
| `scripts/` | Desktop packaging, Quantus engine setup, Metal shaders patches, and benchmark comparison |
| `src/` | RandomX CLI, Stratum client, and Metal compute kernels |
| `tests/fixtures/` | RandomX reference vectors and captured job data |
