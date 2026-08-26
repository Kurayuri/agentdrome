#!/usr/bin/env python3
"""Format a Codex rollout JSONL file as Markdown."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any, Iterator


TOOL_TYPES = {
    "function_call",
    "function_call_output",
    "custom_tool_call",
    "custom_tool_call_output",
    "web_search_call",
}


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path, help="Input rollout JSONL file")
    parser.add_argument("-o", "--output", type=Path, help="Output Markdown file")
    parser.add_argument(
        "--mode",
        choices=("conversation", "full", "prompt"),
        default="conversation",
        help="conversation: dialogue only; full: all records; prompt: prompt bundle",
    )
    parser.add_argument("--timestamps", action="store_true")
    parser.add_argument("--include-tools", action="store_true")
    return parser.parse_args()


def normalize_newlines(value: str) -> str:
    return value.replace("\r\n", "\n").replace("\r", "\n")


def read_jsonl(path: Path) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8-sig") as handle:
        for number, line in enumerate(handle, 1):
            if not line.strip():
                continue
            try:
                value = json.loads(line)
            except json.JSONDecodeError as exc:
                raise ValueError(f"Invalid JSON on line {number}: {exc}") from exc
            if isinstance(value, dict):
                rows.append(value)
    return rows


def get_meta(rows: list[dict[str, Any]]) -> dict[str, Any]:
    for row in rows:
        payload = row.get("payload")
        if row.get("type") == "session_meta" and isinstance(payload, dict):
            return payload
    return {}


def response_items(
    rows: list[dict[str, Any]],
) -> Iterator[tuple[dict[str, Any], dict[str, Any]]]:
    # event_msg duplicates user/assistant text, so response_item is canonical.
    for row in rows:
        payload = row.get("payload")
        if row.get("type") == "response_item" and isinstance(payload, dict):
            yield row, payload


def content_text(content: Any) -> str:
    if isinstance(content, str):
        return normalize_newlines(content)
    if not isinstance(content, list):
        return ""

    parts: list[str] = []
    for item in content:
        if isinstance(item, str):
            parts.append(item)
        elif isinstance(item, dict):
            text = item.get("text")
            if isinstance(text, str):
                parts.append(text)
            else:
                url = item.get("image_url") or item.get("url")
                if isinstance(url, str):
                    parts.append(f"[{item.get('type', 'media')}: {url}]")
    return normalize_newlines("\n".join(parts))


def base_text(meta: dict[str, Any]) -> str:
    base = meta.get("base_instructions")
    if isinstance(base, dict) and isinstance(base.get("text"), str):
        return normalize_newlines(base["text"])
    if isinstance(base, str):
        return normalize_newlines(base)
    return ""


def prompt_title(meta: dict[str, Any]) -> str:
    originator = str(meta.get("originator", ""))
    if originator == "codex_work_desktop":
        return "ChatGPT Work / Codex Desktop"
    if originator == "codex-tui":
        return "Codex CLI"
    return originator or "Codex"


def prompt_markdown(rows: list[dict[str, Any]]) -> str:
    meta = get_meta(rows)
    developers: list[str] = []
    environment = ""

    for _, payload in response_items(rows):
        if payload.get("type") != "message":
            continue
        role = payload.get("role")
        text = content_text(payload.get("content"))
        if role == "developer":
            developers.append(text)
        elif role == "user" and text.lstrip().startswith("<environment_context>"):
            environment = environment or text

    parts = [
        f"# {prompt_title(meta)} prompt",
        "",
        "<!--",
        "Extracted from the specified rollout JSONL.",
        "Includes the base instructions, all injected developer messages, and the injected environment context.",
        "Excludes the human conversation message and the assistant response.",
        "-->",
        "",
        "## Base instructions",
        "",
        base_text(meta),
    ]
    for index, text in enumerate(developers, 1):
        parts.extend(("", f"## Developer instructions {index}", "", text))
    parts.extend(("", "## Injected environment context", "", environment))
    return "\n".join(parts).rstrip() + "\n"


def time_suffix(row: dict[str, Any], enabled: bool) -> str:
    value = row.get("timestamp")
    return f" <sub>{value}</sub>" if enabled and value else ""


def fenced_json(value: Any) -> str:
    if isinstance(value, str):
        try:
            value = json.loads(value)
        except json.JSONDecodeError:
            pass
    if not isinstance(value, str):
        value = json.dumps(value, ensure_ascii=False, indent=2)
    fence = "```"
    while fence in value:
        fence += "`"
    return f"{fence}json\n{value.rstrip()}\n{fence}"


def tool_markdown(
    row: dict[str, Any], payload: dict[str, Any], timestamps: bool
) -> str:
    kind = str(payload.get("type", "tool"))
    name = payload.get("name") or payload.get("tool_name") or kind
    call_id = payload.get("call_id") or payload.get("id")
    if kind in {"function_call", "custom_tool_call"}:
        value = payload.get("arguments", payload.get("input", ""))
    else:
        value = payload.get("output", payload.get("content", payload))
    blocks = [f"## Tool: {name}{time_suffix(row, timestamps)}"]
    if call_id:
        blocks.append(f"Call ID: `{call_id}`")
    blocks.append(fenced_json(value))
    return "\n\n".join(blocks)


def transcript_markdown(
    rows: list[dict[str, Any]], full: bool, timestamps: bool, include_tools: bool
) -> str:
    blocks: list[str] = []
    if full:
        base = base_text(get_meta(rows)).strip()
        if base:
            blocks.append(f"## Base Instructions\n\n{base}")

    for row, payload in response_items(rows):
        kind = payload.get("type")
        if kind == "message":
            role = str(payload.get("role", "unknown"))
            text = content_text(payload.get("content")).strip()
            if not text:
                continue
            if not full:
                if role not in {"user", "assistant"}:
                    continue
                if role == "user" and text.startswith("<environment_context>"):
                    continue
            title = role.replace("_", " ").title()
            blocks.append(f"## {title}{time_suffix(row, timestamps)}\n\n{text}")
        elif kind in TOOL_TYPES and (full or include_tools):
            blocks.append(tool_markdown(row, payload, timestamps))
        elif kind == "reasoning" and full:
            text = content_text(payload.get("summary") or payload.get("content")).strip()
            if text:
                blocks.append(f"## Reasoning{time_suffix(row, timestamps)}\n\n{text}")
    return "\n\n---\n\n".join(block.rstrip() for block in blocks) + "\n"


def main() -> int:
    args = parse_args()
    try:
        rows = read_jsonl(args.input)
        if args.mode == "prompt":
            output = prompt_markdown(rows)
        else:
            output = transcript_markdown(
                rows, args.mode == "full", args.timestamps, args.include_tools
            )
        if args.output:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_text(output, encoding="utf-8", newline="\n")
        else:
            if hasattr(sys.stdout, "reconfigure"):
                sys.stdout.reconfigure(encoding="utf-8")
            sys.stdout.write(output)
    except (OSError, ValueError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
