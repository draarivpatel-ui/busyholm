# Changelog

## 0.1.13

- OpenCode questions and alerts clear when the OpenCode process that opened them is gone, even while another OpenCode runs (not yet for OpenCode Desktop on a Mac or Linux). They stay while another running OpenCode also speaks for the session, and a child session another server keeps alive keeps its question.
- OpenCode 1 shows a used-up OpenCode plan, or a limit the provider calls a usage limit, as limited instead of working.
- Claude Code questions are labelled as questions and counted once.
- OpenCode 2 workspaces that share a folder keep their running turns separate.
- On a Mac, a Claude Code permission or question that is already waiting when Busyholm starts is now shown. If the hooks have worked before, it shows right away; if not, it shows when Claude's own reminder comes, about six seconds after the request. Another tool ending no longer hides the wait, and a session file left over from before the Mac last started does not count.
- Codex: a stop that arrives before its start still finishes the turn, in a chat Busyholm has not seen before or a resumed one, and a late end of an earlier turn no longer makes Busyholm ignore your answer.

Reconnect OpenCode in Settings, then restart OpenCode 1.

## 0.1.12

- OpenCode answers can clear reminders even after a lost confirmation or hundreds of other approvals. Stopping a turn clears its questions. Deleting a session can clear a reminder left by a previous OpenCode process.
- Reloading in OpenCode 2 keeps track of running turns. Pending messages carry over if the old plugin stops before the new one starts.
- The optional Claude Code status line switch adds your current usage, and a time when it is likely to run out.

Reconnect OpenCode in Settings to update the plugin. If two questions are open in one session when Busyholm restarts, the first can still ring again.
