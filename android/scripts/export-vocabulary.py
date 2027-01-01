#!/usr/bin/env python3
"""Export built-in VOCAB_PACKS from src/polish.rs into EnglishTerms.java.

Usage:
    python3 android/scripts/export-vocabulary.py
    python3 android/scripts/export-vocabulary.py --check
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

BEGIN_MARKER = "// BEGIN GENERATED VOCAB_PACKS (do not edit; run android/scripts/export-vocabulary.py)"
END_MARKER = "// END GENERATED VOCAB_PACKS"

VOCAB_BLOCK_RE = re.compile(
    r"pub const VOCAB_PACKS:\s*&\[VocabPack\]\s*=\s*&\[(.*?)\n\];",
    re.S,
)
PACK_RE = re.compile(
    r'VocabPack\s*\{\s*'
    r'id:\s*"([^"]+)",\s*'
    r'name:\s*"([^"]+)",\s*'
    r'description:\s*"([^"]+)",\s*'
    r'default_enabled:\s*(true|false),\s*'
    r'entries:\s*&\[(.*?)\],\s*'
    r'\}',
    re.S,
)
ENTRY_RE = re.compile(r'\(\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*\)')


def unescape_rust_str(raw: str) -> str:
    def repl(match: re.Match[str]) -> str:
        seq = match.group(0)
        if seq.startswith("\\u{") and seq.endswith("}"):
            return chr(int(seq[3:-1], 16))
        mapping = {
            "\\n": "\n",
            "\\r": "\r",
            "\\t": "\t",
            "\\\\": "\\",
            '\\"': '"',
            "\\'": "'",
            "\\0": "\0",
        }
        if seq in mapping:
            return mapping[seq]
        raise ValueError(f"Unsupported Rust escape sequence: {seq!r}")

    return re.sub(r"\\(?:u\{[0-9a-fA-F]+\}|.)", repl, raw)


def escape_java_str(text: str) -> str:
    out: list[str] = []
    for ch in text:
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\r":
            out.append("\\r")
        elif ch == "\t":
            out.append("\\t")
        elif ch == "\u200c":
            out.append("\\u200c")
        elif ord(ch) < 0x20:
            out.append(f"\\u{ord(ch):04x}")
        else:
            out.append(ch)
    return "".join(out)


def parse_vocab_packs(polish_rs: str) -> list[dict[str, object]]:
    block_match = VOCAB_BLOCK_RE.search(polish_rs)
    if not block_match:
        raise ValueError("Could not locate `pub const VOCAB_PACKS` in src/polish.rs")
    body = block_match.group(1)

    packs: list[dict[str, object]] = []
    seen_raw: dict[str, str] = {}
    pack_matches = list(PACK_RE.finditer(body))
    if not pack_matches:
        raise ValueError("No VocabPack definitions found inside VOCAB_PACKS")
    if body.count("VocabPack {") != len(pack_matches):
        raise ValueError(
            f"Parsed {len(pack_matches)} packs but found {body.count('VocabPack {')} VocabPack blocks"
        )

    for pm in pack_matches:
        pack_id, name, desc, default_enabled, entries_body = pm.groups()
        # Strip line comments inside entries_body before validating tuple count.
        cleaned_entries = re.sub(r"//.*", "", entries_body)
        entry_matches = list(ENTRY_RE.finditer(cleaned_entries))
        remainder = ENTRY_RE.sub("", cleaned_entries)
        if re.search(r"[^,\s]", remainder):
            raise ValueError(
                f"Unexpected unparsed token in pack {pack_id!r}: {remainder.strip()[:80]!r}"
            )
        entries: list[tuple[str, str]] = []
        for em in entry_matches:
            src = unescape_rust_str(em.group(1))
            dst = unescape_rust_str(em.group(2))
            if src in seen_raw:
                raise ValueError(
                    f"Duplicate raw entry {src!r} in pack {pack_id!r} (already in {seen_raw[src]!r})"
                )
            seen_raw[src] = pack_id
            entries.append((src, dst))

        packs.append(
            {
                "id": pack_id,
                "name": name,
                "description": desc,
                "default_enabled": default_enabled == "true",
                "entries": entries,
            }
        )

    return packs


def render_java_block(packs: list[dict[str, object]]) -> str:
    total = sum(len(p["entries"]) for p in packs)
    lines = [
        f"    {BEGIN_MARKER}",
        f"    // Total entries: {total} across {len(packs)} packs from src/polish.rs VOCAB_PACKS.",
        "    private static final String[] BUILT_IN_ENTRIES = {",
    ]
    for pack in packs:
        entries: list[tuple[str, str]] = pack["entries"]  # type: ignore[assignment]
        default_flag = "true" if pack["default_enabled"] else "false"
        lines.append(
            f"        // Pack: {pack['id']} — {pack['name']} "
            f"({len(entries)} entries, desktop default_enabled={default_flag})"
        )
        for src, dst in entries:
            lines.append(f'        "{escape_java_str(src)}", "{escape_java_str(dst)}",')
    lines.append("    };")
    lines.append(f"    {END_MARKER}")
    return "\n".join(lines)


def update_java_source(java_text: str, generated_block: str) -> str:
    pattern = re.compile(
        rf"^[ \t]*{re.escape(BEGIN_MARKER)}.*?^[ \t]*{re.escape(END_MARKER)}",
        re.S | re.M,
    )
    if not pattern.search(java_text):
        raise ValueError(
            f"Could not find generated markers ({BEGIN_MARKER!r} .. {END_MARKER!r}) in target Java file"
        )
    return pattern.sub(lambda _: generated_block, java_text, count=1)


def main(argv: list[str]) -> int:
    repo_root = Path(__file__).resolve().parents[2]
    parser = argparse.ArgumentParser(
        description="Sync VOCAB_PACKS from src/polish.rs into EnglishTerms.java."
    )
    parser.add_argument(
        "--source",
        type=Path,
        default=repo_root / "src" / "polish.rs",
        help="Path to src/polish.rs",
    )
    parser.add_argument(
        "--target",
        type=Path,
        default=repo_root
        / "android"
        / "app"
        / "src"
        / "main"
        / "java"
        / "app"
        / "walkie"
        / "android"
        / "EnglishTerms.java",
        help="Path to EnglishTerms.java",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify EnglishTerms.java is in sync without modifying it.",
    )
    args = parser.parse_args(argv)

    polish_rs = args.source.read_text(encoding="utf-8")
    packs = parse_vocab_packs(polish_rs)
    generated = render_java_block(packs)
    current_java = args.target.read_text(encoding="utf-8")
    updated_java = update_java_source(current_java, generated)

    total = sum(len(p["entries"]) for p in packs)
    summary = ", ".join(f"{p['id']}={len(p['entries'])}" for p in packs)

    if args.check:
        if current_java != updated_java:
            print(
                f"OUT OF SYNC: {args.target} differs from {args.source} ({total} entries: {summary}). "
                "Run python3 android/scripts/export-vocabulary.py to update.",
                file=sys.stderr,
            )
            return 1
        print(f"OK: {args.target.name} is in sync with {args.source.name} ({total} entries: {summary}).")
        return 0

    args.target.write_text(updated_java, encoding="utf-8")
    print(f"Wrote {total} entries ({summary}) into {args.target}.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
