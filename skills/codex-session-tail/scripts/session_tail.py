#!/usr/bin/env python3
"""Print the latest message bodies from a local Codex session JSONL log."""

from __future__ import annotations

import argparse
import json
import os
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any, Iterable


DEFAULT_LIMIT = 20


@dataclass
class Message:
    timestamp: str
    role: str
    text: str
    line: int


def default_sessions_root() -> Path:
    return Path(os.environ.get("USERPROFILE", str(Path.home()))) / ".codex" / "sessions"


def find_session_file(session_id: str, sessions_root: Path) -> Path:
    if not sessions_root.exists():
        raise FileNotFoundError(f"Sessions root does not exist: {sessions_root}")

    matches = [
        path
        for path in sessions_root.rglob("*.jsonl")
        if session_id.lower() in path.name.lower()
    ]
    if not matches:
        raise FileNotFoundError(
            f"No session JSONL file under {sessions_root} matched id: {session_id}"
        )

    matches.sort(key=lambda path: path.stat().st_mtime, reverse=True)
    exact_suffix = [
        path
        for path in matches
        if path.stem.lower().endswith(session_id.lower())
    ]
    if len(exact_suffix) == 1:
        return exact_suffix[0]
    if len(matches) == 1:
        return matches[0]

    options = "\n".join(f"  - {path}" for path in matches[:10])
    raise RuntimeError(
        "Multiple session files matched. Use a longer session id.\n" + options
    )


def content_text(content: Any) -> str:
    parts: list[str] = []
    if isinstance(content, str):
        return content.strip()
    if not isinstance(content, list):
        return ""

    for item in content:
        if isinstance(item, str):
            text = item
        elif isinstance(item, dict):
            item_type = item.get("type")
            if item_type not in {"input_text", "output_text", "text"}:
                continue
            text = item.get("text", "")
        else:
            continue
        if isinstance(text, str) and text.strip():
            parts.append(text.strip())
    return "\n".join(parts).strip()


def extract_message(record: dict[str, Any], line_number: int) -> Message | None:
    timestamp = str(record.get("timestamp") or "")
    payload = record.get("payload")
    if not isinstance(payload, dict):
        payload = record

    payload_type = payload.get("type")
    if payload_type == "message":
        text = content_text(payload.get("content"))
        role = str(payload.get("role") or "message")
    elif payload_type in {"user_message", "agent_message"}:
        message = payload.get("message", "")
        text = message.strip() if isinstance(message, str) else ""
        role = "user" if payload_type == "user_message" else "assistant"
    else:
        return None

    if not text:
        return None
    return Message(timestamp=timestamp, role=role, text=text, line=line_number)


def iter_messages(session_file: Path) -> Iterable[Message]:
    with session_file.open("r", encoding="utf-8") as handle:
        for line_number, line in enumerate(handle, start=1):
            raw = line.strip()
            if not raw:
                continue
            try:
                record = json.loads(raw)
            except json.JSONDecodeError:
                continue
            if not isinstance(record, dict):
                continue
            message = extract_message(record, line_number)
            if message is not None:
                yield message


def dedupe_adjacent(messages: Iterable[Message]) -> list[Message]:
    deduped: list[Message] = []
    last_key: tuple[str, str] | None = None
    for message in messages:
        key = (message.role, message.text)
        if key == last_key:
            continue
        deduped.append(message)
        last_key = key
    return deduped


def print_text(session_file: Path, messages: list[Message]) -> None:
    print(f"Session file: {session_file}")
    print(f"Messages shown: {len(messages)}")
    for message in messages:
        stamp = f" {message.timestamp}" if message.timestamp else ""
        print(f"\n---{stamp} {message.role} line {message.line} ---")
        print(message.text)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="Print the latest message bodies from a Codex session JSONL log."
    )
    parser.add_argument("session_id", help="Codex session id or unique filename fragment")
    parser.add_argument(
        "--limit",
        type=int,
        default=DEFAULT_LIMIT,
        help=f"number of latest messages to print, default {DEFAULT_LIMIT}",
    )
    parser.add_argument(
        "--sessions-root",
        type=Path,
        default=default_sessions_root(),
        help="root directory containing Codex session JSONL files",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="print machine-readable JSON instead of text",
    )
    parser.add_argument(
        "--no-dedupe",
        action="store_true",
        help="keep adjacent duplicate message records",
    )
    args = parser.parse_args(argv)

    if args.limit <= 0:
        parser.error("--limit must be greater than 0")

    try:
        session_file = find_session_file(args.session_id, args.sessions_root)
        all_messages = list(iter_messages(session_file))
        if not args.no_dedupe:
            all_messages = dedupe_adjacent(all_messages)
        messages = all_messages[-args.limit :]
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    if not messages:
        print(f"error: no conversation messages found in {session_file}", file=sys.stderr)
        return 1

    if args.json:
        output = {
            "session_file": str(session_file),
            "messages_shown": len(messages),
            "messages": [asdict(message) for message in messages],
        }
        print(json.dumps(output, ensure_ascii=False, indent=2))
    else:
        print_text(session_file, messages)
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
