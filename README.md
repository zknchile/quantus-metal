# Quantus Metal

Quantus Metal is an experimental GPU mining and proof-of-work benchmarking project for Apple Silicon. The Rust and GPUI desktop app runs a patched Quantus QPoW miner through wgpu's Metal backend. A separate command-line probe tests a Metal implementation of RandomX `rx/0` against the CPU reference.

## Requirements

- A Mac with Apple Silicon and macOS.
- A recent stable Rust toolchain with Cargo, Git, and the Xcode Command Line Tools.
- CMake for the optional RandomX reference build.

## Build and run the desktop app

Run these commands from the repository root:

```sh
./scripts/setup-quantus.sh
cargo build --release --locked --manifest-path desktop/Cargo.toml --target-dir target/desktop
./target/desktop/release/randomx-metal-desktop
```

The setup script downloads and verifies a pinned revision of [Quantus Miner](https://github.com/Quantus-Network/quantus-miner) and the [MacDualMiner Stratum patch](https://github.com/becomethesolution/macdualminer/blob/ab5bee6d7676ce3dfd931994520f512282b1a2d3/scripts/quantus-pool.patch). It applies both the upstream pool integration and this project's [Poseidon2 patch](scripts/quantus-poseidon2-metal.patch), then builds the engine at `target/quantus/quantus-miner`. The Poseidon2 patch changes how the GPU accumulates and reduces Goldilocks field products and adds a CPU reference comparison to the arithmetic test.

The desktop interface is in Spanish.

- **Benchmark local** runs a 30-second local benchmark with one Metal GPU and zero CPU mining workers. It requires neither a wallet address nor a pool connection. The log is saved to `target/quantus/desktop-benchmark.log`.
- **Iniciar minería** starts a Quantus pool session after you enter a public Solana address. The app connects to `quantus.unmineable.com:3333` as `SOL:<address>.m1pro-metal` and displays the shares reported by the pool. Choose a session that runs until its first accepted share, for five minutes, or for 30 minutes. Click **Detener** or close the window to stop the session. The log is saved to `target/quantus/desktop-pool.log`. Check payout balances and withdrawal terms on [unMineable](https://unmineable.com/coins/SOL).

## Run the experimental RandomX probe

The RandomX probe uses the CPU reference library to build the dataset. Metal computes BLAKE2b, the AES rounds, and the eight virtual machine runs that produce each hash. The double-precision arithmetic probe runs on its own with `cargo run --release --locked`.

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
| `desktop/` | GPUI application, miner process management, and log parsing |
| `scripts/` | Quantus engine setup and the Metal arithmetic patch |
| `src/` | RandomX CLI, Stratum client, and Metal compute kernels |
| `tests/fixtures/` | RandomX reference vectors and captured job data |
