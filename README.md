# NeoBar

The bar along the top of Neo's own desktop, on Linux. On the left are the overview of every window, the search and the name of the window in front; in the middle the clock, with a calendar under it; on the right whether windows float, are tiled (and in what layout) or are on a scratchpad, then the connection, the sound with its slider, the battery, and log out, restart and shut down, which ask first.

It is made for Neo's compositor, which keeps it at the top of the screen and which it talks to over the socket named in `$NEO_SOCKET` (`src/desk.rs` says what passes between them). Without one, as on GNOME or KDE, it is an ordinary window that shows the clock and the computer alone. The connection is read from the system and `nmcli`, the sound from `wpctl` (WirePlumber), and restarting and shutting down go through `systemctl`.

A key in its settings file, a hook or `neo run` can work it too: `neo run bar.panel calendar`, `neo run bar.windows tiling`. `neo watch bar` says when a panel is opened or put away.

Part of [Neo](https://github.com/neo-desk/toolkit), whose toolkit and shared parts it takes at the revision named in `Cargo.toml`.

```sh
cargo run                         # run it from here
cargo xtask install               # build it and install it on this computer, following stable
cargo xtask install --from stable # or install the newest release (or --from nightly)
cargo xtask uninstall
cargo test
```

## Releases and updates

A tag `vX.Y.Z` matching the version in `Cargo.toml` releases that version on the **stable** channel; `main` is released every night it changes on the **nightly** channel, as the pre-release tagged `nightly` (`.github/workflows/release.yml`). Releases are for Linux only. An installed NeoBar looks at its channel when it starts, and installs anything newer to run from the next time it opens. `channel` under `[updates]` in its settings file, `apps/neo-bar.toml`, chooses the channel.
