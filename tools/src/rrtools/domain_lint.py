"""Keep rule text at domain-operation level (spec section 7): no HTTP, routes or framework names."""

import re
from collections.abc import Mapping
from typing import Any

from rrtools.issues import Issue

FIELDS = ("title", "given", "when", "then")
_STATUS = "200|201|202|204|301|302|304|400|401|403|404|405|409|410|413|415|422|429|500|502|503|504"

# (name, pattern). Verbs and framework names are case-sensitive on purpose: "Delete the resume" is prose.
# Known limit: "returns 404 results" is flagged. Reword it, or set stack_incidental.
STACK_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("http-verb", re.compile(r"\b(?:GET|POST|PUT|PATCH|DELETE)\b")),
    (
        "http-status",
        re.compile(
            rf"\bHTTP\s+(?:status\s+)?(?:{_STATUS})\b"
            rf"|\bstatus(?:\s+code)?\s*[:=]?\s*(?:{_STATUS})\b"
            rf"|\b(?:returns?|responds?(?:\s+with)?|yields?)\s+(?:an?\s+)?(?:{_STATUS})\b",
            re.IGNORECASE,
        ),
    ),
    ("route-path", re.compile(r"(?<![\w/])/(?:api|rpc|trpc)/[\w\-./{}:]*")),
    (
        "framework",
        re.compile(r"\b(?:oRPC|tRPC|useQuery|useMutation|Drizzle|TanStack|React|Hono|Better Auth|Zod|Vite|Redis)\b"),
    ),
)


def lint_record(rule: Mapping[str, Any]) -> list[Issue]:
    if rule.get("stack_incidental"):
        return []
    issues: list[Issue] = []
    for field in FIELDS:
        text = rule.get(field, "")
        for name, pattern in STACK_PATTERNS:
            match = pattern.search(text)
            if match:
                message = (
                    f"{field} contains {name} term {match.group(0)!r}; "
                    "rewrite in domain terms or set stack_incidental"
                )
                issues.append(Issue("lint.stack-term", message, rule_id=rule.get("id")))
    return issues
