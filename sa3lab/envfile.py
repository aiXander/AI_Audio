"""Load AI_Audio/.env (machine-specific, gitignored) into os.environ. Stdlib only.

`KEY=value` lines; blank lines and `# comments` skipped; optional quotes around the value are
stripped. A variable already set in the environment wins, so a shell override beats the file.
Keys and what they do: `.env.example` at the repo root. The shell scripts read the same file
through `scripts/env.sh`.
"""
from __future__ import annotations

import os
from pathlib import Path

ENV_FILE = Path(__file__).resolve().parents[1] / ".env"


def load(path: Path = ENV_FILE) -> None:
    try:
        lines = path.read_text().splitlines()
    except OSError:
        return
    for line in lines:
        k, sep, v = line.strip().partition("=")
        if sep and k and not k.startswith("#"):
            os.environ.setdefault(k.strip(), v.strip().strip("'\""))


load()
