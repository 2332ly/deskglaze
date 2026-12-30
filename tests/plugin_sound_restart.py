"""Windows regression test. Run python tests/plugin_sound_restart.py [deskglaze.exe]."""
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
import time
import wave


def replay(exe, root):
    # Exercise the real WinRT player in a fresh plugin process, without desktop hooks or user data.
    with wave.open(str(root / "silence.wav"), "wb") as wav:
        wav.setparams((1, 2, 24000, 2400, "NONE", "not compressed"))
        wav.writeframes(bytes(4800))
    (root / "main.js").write_text("""
        desk.on('act', async e => {
          const voice = await desk.sound.play('silence.wav', {volume: 0});
          if (!voice.id) throw new Error('playback was skipped');
          await voice.stop();
          desk.sub('stopped-' + e.index);
        });
    """, encoding="utf-8")
    with subprocess.Popen(
        [str(exe.resolve()), "--plugin-host"], cwd=root, env=dict(os.environ, APPDATA=str(root)),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8",
        creationflags=subprocess.CREATE_NO_WINDOW | subprocess.BELOW_NORMAL_PRIORITY_CLASS,
    ) as host:
        messages = queue.Queue()

        def reader():
            for line in host.stdout:
                messages.put(line)
            messages.put(None)

        def send(**msg):
            host.stdin.write(json.dumps(msg) + "\n")
            host.stdin.flush()

        def expect(key, value):
            deadline = time.monotonic() + 8
            while True:
                line = messages.get(timeout=max(0, deadline - time.monotonic()))
                if line is None:
                    raise AssertionError(f"plugin host exited with {host.wait(timeout=5) & 0xffffffff:#x}")
                msg = json.loads(line)
                if msg.get("t") == "error":
                    raise AssertionError(msg)
                if msg.get(key) == value:
                    return

        threading.Thread(target=reader, daemon=True).start()
        try:
            expect("t", "ready")
            send(t="load", id="replay", dir=str(root), file="main.js", data=str(root / "data"),
                 perms=["sound"], api=11, level=11, rev=1, lang="en")
            for index in range(3):
                if index:
                    time.sleep(2.7)  # Longer than the idle playback worker's 2 s timeout.
                send(t="event", id="replay", name="act", data={"index": index})
                expect("sub", f"stopped-{index}")
        finally:
            host.stdin.close()
            try:
                host.wait(timeout=5)
            except subprocess.TimeoutExpired:
                host.kill()
                raise
        if host.returncode:
            raise AssertionError(f"plugin host shutdown failed with {host.returncode:#x}")


if __name__ == "__main__":
    binary = Path(sys.argv[1]) if len(sys.argv) > 1 else Path("target/release/deskglaze.exe")
    with tempfile.TemporaryDirectory() as folder:
        replay(binary, Path(folder).resolve())
    print("Passed 3 silent playback cycles in a single plugin host.")
