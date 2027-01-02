#!/usr/bin/env python3
"""Real macOS proof for Settings > Strip > Only when needed. Invented homes and fixture agents only."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

CHECKS = []


def rec(name, ok, detail=""):
    detail = str(detail)
    CHECKS.append((name, bool(ok), detail))
    print(("PASS " if ok else "FAIL ") + name + ((" | " + detail) if detail else ""), flush=True)


def run(cmd, check=True, capture=False, env=None):
    p = subprocess.run(cmd, text=True, stdout=subprocess.PIPE if capture else None,
                       stderr=subprocess.STDOUT if capture else None, env=env)
    if check and p.returncode != 0:
        raise RuntimeError("command failed %s: %s" % (cmd, p.stdout if capture else ""))
    return p


def jdump(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")


def read_log(path):
    if not path.exists():
        return []
    out = []
    for line in path.read_text(errors="replace").splitlines():
        try:
            out.append(json.loads(line))
        except json.JSONDecodeError:
            pass
    return out


def wait_event(log, pred, since=0, timeout=20):
    end = time.time() + timeout
    while time.time() < end:
        events = read_log(log)
        for i in range(since, len(events)):
            if pred(events[i]):
                return i, events[i]
        time.sleep(0.15)
    events = read_log(log)
    for i in range(since, len(events)):
        if pred(events[i]):
            return i, events[i]
    return None, None


def visibility(value):
    return lambda e: e.get("event") == "strip_visibility" and e.get("data", {}).get("visible") is value


def initially_hidden(e):
    if e.get("event") == "strip_visibility":
        return e.get("data", {}).get("visible") is False and e.get("data", {}).get("reason") == "only_when_needed"
    return e.get("event") == "visibility_ack" and e.get("data", {}).get("visible") is False


def start_line():
    return lambda e: e.get("event") == "start"


def isolated_env(root):
    home = root / "home"
    data = root / "data"
    appdata = home / "Library" / "Application Support"
    for d in (home, data, appdata, home / ".claude", home / ".codex", home / ".config", home / ".local" / "share"):
        d.mkdir(parents=True, exist_ok=True)
    env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "TMPDIR": os.environ.get("TMPDIR", "/tmp"), "LANG": "en_US.UTF-8"}
    env.update({
        "HOME": str(home),
        "USERPROFILE": str(home),
        "APPDATA": str(appdata),
        "CLAUDE_CONFIG_DIR": str(home / ".claude"),
        "CODEX_HOME": str(home / ".codex"),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_DATA_HOME": str(home / ".local" / "share"),
        "BUSYHOLM_DATA_DIR": str(data),
        "BUSYHOLM_NO_ONBOARDING": "1",
    })
    return home, data, env


def clean_cmd(argv, env):
    return ["/usr/bin/env", "-i", *(k + "=" + v for k, v in env.items()), *argv]


class App:
    def __init__(self, binary, root, extra, exit_after):
        self.home, self.data, self.env = isolated_env(root)
        self.log = root / "testlog.jsonl"
        self.stdout_path = root / "stdout.txt"
        self.stdout = open(self.stdout_path, "wb")
        argv = [str(binary), "--data-dir", str(self.data), "--test-log", str(self.log), "--exit-after", str(exit_after), *extra]
        self.proc = subprocess.Popen(clean_cmd(argv, self.env), env=self.env, stdout=self.stdout, stderr=subprocess.STDOUT)
        self.exit_after = exit_after

    def stop(self):
        try:
            rc = self.proc.wait(timeout=self.exit_after + 20)
        except subprocess.TimeoutExpired:
            self.proc.terminate()
            try:
                rc = self.proc.wait(10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                rc = self.proc.wait(10)
        self.stdout.close()
        return rc


def write_settings(repo, data, only):
    source = repo / "fixtures" / "contracts" / "settings.v2" / "valid" / "001-defaults-full.json"
    s = json.loads(source.read_text())
    s["strip"]["only_when_needed"] = only
    s["sound"]["bell"] = False
    s["notifications"] = {"needs_you": False, "renotify": False, "long_turn": False, "errors": False}
    jdump(data / "settings.json", s)


def make_mock(repo, root):
    dest = root / "mock"
    valid = dest / "snapshot.v2" / "valid"
    valid.mkdir(parents=True, exist_ok=True)
    snap = repo / "fixtures" / "contracts" / "snapshot.v2" / "valid"
    calm = (snap / "002-one-working-shell.json").read_text()
    seq = [
        ("00-calm-a.json", calm),
        ("01-calm-b.json", calm),
        ("02-calm-c.json", calm),
        ("02d-calm-before-need.json", calm),
        ("03-needs-you.json", (snap / "005-needs-you-permission.json").read_text()),
        ("04-calm-after-need-a.json", calm),
        ("05-calm-after-need-b.json", calm),
        ("06-calm-after-need-c.json", calm),
        ("07-error.json", (snap / "008-error.json").read_text()),
        ("08-calm-after-error-a.json", calm),
        ("09-calm-after-error-b.json", calm),
        ("10-calm-after-error-c.json", calm),
        ("11-limited.json", (snap / "009-limited-with-reset.json").read_text()),
        ("12-calm-after-limit-a.json", calm),
        ("13-calm-after-limit-b.json", calm),
    ]
    for name, text in seq:
        (valid / name).write_text(text)
    moment_dir = dest / "moment.v1" / "valid"
    moment_dir.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(repo / "fixtures" / "contracts" / "moment.v1" / "valid" / "001-kind-turn-end.json", moment_dir / "001-kind-turn-end.json")
    ledger_dir = dest / "ledger.v1" / "valid"
    ledger_dir.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(repo / "fixtures" / "contracts" / "ledger.v1" / "valid" / "002-one-claude-day.json", ledger_dir / "002-one-claude-day.json")
    return dest


_SCREEN_SIZE = None


def screen_size(work):
    global _SCREEN_SIZE
    if _SCREEN_SIZE:
        return _SCREEN_SIZE
    src = work / "screen.swift"
    exe = work / "screen-size"
    src.write_text('import AppKit\nif let s = NSScreen.screens.first { print("\\(Int(s.frame.width)) \\(Int(s.frame.height))") } else { print("1440 900") }\n')
    run(["swiftc", "-O", str(src), "-o", str(exe)])
    parts = run([str(exe)], capture=True).stdout.split()
    _SCREEN_SIZE = (int(parts[0]), int(parts[1]))
    return _SCREEN_SIZE


def strip_capture_box(log):
    for e in reversed(read_log(log)):
        if e.get("event") != "placement":
            continue
        logical = e.get("data", {}).get("logical")
        if not (isinstance(logical, list) and len(logical) == 4):
            continue
        x, y, w, h = [float(v) for v in logical]
        if w <= 0 or h <= 0:
            continue
        above = 32
        below = 24
        left = int(round(x))
        top = max(0, int(round(y)) - above)
        return (left, top, int(round(w)), int(round(h)) + above + below)
    return None


def capture(name, mode, out, work, log):
    box = strip_capture_box(log)
    source = "placement"
    if box is None:
        w, h = screen_size(work)
        rh = min(155, h)
        box = (0, max(0, h - rh), w, rh)
        source = "screen"
    png = out / (mode + "-" + name + ".png")
    run(["screencapture", "-x", "-R" + ",".join(map(str, box)), str(png)])
    run(["sips", "-Z", "1000", str(png)], capture=True)
    size = png.stat().st_size
    rec(mode + " screenshot " + name, size > 500 and size < 390000,
        "%d bytes, %s box %s" % (size, source, ",".join(map(str, box))))
    return png


def proof_capture(name, mode, out, work, log):
    # A visible strip needs one beat for WebKit to paint it; hiding is synchronous but the
    # same pause keeps the evidence procedure identical in both directions.
    time.sleep(1.0)
    return capture(name, mode, out, work, log)


def bmp_bytes(path, work, tag):
    bmp = work / (tag + ".bmp")
    run(["sips", "-s", "format", "bmp", str(path), "--out", str(bmp)], capture=True)
    data = bmp.read_bytes()
    bmp.unlink()
    return data


def set_appearance(dark):
    value = "true" if dark else "false"
    prefix = 'tell application "System Events" to tell appearance preferences to '
    run(["osascript", "-e", prefix + "set dark mode to " + value])
    time.sleep(1.5)
    got = run(["osascript", "-e", prefix + "get dark mode"], capture=True).stdout.strip()
    rec(("dark" if dark else "light") + " appearance set", got == value, got)


def hidden_stats_stop(log, start_t, end_t):
    stats = [e.get("data", {}) for e in read_log(log)
             if e.get("event") == "page_stats" and start_t + 0.7 < e.get("t", 0) < end_t - 0.2
             and e.get("data", {}).get("mode") == "hidden"]
    pairs = {(s.get("ticks"), s.get("drawn")) for s in stats}
    rec("hidden renderer is at 0 fps", len(stats) >= 2 and len(pairs) == 1,
        "%d stats, counters %s" % (len(stats), sorted(pairs)))
    rec("hidden stats are counts only", all(s.get("visible") is False and s.get("errors") == 0 for s in stats))


def visibility_reason(e):
    return e.get("data", {}).get("reason")


def window_nonactivating(e):
    d = e.get("data", {})
    return e.get("event") == "window" and d.get("label") == "strip" and d.get("nonactivating") is True and d.get("can_become_key") is False


def drew_frame(e):
    return e.get("event") == "page_stats" and (e.get("data", {}).get("drawn") or 0) > 0


def hidden_start_time(log, event):
    if event.get("event") == "strip_visibility":
        return event.get("t", 0)
    for e in read_log(log):
        d = e.get("data", {})
        if e.get("event") == "window" and d.get("label") == "strip":
            return e.get("t", event.get("t", 0))
    return event.get("t", 0)


def run_leg(mode, dark, binary, repo, out, work):
    set_appearance(dark)
    leg = out / mode
    leg.mkdir(parents=True, exist_ok=True)

    # Before the setting: the same calm strip stays visible.
    before_root = leg / "before"
    before_root.mkdir(parents=True, exist_ok=True)
    home, data, env = isolated_env(before_root)
    write_settings(repo, data, False)
    probe = App(binary, before_root, ["--mock-collector", str(repo / "fixtures" / "contracts"), "--mock-static", "--mock-fixture", "one-working-shell", "--test-freeze"], 10)
    idx, started = wait_event(probe.log, start_line(), timeout=15)
    rec(mode + " baseline app starts", started is not None)
    vi, shown = wait_event(probe.log, visibility(True), timeout=15)
    rec(mode + " baseline strip visible before the choice", shown is not None)
    di, drew = wait_event(probe.log, drew_frame, since=(vi or 0) + 1, timeout=15)
    rec(mode + " baseline strip paints", drew is not None)
    capture("before", mode, leg, work, probe.log)
    rc = probe.stop()
    rec(mode + " baseline exits cleanly", rc == 0, "rc " + str(rc))

    # The proof leg: unknown attention starts visible for safety, the first calm snapshot hides it
    # after the dwell, then needs-you, error and limited each bring it back.
    root = leg / "run"
    root.mkdir(parents=True, exist_ok=True)
    mock = make_mock(repo, root)
    home, data, env = isolated_env(root)
    write_settings(repo, data, True)
    app = App(binary, root, ["--mock-collector", str(mock), "--test-freeze"], 52)
    idx, started = wait_event(app.log, start_line(), timeout=15)
    rec(mode + " app starts with invented agents", started is not None)
    wi, win = wait_event(app.log, window_nonactivating, since=(idx or 0) + 1, timeout=10)
    rec(mode + " strip window does not activate", win is not None)

    hi, first_hide = wait_event(app.log, initially_hidden, timeout=18)
    rec(mode + " strip hides when calm", first_hide is not None,
        visibility_reason(first_hide) if first_hide else "no hidden event or acknowledgement")
    proof_capture("hidden", mode, leg, work, app.log)

    si, first_show = wait_event(app.log, visibility(True), since=(hi or 0) + 1, timeout=10)
    rec(mode + " permission need brings the strip back", first_show is not None)
    proof_capture("back", mode, leg, work, app.log)

    h2i, second_hide = wait_event(app.log, visibility(False), since=(si or 0) + 1, timeout=10)
    rec(mode + " strip hides again after the dwell", second_hide is not None and visibility_reason(second_hide) == "only_when_needed",
        visibility_reason(second_hide) if second_hide else "no second hide")
    proof_capture("gone", mode, leg, work, app.log)
    if first_hide and first_show:
        hidden_stats_stop(app.log, hidden_start_time(app.log, first_hide), first_show.get("t", 0))

    ei, error_show = wait_event(app.log, visibility(True), since=(h2i or 0) + 1, timeout=10)
    rec(mode + " error brings the strip back", error_show is not None)
    ehi, error_hide = wait_event(app.log, visibility(False), since=(ei or 0) + 1, timeout=12)
    rec(mode + " error clear hides it again", error_hide is not None and visibility_reason(error_hide) == "only_when_needed")
    li, limit_show = wait_event(app.log, visibility(True), since=(ehi or 0) + 1, timeout=12)
    rec(mode + " limit brings the strip back", limit_show is not None)
    lhi, limit_hide = wait_event(app.log, visibility(False), since=(li or 0) + 1, timeout=12)
    rec(mode + " limit clear hides it again", limit_hide is not None and visibility_reason(limit_hide) == "only_when_needed")

    rc = app.stop()
    rec(mode + " proof app exits cleanly", rc == 0, "rc " + str(rc))
    shots = [leg / (mode + "-" + n + ".png") for n in ("hidden", "back", "gone")]
    visible = leg / (mode + "-back.png")
    rec(mode + " hidden screenshots differ from the visible strip",
        all(p.exists() for p in shots) and all(bmp_bytes(leg / (mode + "-" + n + ".png"), work, mode + "-" + n) != bmp_bytes(visible, work, mode + "-back") for n in ("hidden", "gone")))
    rec(mode + " before screenshot shows the strip",
        (leg / (mode + "-before.png")).exists() and (leg / (mode + "-hidden.png")).exists() and bmp_bytes(leg / (mode + "-before.png"), work, mode + "-before") != bmp_bytes(leg / (mode + "-hidden.png"), work, mode + "-hidden-again"))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--binary", required=True)
    ap.add_argument("--repo", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    binary = Path(args.binary).resolve()
    repo = Path(args.repo).resolve()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    (out / "work").mkdir(parents=True, exist_ok=True)
    rec("disposable GitHub macOS worker", os.environ.get("WORKER_KIND") == "github-hosted" and os.environ.get("GITHUB_REPOSITORY") == "draarivpatel-ui/busyholm")
    rec("proof binary exists", binary.is_file(), binary)
    try:
        for mode, dark in (("light", False), ("dark", True)):
            run_leg(mode, dark, binary, repo, out, out / "work")
    finally:
        try:
            set_appearance(False)
        except Exception as e:
            print("appearance restore failed:", e)
    failed = [c for c in CHECKS if not c[1]]
    summary = {"checks": [{"name": n, "ok": ok, "detail": d} for n, ok, d in CHECKS], "failed": len(failed)}
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
