# Development

## Native builds

Use current stable Rust with Cargo, rustfmt and Clippy. The crate uses Rust 2024. On Linux install a C compiler, linker and standard development headers. Native Windows builds use the x64 MSVC Rust toolchain, Visual Studio C++ build tools and Windows SDK. The interactive menu test requires Python 3 and a Linux pseudo-terminal.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
cargo test --locked --release
```

On Linux also run `python3 tests/profile_menu.py` after building. This exercises two CLI processes using temporary profiles. Tests use loopback TCP and UDP sockets and simulated input. A live Wayland session and a second computer are unnecessary for these checks.

The [CI workflow](../.github/workflows/ci.yml) runs the native checks for Linux and Windows. Live keyboard capture, pointer movement and system permission prompts require a separate hardware test.

## Build both platforms on Linux

On x86-64 Linux, install Bash, a C toolchain, curl, tar, xz, sha256sum and Python 3. Run from the repository root.

```bash
./scripts/bootstrap.sh
./scripts/check.sh
./scripts/build.sh
```

Bootstrap needs network access. It installs Rust 1.101.0, the `x86_64-pc-windows-gnullvm` target and LLVM-MinGW UCRT 20261215 in `.tools/`, then fetches the dependencies locked in `Cargo.lock`. The check and packaging scripts use that local toolchain offline. They leave compiler output under `target/` and release archives with checksums in `dist/`. To use the same tools for an individual command, run `(source scripts/env.sh && cargo check --locked --offline)`.

The [dependency inventory](dependencies.md) includes every registry package in the lock graph, including target-specific and build dependencies. After a dependency update, fetch the new lock graph and run `python3 scripts/dependencies.py > docs/dependencies.md`. Review the applicable third-party notices and toolchain licenses before distributing binary builds.

## Publish a release

The Git tag and release title use `vMAJOR.MINOR.PATCH`. Cargo stores the corresponding version without the leading `v`. For example, Cargo version `0.3.0` is released as `v0.3.0`.

For subsequent releases, update the Cargo version and lockfile, add bilingual notes under `docs/releases/<tag>.md` and merge the changes into `main`. In GitHub Actions, select **Build and test**, choose **Run workflow** on `main` and enter the tag. Use a new tag for each release. The workflow builds and tests both native executables, checks their versions, packages the archives and publishes them with `SHA256SUMS`. Ordinary pushes and pull requests only run checks.

## Testing on a LAN

Use the [interactive guide](quick-start.md) or run the binary in a terminal with the following arguments. Substitute the actual IPv4 address displayed by the listener. Use the same mode and port at both ends.

| Listener | Connecting computer | Effect |
| --- | --- | --- |
| `host --probe` | `join <IPv4> --probe` | Compare a fresh code and test simulated traffic |
| `host --peer-side right --remember desk --pair-only` | `join <IPv4> --remember desk --pair-only` | Save the identities without capturing input |
| `resume desk --probe` | `resume desk --probe` | Verify saved identities with simulated traffic |
| `resume desk` | `resume desk` | Start a trusted session |

If multiple network adapters are active, pass `--bind <local-IPv4>` to `host`. For optional mDNS discovery use `host --announce` and `discover`. For new connections, `--config settings.example.toml` loads [port, side and pointer speed](../settings.example.toml). Resume uses the stored settings.

Before releasing a build, verify both directions with physical devices. Test entering and leaving at different heights, typing, dragging, scrolling, touchpad takeover, F11 and F12. Disconnect the network and test sleep, unlock and permission revocation. Confirm that held input is released, stale events are discarded and intentional stops do not reconnect.

## Code map

| Module | Responsibility |
| --- | --- |
| `main.rs` | Interactive CLI, mode agreement, permissions and backend lifetime |
| `link.rs` and `profile.rs` | TCP bootstrap, QUIC sessions, comparison codes derived from the live TLS session, profile persistence and peer authentication |
| `router.rs` and `scancodes.rs` | Edge crossing, pointer placement, keyboard mapping, transfer of control and release of held input |
| `recovery.rs` and `diagnostics.rs` | Acknowledged heartbeats, session pause, reconnection and rotating event logs |
| `linux.rs` and `linux/` | KDE InputCapture and RemoteDesktop portals, EIS events, desktop locks and sleep notifications |
| `windows.rs` | Windows input hooks, injected-event filtering and pointer placement |

The Linux backend uses the `ashpd` screencast feature for portal data types. It requests keyboard and pointer access only. The v3 protocol retains its internal identifiers independently of the package name. See [security and privacy](../SECURITY.md) for pairing and storage details.
