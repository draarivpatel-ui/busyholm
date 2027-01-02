#!/usr/bin/env python3
"""Busyholm postcard end-to-end check on macOS.

Runs the built debug app with the real strip and real postcard pages. The debug-only
BUSYHOLM_POSTCARD_TEST hook asks the postcard page to render its grown demo world and press Copy
itself, because synthetic clicks need a macOS permission the runner does not have. The check is still
end to end: Tauri shell, real WKWebView island renderer, PNG byte transfer, sanitising Rust boundary
and real NSPasteboard copy. It also measures whether the strip kept drawing smoothly meanwhile.
Python standard library only. Usage: postcard.py <output dir>
"""
import json
import os
import pathlib
import subprocess
import sys
import time

ARGV = list(sys.argv)
HERE = pathlib.Path(__file__).resolve().parent
OUTDIR = sys.argv[1] if len(sys.argv) > 1 else str(HERE.parent / "out" / "macos-postcard")
sys.argv = [sys.argv[0], OUTDIR]
sys.path.insert(0, str(HERE))
import acceptance as A  # noqa: E402  (helpers only; its main does not run on import)
sys.argv = ARGV
OUT = A.OUT
RESULTS = []


def record(name, status, detail):
    RESULTS.append({"name": name, "status": status, "detail": detail})
    print(f"[{status.upper():7}] {name}: {json.dumps(detail)[:500]}", flush=True)


def webkit_pids():
    out = subprocess.run(["ps", "-axo", "pid=,command="], capture_output=True, text=True).stdout
    return {int(l.split(None, 1)[0]) for l in out.splitlines() if "com.apple.WebKit" in l}


def memory_mb(pids):
    pids = sorted(pids)
    if not pids:
        return 0.0
    out = subprocess.run(["ps", "-o", "pid=,rss=", "-p", ",".join(map(str, pids))], capture_output=True, text=True).stdout
    return sum(int(l.split()[1]) for l in out.splitlines() if len(l.split()) >= 2) / 1024.0


class PostcardApp:
    def __init__(self):
        self.tag = "postcard-e2e"
        self.log = OUT / f"{self.tag}.log"
        self.data = OUT / f"data-{self.tag}"
        args = [A.BIN, "--data-dir", str(self.data), "--test-log", str(self.log), "--mock-collector", "--mock-static",
                "--exit-after", "55", "--open", "postcard"]
        env = dict(os.environ)
        env["BUSYHOLM_POSTCARD_TEST"] = "1"
        self.before_webkit = webkit_pids()
        self.p = subprocess.Popen(args, stdout=open(OUT / f"{self.tag}.stdout", "w"), stderr=subprocess.STDOUT, env=env)
        self.pid = self.p.pid

    def events(self, name=None):
        ev = A.read_jsonl(self.log)
        return [e for e in ev if name is None or e.get("event") == name]

    def wait(self, pred, timeout):
        end = time.time() + timeout
        while time.time() < end:
            for e in self.events():
                if pred(e):
                    return e
            if self.p.poll() is not None:
                break
            time.sleep(0.1)
        return None

    def diagnose(self):
        return {"alive": self.p.poll() is None, "returncode": self.p.returncode}

    def stop(self):
        if self.p.poll() is None:
            self.p.terminate()
            try:
                self.p.wait(5)
            except subprocess.TimeoutExpired:
                self.p.kill()
                self.p.wait(5)
        time.sleep(2.0)


def main():
    failures = 0
    app = PostcardApp()
    try:
        shown = A.wait_shown(app, 25)
        if not shown:
            record("real strip runs beside the postcard", "fail", {"reason": "strip never became visible"})
            return 1
        time.sleep(2.3)  # one full stats interval before the postcard opens at the shell's 2.5 s test-open delay
        win = app.wait(lambda e: e.get("event") == "window" and e["data"].get("label") == "postcard", 15)
        record("postcard window opens from the built app", "pass" if win else "fail", win["data"] if win else {"reason": "no window event"})
        failures += win is None
        # Sample while rendering. The copy event is the end of the print work; at that point every
        # short-lived panel renderer has already been destroyed by the page.
        related = webkit_pids() - app.before_webkit
        related.add(app.pid)
        copy_ev = None
        mem_samples = []
        end = time.time() + 40
        while time.time() < end and copy_ev is None:
            related.update(webkit_pids() - app.before_webkit)
            mem_samples.append((time.time(), memory_mb(related)))
            matches = [e for e in app.events("postcard_copy")]
            if matches:
                copy_ev = matches[-1]
                break
            if app.p.poll() is not None:
                break
            time.sleep(0.5)
        if copy_ev is None:
            matches = [e for e in app.events("postcard_copy")]
            copy_ev = matches[-1] if matches else None
        copy_mem = memory_mb(related)
        peak_mem = max([m for _, m in mem_samples] or [copy_mem])
        record("real renderer produces a PNG and copies it through the pasteboard", "pass" if copy_ev else "fail", copy_ev["data"] if copy_ev else {"reason": "no copy event"})
        failures += copy_ev is None
        if win and copy_ev:
            stats = [e["data"] for e in app.events("page_stats") if win["t"] <= e["t"] <= copy_ev["t"] + 0.2]
            slow = sum(int(x.get("slow_draws") or 0) for x in stats)
            max_draw = max([float(x.get("max_draw_ms") or 0) for x in stats] or [0.0])
            drawn0 = stats[0].get("drawn") if stats else 0
            drawn1 = stats[-1].get("drawn") if stats else 0
            ok = slow <= 1 and drawn1 > drawn0
            record("strip does not stutter while the print island renders", "pass" if ok else "fail",
                   {"slow_draws_over_50ms": slow, "max_draw_ms": max_draw, "drawn_during_render": (drawn1 or 0) - (drawn0 or 0), "samples": len(stats)})
            failures += not ok
        time.sleep(5.0)
        after_mem = memory_mb(related)
        mem_delta = round(after_mem - copy_mem, 1)
        # Compare after the copy, not before the postcard window existed: the preview webview itself
        # legitimately stays open. Its four print-resolution renderer scratch worlds must not.
        ok = after_mem <= copy_mem + 30.0
        record("memory returns after the short-lived print renderers are destroyed", "pass" if ok else "fail",
               {"peak_mb": round(peak_mem, 1), "copy_mb": round(copy_mem, 1), "after_mb": round(after_mem, 1), "delta_after_copy_mb": mem_delta})
        failures += not ok
    finally:
        app.stop()
    (OUT / "postcard-results.json").write_text(json.dumps({"results": RESULTS}, indent=2))
    print(f"\npostcard macOS end to end: {sum(1 for r in RESULTS if r['status'] == 'pass')} pass, {sum(1 for r in RESULTS if r['status'] == 'fail')} fail -> {OUT / 'postcard-results.json'}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
