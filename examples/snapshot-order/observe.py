"""Replay a pinned pair of actions on two SQLite connections; write actual reads as JSONL."""
import argparse
from contextlib import ExitStack, closing
import json
from pathlib import Path
import sqlite3
from tempfile import TemporaryDirectory


def connect(stack, path):
    # Autocommit each write. Only the held reader starts an explicit transaction.
    return stack.enter_context(closing(sqlite3.connect(path, isolation_level=None, timeout=1)))


def revision(connection):
    row, = connection.execute("SELECT revision FROM document")
    return row[0]


def capture(reader, release_early):
    reader.execute("BEGIN")
    revision(reader)  # BEGIN is deferred: the first read establishes the snapshot.
    if release_early:
        reader.commit()  # Deliberate client mistake: the handle outlives its transaction.


def emit(action, args, writer, reader):
    held = "Unopened" if reader is None else {"Captured": revision(reader)}
    state = {"latest": revision(writer), "held": held}
    print(json.dumps({"action": action, "args": args, "state": state}), flush=True)


def replay(case, release_early):
    steps = json.loads(case.read_text())
    if not isinstance(steps, list) or len(steps) != 2:
        raise ValueError("expected two pinned actions, without Init")
    with TemporaryDirectory() as directory, ExitStack() as connections:
        path = Path(directory) / "document.db"
        writer = connect(connections, path)
        if writer.execute("PRAGMA journal_mode=WAL").fetchone() != ("wal",):
            raise RuntimeError("this example needs SQLite WAL mode")
        writer.execute("CREATE TABLE document (revision INTEGER NOT NULL)")
        writer.execute("INSERT INTO document VALUES (1)")

        reader = None
        emit(None, [], writer, reader)
        for step in steps:
            if not isinstance(step, dict) or set(step) != {"action", "args"}:
                raise ValueError("expected only action and args, never a predicted state")
            action, args = step["action"], step["args"]
            match action, args:
                case "State::capture", [] if reader is None:
                    reader = connect(connections, path)
                    capture(reader, release_early)
                case "State::publish", [r] if type(r) is int and 1 <= r <= 2:
                    writer.execute("UPDATE document SET revision = ?", (r,))
                case _:
                    raise ValueError(f"unknown or inapplicable input: {step!r}")
            emit(action, args, writer, reader)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", type=Path)
    parser.add_argument("--release-early", action="store_true",
                        help="commit the held reader's transaction immediately after capture")
    args = parser.parse_args()
    replay(args.case, args.release_early)
