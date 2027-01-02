# Changelog

## Unreleased

- On a Mac, Save a postcard makes a papercut PNG of your island as it is now. The preview offers 1920 × 1080 and 1080 × 1350, keeps the last size, and can copy the picture. The card and its file metadata leave out project names, folders, accounts, exact times, limits and counts.

## 0.2.0

- Settings has a new switch, Only when needed, under Strip. It is off at first. Turned on, it hides the strip until an agent needs you, fails or hits a limit. A finished turn does not bring it back.
- If you go back to 0.1.16 or older, that version starts with default settings. Your file is kept as `settings.json.corrupt-<time>`.
- On a Mac, the strip now shows a permission or question already open in Claude Code when Busyholm starts or you connect its hooks. It appears without a sound. It rings only if Claude's own reminder has not gone out yet. This needs a recent version of Claude Code (tested with 2.1.358).
- After a restart, Busyholm no longer rings again for an older OpenCode question it already told you about. The first start after this update may still ring once for one. So may a restart after Busyholm could not save, for example on a full disk.
- Delete everything no longer repeats a refusal explanation that is already visible in its question.

## 0.1.16

- After a restart, Busyholm can now remember earlier OpenCode requests in the same chat that you have not answered. It cannot always do this (see Known limits on the release page).
- After you answer the newest OpenCode request, the strip, card and waiting list follow the older request still waiting without ringing again.
- If Codex reports the same message twice, Busyholm no longer drops a question that is still waiting. If you say no to a command, its alert clears once Busyholm can tell which command it was.
- If you move your Mac's clock back while Busyholm is open, old news no longer brings back a request you already dealt with. If Busyholm is closed then, it can.
- Delete everything now warns you before it removes edited Busyholm entries, including edited copies under other event names. If your agents' settings files change while that question is open, nothing is stopped or deleted.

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
