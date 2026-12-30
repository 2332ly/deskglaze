"""Report an assistant event to DeskGlaze locally. Accepts an explicit state or JSON on stdin."""
import argparse
import json
import os
from pathlib import Path
import sys
import tempfile
import time

EVENTS = {
    "UserPromptSubmit": "running", "PermissionRequest": "waiting",
    "Notification": "waiting", "Stop": "done", "agent-turn-complete": "done",
}
SOURCES = {"codex": "Codex", "claude": "Claude", "local": "AI"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", choices=SOURCES)
    parser.add_argument("state", nargs="?", choices=("running", "waiting", "done", "error", "clear"))
    parser.add_argument("--label", help="Short label shown on the desktop")
    parser.add_argument("--progress", type=int)
    parser.add_argument("--used", type=int)
    parser.add_argument("--limit", type=int)
    parser.add_argument("--reset")
    parser.add_argument("--event", help="JSON event as an argument instead of stdin")
    args = parser.parse_args()
    state = args.state
    if not state:
        try:
            event = json.loads(args.event if args.event is not None else sys.stdin.buffer.read(1048577))
            state = EVENTS.get(event.get("hook_event_name") or event.get("type"))
        except (ValueError, TypeError, AttributeError):
            parser.error("expected a JSON event or explicit state")
        if not state:
            return  # Ignore unrelated hooks. Never store event bodies.
    if args.progress is not None and not 0 <= args.progress <= 100:
        parser.error("progress must be between 0 and 100")
    if (args.used is None) != (args.limit is None) or (args.used is not None and (args.used < 0 or args.limit <= 0)):
        parser.error("provide nonnegative --used together with positive --limit")
    folder = Path(os.environ["APPDATA"]) / "DeskGlaze" / "plugins-data" / "ai-assistant" / "files"
    target = folder / (args.source + ".json")
    if state == "clear":
        target.unlink(missing_ok=True)
        return
    payload = dict(state=state, at=time.time_ns() // 1_000_000, label=(args.label or SOURCES[args.source])[:48],
                   progress=args.progress, used=args.used, limit=args.limit, reset=(args.reset or "")[:48])
    folder.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=folder, delete=False, encoding="utf-8") as output:
        tmp = Path(output.name)
        json.dump(payload, output, ensure_ascii=False)
    try:
        os.replace(tmp, target)
    finally:
        tmp.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
