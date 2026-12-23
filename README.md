# agent-tray

[日本語](README_ja.md)

A tray app for the iNiR bar that shows the usage limits of Claude Code, Codex and Antigravity.

## Requirements

agent-tray runs on Niri with a bar that has a StatusNotifierItem tray. It is tested with iNiR.

You also need:

- GTK 4.22 or later and gtk4-layer-shell
- The CLI of each agent you want to show, signed in

## Install

Clone the repository first:

```sh
git clone https://github.com/mincemaker/inir-aiusage-tray.git
cd inir-aiusage-tray
```

To use `mise run install`, install mise and a Rust 1.93 or later toolchain separately. This repository's `mise.toml` does not install Rust. If you use Nix instead, see [Nix](#nix).

Build and install with:

```sh
mise run install
```

This puts the binary in `~/.local/bin/agent-tray` and the service file in `~/.config/systemd/user/agent-tray.service`, then enables and starts the service. If Niri runs through systemd, agent-tray starts whenever you log in from then on.

Run the same command to update.

## Uninstall

```sh
mise run uninstall
```

This stops the service and removes the binary and the service file. Your config and cache are kept; remove them with this if you no longer need them:

```sh
rm -rf ~/.config/agent-tray ~/.cache/agent-tray
```

## Nix

```sh
nix build .#default
nix develop
```

The flake only provides the package and a development shell. To use it from home-manager or similar, write the systemd user service yourself.

Outside NixOS, for example on CachyOS, GTK built with Nix may fail to render with Vulkan. If it does, set `GSK_RENDERER=cairo` or use nixGL.

## Usage

Click the tray icon to open the popup. Close it by clicking the icon again, with the Close button at the bottom, or with Escape.

![The agent-tray popup](assets/popup.png)

Each account gets usage bars: "Session (5h)" is the 5-hour limit and "Weekly (7d)" the weekly limit, each with the time until it resets.

The white part of a bar is the share of the limit used. The orange line shows how much of the time between the last reset and the next has passed. If the white part reaches past the line, you will hit the limit before it resets at your current pace.

The Codex card also shows how many free limit resets are left and the time until the next of them expires.

When a fetch fails, the card keeps the last values, dimmed, and shows an error such as "auth expired".

"… TOKENS TODAY" at the top is the token usage for today. The 📄 button next to it switches to a breakdown by day and model for the last 7 days; press it again to switch back. The button to the left of 📄 fetches usage right away.

Right-click the tray icon for a menu with Refresh and Quit.

## Configuration

Without a config file, agent-tray reads these three accounts from their default locations:

| provider | label | config_dir |
|---|---|---|
| claude | Claude | `~/.claude` |
| codex | Codex | `~/.codex` |
| agy | Antigravity | `~/.gemini/antigravity-cli` |

To add accounts or rename them, create `~/.config/agent-tray/config.toml`. Once it exists, the three defaults are not used; only the accounts in the file are shown.

```toml
[[accounts]]
provider = "claude"
label = "Main"
plan = "Max 20x"
config_dir = "~/.claude"

[[accounts]]
provider = "codex"
label = "Pro"
config_dir = "~/.codex"

[[accounts]]
provider = "agy"
label = "Ultra"
config_dir = "~/.gemini/antigravity-cli"
```

`provider` is one of `claude`, `codex` or `agy`. `plan` is only displayed, so any text works, and it can be left out. Any other key is an error at startup.

To show an agent's mark left of its card title, put `claude.svg`, `codex.svg` or `agy.svg` in `~/.config/agent-tray/`. The marks are their owners' trademarks, so agent-tray does not ship them. Without the file, the card shows the agent's name only.

After changing the config, restart with `systemctl --user restart agent-tray` to apply it.

## Where data comes from and where it is stored

agent-tray gets each agent's usage as follows:

- Claude Code: reads the OAuth access token in `<config_dir>/.credentials.json` and the session logs in `<config_dir>/projects/`. The access token is sent only to `https://api.anthropic.com/api/oauth/usage`
- Codex: runs `codex app-server` with `CODEX_HOME` set to `config_dir`, and reads the session logs in `<config_dir>/sessions/`
- Antigravity: runs `agy usage --json`. Antigravity's token usage is not counted in "… TOKENS TODAY" or the breakdown

Caches are stored in `~/.cache/agent-tray/`, or in `agent-tray/` under `XDG_CACHE_HOME` if it is set. `state.json` holds the last usage, shown right after startup, and `logs.json` holds the token counts per session log file. Access tokens and other credentials are never stored.

## Development

The design, fetch intervals, failure handling and the TDD test list are in [docs/design.md](docs/design.md), written in Japanese.

`.githooks/pre-commit` is a Git hook that runs `cargo fmt --check`, `cargo clippy` and `cargo test` before each commit. Enable it with:

```sh
git config core.hooksPath .githooks
```

Start your own build with the command below. If agent-tray is already running, a second launch does nothing and exits, so stop the service first with `systemctl --user stop agent-tray`.

```sh
mise exec -- cargo run
```

To check the display without fetching usage or token counts, start it with `--demo`. agent-tray then fills the popup with dummy data from a file and shows no marks. It runs as a separate app from the service, so there is no need to stop the service.

```sh
mise exec -- cargo run -- --demo
```

This uses the data in `fixtures/demo.toml`. To check another state, write a file in the same form and pass it after `--demo`:

```sh
mise exec -- cargo run -- --demo path/to/data.toml
```

## Credits

The popup layout is based on the [agents panel](https://github.com/omacom/omarchy/tree/quattro/shell/plugins/agents) in [Omarchy](https://github.com/omacom/omarchy) by David Heinemeier Hansson. Omarchy is released under the MIT License.

agent-tray is written from scratch in Rust and contains no code from Omarchy.

## License

MIT. See [LICENSE](LICENSE).

The lint settings in `Cargo.toml` and `clippy.toml` are based on [BeautifulRust](https://github.com/morganlinton/BeautifulRust) by Morgan Linton, also under the MIT License. See [LICENSE.BeautifulRust](LICENSE.BeautifulRust).
