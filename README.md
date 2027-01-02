# Busyholm

[![Busyholm trailer](docs/demo.gif)](https://github.com/draarivpatel-ui/busyholm/releases/tag/trailer-2)

**[Watch the full demo video](https://github.com/draarivpatel-ui/busyholm/releases/tag/trailer-2)**


A cozy papercut river island that lives along the bottom of your screen and grows from the activity of your AI coding agents. Each agent session becomes a small resident (a beaver, an otter, a hare, a hedgehog) that works on the island while the agent works. When an agent needs you, a resident rings the bell and raises a flag. Finished work becomes buildings, so a few weeks of coding leaves you with a village.

![The Busyholm strip](docs/screenshots/strip.png)

![Ambient view](docs/screenshots/ambient.png)

![A postcard made from the invented demo island](docs/screenshots/postcard.png)

## Features

- **A strip along the bottom of the screen.** It floats above other windows without stealing focus, is click-through (on macOS except for the bell and the residents that wait at it), hides itself while another app is fullscreen, and can hide itself until an agent needs you, fails or hits a limit.
- **Real agent activity.** Collectors read Claude Code and Codex activity (hooks, status line, transcripts and activity logs) and OpenCode activity through its plugin. An adapter for Antigravity CLI is in the repository but not switched on in this version.
- **Needs-you alerts.** A bell, a flag, an optional short sound and an optional notification when an agent is waiting for a permission or an answer. On macOS a click on the bell, flag or notification brings forward the terminal or editor that agent runs in; so does the arrow beside an agent in the menu bar popover. It is the app that comes forward, not the exact tab. With OpenCode 2 a question already open when the plugin starts is found again when Busyholm is back. With OpenCode 1 a question that comes while Busyholm is closed now arrives too, but there is no search for older ones. The plugin asks OpenCode when it starts and when Busyholm is back, and tries again later if that failed. When OpenCode quits with a question open the entry clears, also when the window of `opencode --standalone` was killed. When an OpenCode server was killed, or `opencode serve` of OpenCode 1 was stopped, it clears about ten seconds later, also while another OpenCode runs (not yet for OpenCode Desktop on a Mac or Linux). It stays while another running OpenCode also speaks for the session. A question sent from another computer or a container can be cleared by mistake if its process number matches an OpenCode on this Mac. After an update of the plugin, an OpenCode question can stay until no OpenCode runs. A question that was waiting when Busyholm restarted can stay even after every OpenCode is closed, until you use that chat again or, on a Mac, restart the computer. OpenCode 1 shows as limited while it waits for a used-up OpenCode plan or a limit the provider calls a usage limit; a limit worded otherwise still counts as working, for up to two hours.
- **A world that grows.** A deterministic progression engine turns daily counts (completed turns, working time, active days) into planks, stone and seeds, and those into 12 structures and 24 decorations. Nothing rewards answering faster.
- **A start from your past activity, if you want it.** Off until you switch it on, in onboarding or in Settings under Privacy. Busyholm then reads the Claude Code and Codex logs of the 30 days before your island started, once and in the background, and keeps only counts per day: finished turns, sessions and working time. When Claude Code and Codex worked at the same time, the hours of both are added together. The counts stand on a Founders' Stone and bring at most 50 planks, 24 stone and 6 seeds.
- **Usage limits as weather.** The five-hour and weekly limit usage that the agents report shows up as sky and clouds. When recent uninterrupted use clearly reaches a limit before its reset, the usage row gives an approximate time. A switch in Settings under Agents, off by default, puts the current numbers after your own Claude Code status line text; your own command's text stays as it is. Codex has no status line for Busyholm to wrap.
- **Ambient mode.** A fullscreen diorama view you open from the tray or with a shortcut.
- **Save a postcard.** On macOS, make a papercut 1920 × 1080 or 1080 × 1350 PNG of your island as it is now, preview it first, then save or copy it without project names, folders, accounts, exact times or PNG metadata.
- **Papercut art, drawn in code.** There are no third-party art assets. The one bundled font, Fraunces, is under the SIL Open Font License.
- **Private by construction.** Busyholm reads the agents' activity to count events and states, not to keep or send their content. Its local restart and connection undo records are described in "Privacy" below. There are no outbound network connections and no telemetry; the only listener is on loopback. The repository includes canary tests and an offline verification harness that enforce this.

## Status

Early software, version 0.1.

| Platform | State |
|---|---|
| macOS | The first target. Builds are **unsigned and not notarised**, so Gatekeeper will warn on first launch. |
| Windows | No download. It builds from source, and on GitHub's Windows Server 2025 its tests and a scripted first day of a user pass, on every change. What is missing there is in [`app/README.md`](app/README.md#known-limits-and-follow-ups). |
| Linux | X11 only, experimental; the strip is withheld on window managers where click-through fails. Wayland has no strip yet (the details window is the fallback). |

## Install

Download the `.dmg` or the `.app.zip` for Apple silicon Macs from the [latest release](https://github.com/draarivpatel-ui/busyholm/releases/latest), and check it against `SHA256SUMS` on the same page. Then follow [INSTALL-UNSIGNED.md](INSTALL-UNSIGNED.md), which walks through opening the unsigned app.

## Requirements

You need these to build Busyholm yourself. The download above needs only macOS 11 or newer.

- macOS 11 or newer (Apple silicon or Intel). Windows and Linux build too, with the limits in the table above.
- Node.js 22.18 or newer and npm.
- Rust 1.92 or newer. `rustup` is the easiest way.
- Xcode Command Line Tools on macOS (`xcode-select --install`). On Windows, the MSVC build tools that `rustup` asks for.
- Python 3 for a release build.
- Optional, for the browser tests only: `playwright-core` 1.64.0, `axe-core` 4.14.0 and a Chrome or Chromium install.

If `cargo` is not on your PATH on macOS or Linux, `source tools/env.sh` adds the usual Homebrew and `~/.cargo` locations for the current shell. On Windows, `rustup` adds `cargo` to PATH during installation.

## Build and run

```sh
npm ci                        # root workspaces: contracts, world, ui
npm ci --prefix world/art     # pinned esbuild, used by the renderer and ui builds
npm ci --prefix app           # pinned Tauri CLI
node app/scripts/assemble-frontend.mjs --build-real   # the island and the settings pages, else dev shows plain placeholders

cd app
npm run dev                   # debug build; replays synthetic fixtures, no agents needed
npm run build                 # release build for this OS (adds the real collector and the hook shim)
npm run build:app             # macOS only: Busyholm.app
```

`npm run dev` uses a mock collector by default, so you can see the strip, tray and ambient view before connecting anything. A release build contains the real collector and the `busyholm-hook` helper; onboarding then offers to connect Claude Code, Codex and OpenCode. Connecting makes targeted, previewed, backed-up edits to those agents' config files or writes Busyholm's OpenCode plugin, and disconnecting removes exactly those entries or that file again.

More detail on the shell, its command-line flags and per-OS behaviour is in [`app/README.md`](app/README.md). Packaging scripts with offline gates are in [`packaging/`](packaging/README.md).

### Try the world without the app

```sh
node world/demo/tools/run-demo.mjs              # prints a deterministic demo state as JSON
npm run build --prefix world/art                # builds gallery.html, open it straight from disk
```

## Repository layout

| Folder | What it is |
|---|---|
| `app/` | Tauri v2 shell: windows, tray, notifications, collector supervision, connect and disconnect. |
| `collector/`, `collector-claude/`, `collector-codex/`, `collector-wp06/`, `sidecar/` | Rust crates: the collector core and state machine, the per-agent adapters (`collector-wp06` holds the OpenCode and Antigravity adapters, the OpenCode plugin and the process scanner), and the service binary. |
| `shim/` | `busyholm-hook`, the only hook transport. It strips content before sending allowlisted fields to the loopback receiver. |
| `installer/` | Previewed, backed-up, reversible edits of agent config files. |
| `contracts/` | The shared interfaces as JSON Schemas, TypeScript types and validators, and Rust types. |
| `world/` | `art/` (papercut art kit), `grow/` (progression engine), `renderer/` (Canvas 2D renderer), `demo/` (deterministic demo mode). |
| `ui/` | Tray popover, settings, details and onboarding pages. |
| `fixtures/`, `tools/` | Synthetic test data, the fixture generator, the privacy canary scanner and the offline verification harness. |

Code comments cite sections of an original design spec (written as "SPEC x.y") that is not part of this repository.

## Tests

```sh
npm test                                   # contract fixtures, type-check, privacy canary self-tests
cargo test --workspace --locked            # Rust crates against the same fixtures and their own suites
cargo test --manifest-path collector-codex/Cargo.toml   # separate workspace
node app/scripts/assemble-frontend.mjs     # builds app/dist, which the app shell compiles in (placeholders are fine)
cargo test --manifest-path app/src-tauri/Cargo.toml     # app shell logic (needs the WebKit build dependencies)
npm test --prefix world/grow               # progression engine
npm test --prefix world/renderer           # renderer, headless in virtual time (one test needs Playwright, below)
python3 tools/verify/run.py self-test      # negative controls for the verification harness
```

One renderer test drives headless Chrome and fails with "Playwright not found" until `playwright-core` is available. After `npm ci`, run `npm install --no-save playwright-core@1.64.0 axe-core@4.14.0` in the repository root, which leaves the lockfile alone, or set `PLAYWRIGHT_PATH` to a `playwright-core` package directory (see [`tools/lib/playwright.mjs`](tools/lib/playwright.mjs)). It draws the built pages, so it also needs the `--build-real` step from "Build and run".

## Privacy

Busyholm reads Claude Code's local `sessions/<pid>.json` files. It uses the process number and start time, the session ID, kind and start time, the entry point, the account ID and the status, including when it changed and what Claude is waiting for. IDs are hashed before they leave the collector. On a Mac, with hooks connected, Busyholm can show a flag right away when the file says `permission prompt` or `input needed` and the running process matches. The file alone makes no sound and adds no saved alert for these two messages. A helper's request can appear on the main session until a hook identifies the helper. Claude Code versions without a reason or process start time may need a hook to show the request.

Busyholm does not keep, show or send the content of agent activity: prompts, replies, code or credentials. Open waits save only tool, host, ids, the kind of wait and times in `pending-alerts.json` and `pending-open.json`. `announced-requests.json` holds only the agent and request ids of requests Busyholm already alerted you about, also when the bell was off or quiet, so they do not ring again after a restart. Busyholm keeps local paths and checksums so it can undo the connection. If it wraps your status line, it also saves the original setting, including its command. It removes these install records when no connection needs them. Inside the OpenCode plugin, nothing is written or stored anywhere: what it knows lives only in the memory of the running OpenCode process. These records stay in the owner-only app data folder on this computer and are never sent.

`npm run privacy:check -- <dir>` fails if any privacy canary appears in a file name or file content under `<dir>`. The agent-side fixtures plant a canary in every content field (prompts, replies, tool input, paths, ids, account fields), so a leak anywhere in the pipeline is caught. `python3 tools/verify/run.py all` additionally scans the source for networking APIs, samples real sockets while the shim and collector run, and checks third-party licences. See [`tools/verify/README.md`](tools/verify/README.md).

## License

MIT, see [`LICENSE`](LICENSE). The Fraunces font in `ui/src/fonts/` is under the SIL Open Font License 1.1 (`ui/src/fonts/OFL.txt`). Third-party licence texts that packages do not ship themselves are kept in `packaging/licence-overrides/`.
