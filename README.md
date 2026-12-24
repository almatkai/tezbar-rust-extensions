# Rust extensions for Tezbar

Native extensions for [Tezbar](https://github.com/almatkai/Tezbar), written in Rust. Each one is a
small program that runs without Node.js, Bun or a browser engine.

[EXTENSIONS.md](EXTENSIONS.md) lists them all.

## Install

Open the Store in Tezbar, choose the Tezbar tab and search for the extension. Each extension also
has its own release here with a package for Windows x64 and, where available, for macOS on Apple
Silicon.

## What these are

They are independent Rust implementations that follow the commands and settings of MIT-licensed
extensions from [raycast/extensions](https://github.com/raycast/extensions). Every extension folder
has a `NOTICE` that names its source, and the original licence text. Product names belong to their
owners. No affiliation with them or with Raycast is implied.

Each group's `README.md` says what setup an extension needs and where it does less than the original.

## Build

Each group folder, such as `rust-ports-wave13/text-tools`, is one Cargo workspace with one program
per extension:

```sh
cd rust-ports-wave13/text-tools
cargo build --release --locked
```

Tests run against a local test host and never touch real accounts:

```sh
cargo test --lib
cargo build --features fixture-network
python tests/test_protocol.py target/debug
```

## Licence

MIT, see [LICENSE](LICENSE). Release packages include the licences of the Rust crates they contain.