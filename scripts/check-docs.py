#!/usr/bin/env python3
"""Documentation guardrails for TimeTrack.

Checks, across every project Markdown file:
- relative links resolve to an existing file, and #anchors match a heading
- every ADR has a "Status:" line and appears in docs/adr/README.md
- retired phrases from the pre-socket / Linux-only era do not reappear

Called by scripts/check-docs.sh (and CI through scripts/check-arch.sh).
"""

from __future__ import annotations

import re
import sys
import unicodedata
from pathlib import Path

ROOT = Path(sys.argv[1] if len(sys.argv) > 1 else ".").resolve()

STALE_PHRASES = [
    "service on the bus",
    "Service bus-name ownership",
    "A time tracker for Linux.",
    "same single-instance trick as the service",
]

LINK_RE = re.compile(r"!?\[[^\]]*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
EXTERNAL_PREFIXES = (
    "http://",
    "https://",
    "mailto:",
    "tel:",
    "ftp://",
)


def markdown_files() -> list[Path]:
    files: list[Path] = []
    for path in sorted(ROOT.glob("*.md")):
        files.append(path)
    for base in ("docs", "packaging"):
        d = ROOT / base
        if d.is_dir():
            files.extend(sorted(d.rglob("*.md")))
    return files


def outside_fences(text: str) -> list[tuple[int, str]]:
    """Yield (line_no, line) outside fenced code blocks."""
    in_fence = False
    fence = ""
    out: list[tuple[int, str]] = []
    for i, line in enumerate(text.splitlines(), start=1):
        stripped = line.lstrip()
        if not in_fence:
            if stripped.startswith("```") or stripped.startswith("~~~"):
                in_fence = True
                fence = stripped[:3]
                continue
            out.append((i, line))
        else:
            if stripped.startswith(fence):
                in_fence = False
    return out


def slugify(heading: str) -> str:
    """GitHub-style heading anchor: lowercase, drop punctuation, spaces to '-'."""
    text = heading.strip().lower()
    kept = []
    for ch in text:
        if ch.isalnum() or ch in (" ", "-", "_"):
            kept.append(ch)
    slug = "".join(kept).replace(" ", "-")
    return slug


def headings(path: Path) -> set[str]:
    text = path.read_text(encoding="utf-8")
    slugs: set[str] = set()
    seen: dict[str, int] = {}
    in_fence = False
    for line in text.splitlines():
        stripped = line.lstrip()
        if stripped.startswith("```") or stripped.startswith("~~~"):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        m = re.match(r"^#{1,6}\s+(.*?)\s*#*$", line)
        if not m:
            continue
        base = slugify(m.group(1))
        # GitHub suffixes repeated headings with -1, -2, ...
        n = seen.get(base, 0)
        seen[base] = n + 1
        slugs.add(base if n == 0 else f"{base}-{n}")
    return slugs


def main() -> int:
    errors: list[str] = []
    files = markdown_files()
    slug_cache: dict[Path, set[str]] = {}
    checked_links = 0

    for path in files:
        text = path.read_text(encoding="utf-8")
        rel = path.relative_to(ROOT)

        # Retired phrases.
        for phrase in STALE_PHRASES:
            for line_no, line in outside_fences(text):
                if phrase in line:
                    errors.append(
                        f"{rel}:{line_no}: retired phrase {phrase!r} (say what is true now)"
                    )

        # Relative links and anchors.
        for line_no, line in outside_fences(text):
            # Ignore markdown inside inline code spans.
            cleaned = re.sub(r"`[^`]*`", "", line)
            for m in LINK_RE.finditer(cleaned):
                target = m.group(1).strip()
                if not target or target.startswith(EXTERNAL_PREFIXES) or target.startswith("www."):
                    continue
                target = target.split("\"", 1)[0]
                if "#" in target:
                    file_part, anchor = target.split("#", 1)
                else:
                    file_part, anchor = target, ""
                file_part = file_part.split("?", 1)[0]
                if not file_part:
                    dest = path
                else:
                    from urllib.parse import unquote

                    dest = (path.parent / unquote(file_part)).resolve()
                    try:
                        dest.relative_to(ROOT)
                    except ValueError:
                        errors.append(
                            f"{rel}:{line_no}: link target escapes the repository: {target}"
                        )
                        continue
                checked_links += 1
                if not dest.exists():
                    errors.append(f"{rel}:{line_no}: broken link target: {target}")
                    continue
                if anchor and dest.is_file():
                    if dest not in slug_cache:
                        slug_cache[dest] = headings(dest)
                    if anchor not in slug_cache[dest]:
                        errors.append(
                            f"{rel}:{line_no}: anchor #{anchor} not found in {dest.relative_to(ROOT)}"
                        )

    # ADR lint.
    adr_dir = ROOT / "docs" / "adr"
    index = adr_dir / "README.md"
    index_text = index.read_text(encoding="utf-8") if index.exists() else ""
    if not index.exists():
        errors.append("docs/adr/README.md: missing ADR index")
    adrs = sorted(p for p in adr_dir.glob("[0-9][0-9][0-9][0-9]-*.md"))
    for adr in adrs:
        text = adr.read_text(encoding="utf-8")
        if not any(line.startswith("Status:") for line in text.splitlines()):
            errors.append(f"docs/adr/{adr.name}: missing a 'Status:' line")
        if adr.name not in index_text:
            errors.append(
                f"docs/adr/{adr.name}: missing from docs/adr/README.md index"
            )
    for m in re.finditer(r"\(([0-9]{4}-[^)]+\.md)\)", index_text):
        if not (adr_dir / m.group(1)).exists():
            errors.append(
                f"docs/adr/README.md: indexed ADR does not exist: {m.group(1)}"
            )

    if errors:
        print("Documentation checks FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1
    print(
        f"Documentation checks passed: {len(files)} Markdown files, "
        f"{checked_links} relative links, {len(adrs)} ADRs."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
