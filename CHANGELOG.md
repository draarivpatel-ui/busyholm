# Changelog

## 0.1.13

- OpenCode questions and alerts clear when the OpenCode process that opened them is gone, even while another OpenCode runs (not yet for OpenCode Desktop on a Mac or Linux).
- OpenCode 1 shows a used-up OpenCode plan, or a limit the provider calls a usage limit, as limited instead of working.
- Claude Code questions are labelled as questions and counted once.
- OpenCode 2 workspaces that share a folder keep their running turns separate.
- On a Mac, a Claude Code permission or question that is already waiting when Busyholm starts is now shown. The Claude Code hooks must be connected.
- Codex: the first turn after you trust the hooks no longer stays on "working" when it is done.

Reconnect OpenCode in Settings, then restart OpenCode 1.

## 0.1.12

- OpenCode answers can clear reminders even after a lost confirmation or hundreds of other approvals. Stopping a turn clears its questions. Deleting a session can clear a reminder left by a previous OpenCode process.
- Reloading in OpenCode 2 keeps track of running turns. Pending messages carry over if the old plugin stops before the new one starts.
- The optional Claude Code status line switch adds your current usage, and a time when it is likely to run out.

Reconnect OpenCode in Settings to update the plugin. If two questions are open in one session when Busyholm restarts, the first can still ring again.
