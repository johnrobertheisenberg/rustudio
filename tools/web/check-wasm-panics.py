#!/usr/bin/env python3
"""Static guard against common wasm32 runtime panics in shared Rustudio crates.

`std::time::Instant::now()` and `std::thread::spawn` compile cleanly for
`wasm32-unknown-unknown` in Rust's standard library, then panic unconditionally
at runtime in the browser. Shared crates should use `rustudio_core::time::Instant`
and `rustudio_core::task::spawn_named` (or guard native-only code with
`#[cfg(not(target_arch = "wasm32"))]`).

This script checks crates compiled into `rustudio-web` for obvious unguarded
`std::time::Instant` imports/calls and reports any findings.
"""

from __future__ import annotations

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent.parent

# Directories compiled into wasm32 builds. Files/modules that are strictly
# native-only (gated by `#[cfg(not(target_arch = "wasm32"))]` at their module
# declaration or top of file) are skipped.
WASM_DIRS = [
    "crates/rustudio-web/src",
    "crates/rustudio-core/src",
    "crates/rustudio-render/src",
    "crates/rustudio-engine/src",
    "crates/rustudio-physics/src",
    "crates/rustudio-player/src",
    "crates/rustudio-profiler-ui/src",
]

# Files known to be native-only (only included under `#[cfg(not(target_arch = "wasm32"))]`)
# or intentional wasm32 wrapper definitions.
ALLOWED_FILES = {
    "crates/rustudio-core/src/time.rs",
    "crates/rustudio-core/src/task.rs",
    "crates/rustudio-core/src/bench.rs",
    "crates/rustudio-core/src/studio_content.rs",
    "crates/rustudio-core/src/file_sync.rs",
    "crates/rustudio-render/src/render_thread.rs",
    "crates/rustudio-player/src/app.rs",
}

NATIVE_FILE_CFG_RE = re.compile(r"#!\[cfg\(not\(target_arch\s*=\s*\"wasm32\"\)\)\]")
STD_INSTANT_RE = re.compile(r"\bstd::time::Instant\b")


def is_line_wasm_guarded(lines: list[str], idx: int) -> bool:
    """Return True if a nearby preceding attribute gates out wasm32 or test-only code."""
    start = max(0, idx - 6)
    window = "\n".join(lines[start : idx + 1])
    return (
        'not(target_arch = "wasm32")' in window
        or "#[cfg(test)]" in window
        or "cfg!(not(target_arch = \"wasm32\"))" in window
    )


def main() -> int:
    hits: list[str] = []
    for rel_dir in WASM_DIRS:
        base = ROOT / rel_dir
        if not base.is_dir():
            continue
        for path in sorted(base.rglob("*.rs")):
            rel = path.relative_to(ROOT).as_posix()
            if rel in ALLOWED_FILES or path.name == "tests.rs" or path.name.endswith("_tests.rs"):
                continue
            text = path.read_text(encoding="utf-8", errors="replace")
            if NATIVE_FILE_CFG_RE.search(text[:500]):
                continue
            lines = text.splitlines()
            in_cfg_test = False
            for idx, line in enumerate(lines):
                stripped = line.strip()
                if stripped.startswith("//"):
                    continue
                if stripped == "#[cfg(test)]":
                    in_cfg_test = True
                    continue
                if in_cfg_test:
                    continue
                if STD_INSTANT_RE.search(line) and not is_line_wasm_guarded(lines, idx):
                    hits.append(f"{rel}:{idx + 1}: {stripped}")

    if hits:
        print("Found unguarded std::time::Instant in wasm32-compiled crates (use rustudio_core::time::Instant):", file=sys.stderr)
        for h in hits:
            print(f"  {h}", file=sys.stderr)
        return 1

    print("check-wasm-panics: ok (no unguarded std::time::Instant in shared wasm32 crates)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
