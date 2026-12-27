# Security and privacy

Only pair computers you control or fully trust. Either endpoint can control the other's active desktop during sharing. Treat the peer as able to receive anything you type while the pointer is on that machine. Check the active desktop before entering sensitive information.

## Trust and storage

- Keep the listener on a trusted private network. Limit inbound TCP and UDP to the peer. Service discovery is optional. An IP address or discovery result alone does not prove identity.
- During initial pairing the TCP exchange carries public certificates. Compare all four groups of the session code on both physical screens before confirming. Cancel if the codes differ or the request is unexpected.
- A saved profile includes the local private key, certificates, listener address and local preferences. Reconnection checks the saved identities. A desktop permission prompt is separate from device pairing.
- The Linux profile is **unencrypted** on disk. The application checks file ownership and permissions and creates private directories and files with modes `0700` and `0600`. Windows uses the current user's DPAPI protection. Neither mechanism protects a session from programs already running as that user.
- Never commit, sync, send or attach `*.cdmk-profile` files. The filename encodes the profile name and can also be sensitive. If a profile is exposed, stop sharing, forget the pairing on both devices and pair again after securing the affected computer.

| Platform | Profiles | Diagnostic directory |
| --- | --- | --- |
| Linux | `$XDG_CONFIG_HOME/cross-device-mouse-and-keyboard/profiles` | `$XDG_STATE_HOME/cross-device-mouse-and-keyboard/logs` |
| Windows | `%LOCALAPPDATA%\cross-device-mouse-and-keyboard\profiles` | `%LOCALAPPDATA%\cross-device-mouse-and-keyboard\logs` |

On Linux the default configuration and state roots are `~/.config` and `~/.local/state`. Diagnostic logs use UTC and fixed event labels. Terminal output can separately contain addresses, pairing codes, local names and paths. Redact these even when sharing a screenshot.

## Stopping and reporting

Press F11 on the sending machine to reclaim local control. Press F12 there to stop sharing, or stop the process with Ctrl+C in its local terminal. Stopping a session does not delete a saved profile. To revoke trust, use menu 4 on both computers after stopping the session.

For suspected vulnerabilities, use the repository's private **Report a vulnerability** option if enabled. If it is unavailable, ask a maintainer for a private channel without posting sensitive details. Include the application version, operating systems and a minimal reproduction with test data. Keep credentials, live addresses and exploit details out of public issues.
