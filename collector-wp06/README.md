# collector-wp06: OpenCode, Antigravity and the process scanner

WP-06 of Busyholm. A Rust library crate (`busyholm-collector-wp06`, lib name `collector_wp06`) plus one JavaScript file that runs inside OpenCode. Everything produces AgentEvent v1 and implements the WP-03 `collector::Adapter` trait.

| Piece | File | Registers as | Source | Confidence |
|---|---|---|---|---|
| OpenCode plugin | `plugin/busyholm.js` | (runs in OpenCode, POSTs to the receiver) | OpenCode bus events | exact |
| OpenCode wire mapper | `src/opencode_wire.rs` `OpenCodeAdapter::map_hook` | `Tool::Opencode` | plugin bodies | exact |
| OpenCode database poll | `src/opencode_poll.rs` (`OpenCodeAdapter::with_poller`) | `Tool::Opencode` `poll` / `rebuild` | `session` table only | inferred |
| agy log heartbeat | `src/agy.rs` `AgyAdapter` | `Tool::Antigravity` | `log/cli-*.log` timestamps | inferred |
| Process scanner | `src/procscan/` `ProcessScanner` | `Tool::Other` (spans all tools) | OS process list, names and start times | exact |

## Wiring (for WP-03 and WP-07)

```rust
let mut router = AdapterRouter::new(ctx);
router.register(Box::new(OpenCodeAdapter::with_poller(OpenCodePoller::new(PollConfig::new(db_path)))))?;
router.register(Box::new(AgyAdapter::new(AgyConfig::new(paths::agy_root(&home)))))?;
router.register(Box::new(ProcessScanner::new(system_source())))?;
// each tick, so one agy shows as one resident:
agy.set_live_processes(scanner.live(Tool::Antigravity));
```

`ProcessScanner::run_loop` is a ready-made blocking loop for a thread. Paths: `paths::opencode_db_candidates` (honours `OPENCODE_DB`, `XDG_DATA_HOME`) and `paths::agy_root`.

Copy `plugin/busyholm.js` to `~/.config/opencode/plugins/busyholm.js`. Replace `null` on the `RUNTIME_FILE_OVERRIDE` line with the runtime file path as a JSON string. Remove that file to uninstall. To update through Busyholm, reconnect OpenCode in Settings.

Both versions retry open questions after a temporary failure. OpenCode 1 uses `server()` and cannot look up older waits. OpenCode 2 uses `setup(ctx)` and checks permissions and forms at startup and after the first successful post on recovery. It retries a failed lookup separately. If two questions are open in one session across a Busyholm restart, the first can ring again.

Each session sends starts, questions, answers, endings, errors and deletions in order. Other sessions can send independently. An answer cancels an unsent question. If the question went out but its confirmation was lost, the answer still follows. A refusal rules out only that attempt. When a turn ends, its questions end too. In OpenCode 1 the plugin waits for idle because a command error alone need not end the turn.

Reloading in the same OpenCode 2 process keeps track of running turns. If the old plugin stops first, the new one also takes over its queues. An unfinished post can repeat. If the copies overlap, the old one keeps its own queues.

Starts, endings and errors expire after 30 seconds. So does a deletion if this copy never announced the session. That gives it a chance to clear a reminder left by a crash. Quiet updates use at most four slots outside the queues. The plugin tracks up to 256 open requests, 512 open and closing combined, 256 deletions and 256 short-lived messages. At a full limit it can miss new work. Quit notices are best effort.

The fixtures in `fixtures/wp06/opencode/plugin-v2/` are sanitized OpenCode 2.6.7 events. See the WP-06 entry in `contracts/CHANGES.md`.

## Wire format (plugin to receiver)

`POST http://127.0.0.1:<port>/e/<secret>`, headers `Content-Type: application/json`, `X-Busyholm-Token`, `X-Busyholm-Agent: opencode`. Body, at most 4 KiB, closed key set:

`v` (1), `agent` ("opencode"), `type`, `sid`, `psid?`, `rid?`, `activity?`, `error?`, `tok?`, `et`, `pid`

`type` is one of `session.created`, `session.deleted`, `session.busy`, `session.limited`, `session.idle`, `session.error`, `permission.asked`, `permission.replied`, `question.asked`, `question.replied`, `tool.after`, `tokens`. `sid`, `psid`, `rid` are SHA-256 hex of the session, parent session and request ids: the raw ids never leave OpenCode. `activity` and `error` are classes derived from a tool or error NAME. `tok` is a count. `et` is the machine clock in ms. `pid` is the process id of the OpenCode that speaks: when that process is gone and Busyholm saw it as an OpenCode, its sessions are over, also while another OpenCode runs on. The end counts only when every sender the session was heard from gave a process number and all of them are gone; one message without a number, or from a number that is not an OpenCode on this Mac, keeps the session. A process number is local to one machine, so a sender forwarded from another machine or a container whose number matches a local OpenCode cannot be told apart and ends with it. Without a number (an older plugin) a session ends only when no OpenCode is left. `session.limited` (OpenCode 1) is a retry that waits for a used-up OpenCode plan or for a limit the provider calls a usage limit; a limit worded otherwise still counts as working, for up to two hours, and any other retry counts as work. The mapper refuses any other key, a raw id, a body over 4 KiB, or a key that does not belong to the type.

What the plugin never reads into the posted object: prompts, replies, tool arguments or output, file paths, titles, commands, error messages, the project directory, permission patterns. Subagent sessions carry `psid` when their parent is known. Nothing is written to disk. Session and request IDs are kept as one-way fingerprints in memory only. They disappear when the process ends.

## How the OpenCode poll stays out of the big tables

`SESSION_QUERY` selects ten id, clock and counter columns from `session` and nothing else. Its query plan is `SCAN session` plus a temp b-tree for the ORDER BY (no index covers `time_updated`; about 1 ms on 3,600 rows in a fixture, 35 ms on this Mac's real 5.4 GB database for the first look, 0.6 ms after). On top of that the connection is read-only, `query_only`, has no busy wait, and carries a SQLite authorizer that refuses to read any other table or column; `columns_read()` reports what it saw. A closed, clean database (no `-wal` or `-shm` next to it) is opened `immutable` so SQLite does not create those files in OpenCode's folder.

## Decisions and limits

- **Poll events are `inferred`.** `time_updated` moving means "something happened"; the first move after quiet is `turn_start`, later moves are `heartbeat` (with `tokens_delta`), 90 s of no change is `turn_end`. A title edit also moves it, so a poll-only user can see a short false "working".
- **agy `working` means a request line in the last 90 s.** Measured on this Mac the lines come about every 3 s, gaps of 1 to 10 s are normal and up to a minute happens, so the 15 s window the research first suggested would flicker. 90 s matches SPEC 5.5.
- **The scanner reports processes, not sessions.** OpenCode runs many sessions per process; see the WP-06 entry in `contracts/CHANGES.md` for how presence and sessions should be combined.
- **Windows and Linux are compiled, not run.** `cargo check --target x86_64-pc-windows-msvc --no-default-features` and `--target x86_64-unknown-linux-gnu --no-default-features` pass; the Linux `/proc/<pid>/stat` parser and the Windows FILETIME conversion have unit tests that run everywhere. The real OS calls have only been exercised on macOS.
- **Unverified data paths.** macOS is measured. Linux paths are the same relative paths (docs). Windows: OpenCode `%USERPROFILE%\.local\share\opencode` (docs and source) with `%APPDATA%\opencode` as a fallback candidate because one release note says otherwise; agy `%USERPROFILE%\.gemini\antigravity-cli` is from a free-model lead and is unverified.
- **The agy log format is read from observation** (glog prefix, `http_helpers.go` `URL:` lines). If a future agy build changes it, the reader sees no request lines and reports only presence.

## Tests

- `cargo test -p busyholm-collector-wp06` (Rust, includes a real-process timing test that takes about 10 s and a Node end-to-end test through the real receiver; skips Node tests if `node` is missing).
- `npm run test:wp06` (plugin simulated run; also passes under `bun test`, OpenCode's runtime).
- `node collector-wp06/plugin/test/opencode2-live.mjs --mode capture --plugin collector-wp06/plugin/busyholm.js --opencode /path/to/opencode` is the disposable-environment live proof harness; it needs an OpenCode 2.6.7 binary and writes its evidence under `--out`.
- Optional smoke runs against real data, printing only counts and timings: `BUSYHOLM_REAL_OPENCODE_DB=... cargo test -p busyholm-collector-wp06 -- --ignored real_database`, `BUSYHOLM_REAL_AGY_ROOT=... ... real_agy`.
