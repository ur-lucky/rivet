"""Keep the existing loopback CLI fixture available to separate GitHub action steps."""
import os
from pathlib import Path
import threading

from workflow import Workflow


def main():
    ready = Path(os.environ["RIVET_FIXTURE_ENV"])
    fixture = Workflow()
    try:
        fixture.setUp()
        (fixture.root / "rivet.json").rename(fixture.root / "game config.json")
        (fixture.root / "place build.rbxlx").write_bytes(b'<roblox version="4"/>')
        settings = (
            f"RIVET_TEST_PROJECT={fixture.root}\n"
            f"RIVET_TEST_API_URL=http://127.0.0.1:{fixture.db.server_port}\n"
        )
        temporary = ready.with_suffix(".tmp")
        temporary.write_bytes(settings.encode("utf-8"))
        temporary.replace(ready)
        threading.Event().wait(300)
    finally:
        fixture.doCleanups()


if __name__ == "__main__":
    main()
