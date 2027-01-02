# Changelog

## 0.1.16

- Restarting Busyholm keeps older keyed OpenCode requests hidden behind a newer request in the same session.
- When 64 agent rows are present, a new open request can replace the oldest confirmed finished row that has no helper beneath it. Rows that are not confirmed finished keep their place.
- A late or repeated Codex prompt of the same turn no longer closes the question that turn is still asking.
- The strip and Details use the collector's message order rather than the clock, so moving the clock back cannot make an old open hide a newer answer.
- Delete everything uses the disconnect preview it showed and refuses if those files changed before anything is stopped or deleted. The preview says when your changes to a Busyholm hook or status line will be removed.
- The privacy text now says exactly which local restart and install undo records exist and when they are removed.

## 0.1.15

- On a Mac, Busyholm finds OpenCode's plugin folder when a shell profile moves it with `OPENCODE_CONFIG_DIR` or `XDG_CONFIG_HOME` and the app is opened from the Dock or at login. A plugin in the old folder is shown there, so you can disconnect it first.
- A login shell that stops at the first failed command, as Nushell does, no longer hides a moved Claude Code or Codex folder when only one of them is moved.
- The new file tag stays on one line beside a long path.

## 0.1.14

- The Details window wraps long project names and status lines instead of cutting them off.
- A narrow Settings window stacks menus, sliders, fields and buttons under their text, so they no longer run off the side.
- First run fits a narrow window, including the buttons at the bottom and the three strip sizes. Very long file paths wrap instead of running off their cards.

## 0.1.13

- OpenCode questions and alerts clear when the OpenCode process that opened them is gone, even while another OpenCode runs (not yet for OpenCode Desktop on a Mac or Linux). They stay while another running OpenCode also speaks for the session, and a question from a helper that another server still runs stays.
- OpenCode 1 shows a used-up OpenCode plan, or a limit the provider calls a usage limit, as limited instead of working.
- Claude Code questions are labelled as questions and counted once. A question that was already on screen when you connected Claude or started Busyholm can still be called a permission.
- OpenCode 2 workspaces that share a folder keep their running turns separate.
- Codex: a turn now shows as finished even when its stop arrives before its start. A late stop of an earlier turn no longer makes Busyholm ignore your answer.
- After an update of the OpenCode plugin, an OpenCode question can stay until no OpenCode runs. A question that was waiting when Busyholm restarted can stay even after every OpenCode is closed, until you use that chat again or, on a Mac, restart the computer.

Reconnect OpenCode in Settings, then restart OpenCode 1.

## 0.1.12

- OpenCode answers can clear reminders even after a lost confirmation or hundreds of other approvals. Stopping a turn clears its questions. Deleting a session can clear a reminder left by a previous OpenCode process.
- Reloading in OpenCode 2 keeps track of running turns. Pending messages carry over if the old plugin stops before the new one starts.
- The optional Claude Code status line switch adds your current usage, and a time when it is likely to run out.

Reconnect OpenCode in Settings to update the plugin. If two questions are open in one session when Busyholm restarts, the first can still ring again.
