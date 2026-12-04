#!/usr/bin/env python3
"""Fails when a log call can print a secret (§15; batch 10 of docs/release-readiness).

    python3 ci/check-log-secrets.py

Reads every `tracing` macro call (`trace!` … `error!`, `event!`, spans) in the
Rust sources of the shipped binaries and the broker, and refuses any whose
*fields or format arguments* name a value that must never reach a log:
passwords, keys, tokens, tickets and invite codes, clipboard contents and
keystrokes. Only identifiers are looked at, never the literal message text, so
"the password was wrong" is fine and `%password` is not.

A call that is safe despite the name (a length, a count, a boolean) is marked
with a `// log-secrets: ok — <why>` comment on the line before it or on the
call's first line.
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCES = ["crates", "services", "apps/desktop/src-tauri/src"]
SKIP_PARTS = {"tests", "benches", "examples", "target", "fuzz"}

MACRO = re.compile(
    r"\b(?:tracing::)?(trace|debug|info|warn|error|event|trace_span|debug_span|"
    r"info_span|warn_span|error_span|span)!\s*\("
)
IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*")
# DOTALL: a literal may run over a backslash-newline continuation.
STRING = re.compile(r'"((?:[^"\\]|\\.)*)"', re.DOTALL)
CAPTURE = re.compile(r"\{([A-Za-z_][A-Za-z0-9_.]*)(?::[^}]*)?\}")
FORBIDDEN = re.compile(
    r"(?:^|_|\.)(password|passphrase|passwd|secret|private_key|signing_key|secret_key|"
    r"account_key|license_key|token|token_text|token_bytes|ticket|invite_code|invite|"
    r"clipboard|keystroke|keystrokes|otp|totp|pin_code)(?:$|_|\.)",
    re.IGNORECASE,
)
# Names that contain one of those words but carry no secret.
HARMLESS = re.compile(
    r"(?:_len$|_count$|_kind$|_present$|_set$|_ok$|_age$|_secs$|_at$|_path$|_dir$|^is_|^has_)",
    re.IGNORECASE,
)
WAIVER = "log-secrets: ok"


def call_text(source: str, start: int) -> str:
    """The macro's argument list, from its opening parenthesis to the match."""
    depth = 0
    index = start
    in_string = False
    while index < len(source):
        char = source[index]
        if in_string:
            if char == "\\":
                index += 2
                continue
            if char == '"':
                in_string = False
        elif char == '"':
            in_string = True
        elif char == "(":
            depth += 1
        elif char == ")":
            depth -= 1
            if depth == 0:
                return source[start : index + 1]
        index += 1
    return source[start:]


def identifiers(call: str) -> list[str]:
    """Identifiers the call prints: the code outside string literals, plus the
    inline `{captures}` inside them."""
    names: list[str] = []
    for literal in STRING.findall(call):
        names += CAPTURE.findall(literal)
    names += IDENT.findall(STRING.sub('""', call))
    return names


# Methods whose result says something about a value without being it.
SAFE_METHODS = {"len", "is_empty", "is_some", "is_none", "kind", "as_str", "to_string"}


def printed_secret(name: str) -> bool:
    """Whether printing `name` (an identifier path) prints a secret: its last
    segment that is not a harmless method names one. `token.plan` is the plan,
    `secret.len` a length; `token` and `self.password` are the secret."""
    segments = name.split(".")
    while len(segments) > 1 and segments[-1] in SAFE_METHODS:
        if segments[-1] in {"len", "is_empty", "is_some", "is_none", "kind"}:
            return False
        segments.pop()
    last = segments[-1]
    return bool(FORBIDDEN.search(last)) and not HARMLESS.search(last)


def scan() -> list[str]:
    findings = []
    for base in SOURCES:
        for path in sorted((ROOT / base).rglob("*.rs")):
            if SKIP_PARTS & set(path.relative_to(ROOT).parts):
                continue
            source = path.read_text(encoding="utf-8").replace("\r\n", "\n")
            # Unit tests at the bottom of a file may log whatever they like.
            cut = source.find("#[cfg(test)]\nmod tests")
            body = source if cut < 0 else source[:cut]
            lines = body.splitlines()
            for match in MACRO.finditer(body):
                line_no = body.count("\n", 0, match.start()) + 1
                window = "\n".join(lines[max(0, line_no - 2) : line_no])
                if WAIVER in window:
                    continue
                call = call_text(body, match.end() - 1)
                bad = sorted(
                    {
                        name
                        for name in identifiers(call)
                        if printed_secret(name)
                    }
                )
                if bad:
                    findings.append(f"{path.relative_to(ROOT).as_posix()}:{line_no}: {', '.join(bad)}")
    return findings


def self_test() -> None:
    """The gate must still catch what it is for; a scan that matches nothing
    would pass forever."""
    def hits(call: str) -> list[str]:
        return sorted({name for name in identifiers(call) if printed_secret(name)})

    assert hits('(%password, "x")') == ["password"]
    assert hits('("user {account_key} in")') == ["account_key"]
    assert hits('(token = ?self.token, "t")') == ["self.token", "token"]
    assert hits('(invite_code = %code, "i")') == ["invite_code"]
    # A message continued over a backslash-newline is still only text.
    assert hits('("the password was \\\n     wrong")') == []
    assert hits('(len = secret.len(), "s")') == []
    assert hits('(plan = token.plan.as_str(), "p")') == []
    assert hits('(password_len, has_password, "p")') == []


def main() -> int:
    self_test()
    findings = scan()
    if findings:
        print("Log calls that may print a secret (§15). Remove the field, log its length or")
        print(f"kind instead, or mark a safe call with `// {WAIVER} — <why>`:")
        for finding in findings:
            print(f"  {finding}")
        return 1
    print("no log call names a secret")
    return 0


if __name__ == "__main__":
    sys.exit(main())
