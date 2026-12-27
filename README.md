# Cross-Device Mouse and Keyboard

**English** · [繁體中文](README.zh-TW.md)

Share a mouse, touchpad and keyboard between two computers on a private network. Move the pointer across the adjoining screen edge and the keyboard follows. Each computer keeps its own desktop. You can start from either side, even while the other computer is controlling yours.

**v0.3.0 · CLI preview** · [Build and test](docs/development.md) · [Security and privacy](SECURITY.md) · [MIT license](LICENSE)

## What you need

| Computer | Requirements |
| --- | --- |
| Windows | Windows 11 x64, standard user desktop |
| Linux | x86-64, KDE Plasma on Wayland, InputCapture and RemoteDesktop portals v2 with EIS support |
| Both | The same app version, one active display per computer, displays arranged left to right, private IPv4 connectivity |

The main setup is Windows ↔ Linux. Two Windows or two Linux computers use the same protocol, but those combinations still need hardware testing. The app sends mouse movement, clicks, scrolling and key events. It does not stream the screen or share files or the clipboard. Multi-finger desktop gestures, elevated windows and secure desktops are unsupported.

## Download

Open the [latest release](https://github.com/Jeff-dr-Tsai/cross-device-mouse-and-keyboard/releases/latest) and download the Windows x64 ZIP or Linux x64 tarball for each computer. Extract it and run `cross-device-mouse-and-keyboard.exe` on Windows or `./cross-device-mouse-and-keyboard` in a Linux terminal. The executables are unsigned. Check the archive against `SHA256SUMS` before running it.

[Skip to first connection](#first-connection)

## Build from source

Install current stable Rust and the [native build prerequisites](docs/development.md#native-builds). From the repository root on each computer, run the following command.

```sh
cargo build --release --locked
```

| Terminal | Start the interactive menu |
| --- | --- |
| Windows PowerShell | `.\target\release\cross-device-mouse-and-keyboard.exe` |
| Linux | `./target/release/cross-device-mouse-and-keyboard` |

Append `doctor` to check desktop capabilities, `self-test` to test local networking, or `--help` for commands. You can also [build both executables on Linux](docs/development.md#build-both-platforms-on-linux).

## First connection

The menu is in Traditional Chinese. The numbers below match the prompts. Either computer can listen. The listening computer needs inbound TCP and UDP on port `47832` by default. Restrict access to the other computer on your private network. Do not forward the port to the internet.

1. **Test the connection.** Choose **1** on both computers. On one, choose **1** to listen. On the other, choose **2** to connect and enter the IPv4 address displayed by the listener.
2. **Verify the peer.** Compare all four groups of the pairing code on the two screens. Type `yes` on both only if the codes match and you trust the other computer. Otherwise press Enter to cancel. This test uses simulated input and does not save a pairing.
3. **Start sharing.** Relaunch the app and choose **2** on both computers. Repeat the listen and connect steps. The listener chooses the position of the *other* display. For example, if the listener is on the left, choose **2** for right.
4. **Choose whether to remember the pairing.** Verify the new code on both screens. Type `save` on both to save a profile, or `yes` on both for a single session. Profile names can differ. Approve input capture and remote input on KDE.
5. **Try both directions.** Move the pointer across the shared edge and type in an empty document. Release held keys and buttons before moving back. Try crossing from the other computer using its touchpad or mouse.

## Reclaim control

| Action | Result |
| --- | --- |
| **F11** on the sending computer | Return to the local desktop and stay connected |
| **F12** on the sending computer | End sharing |
| **Ctrl+C** in the local terminal | Stop the program or cancel a reconnect attempt |

If input is stuck, use the release shortcut shown by KDE. Some keyboards require **Fn** with the function keys.

## Saved connections

| Menu | Purpose |
| --- | --- |
| 1 | Test a new connection without sharing input |
| 2 | Share once or save a pairing and share |
| 3 | Resume sharing with a saved profile |
| 4 | Test a saved profile, update the listener address or forget a pairing |
| 5 | Pair and save without starting input capture |
| 6 | Display the last 40 diagnostic events in UTC |

To pair now and share later, select **5** on both computers. Next time select **3** on each. If the connecting side starts first and the listener refuses the connection, the saved profile retries for up to 30 seconds. During sharing, missing heartbeat acknowledgments pause forwarding after about 2 seconds. After about 10 seconds of lost contact, saved sessions can reconnect automatically on transient network failures.

Profiles contain private keys. Keep them on the computer that created them. If the listener's address changes, update it on both computers with **4**. See [security and storage](SECURITY.md) before sharing diagnostics.

## License and affiliation

This is an independent project with its own pairing protocol. It is unaffiliated with Microsoft and cannot pair with PowerToys.

The source is available under the [MIT license](LICENSE). Dependencies retain their [respective licenses](docs/dependencies.md).
