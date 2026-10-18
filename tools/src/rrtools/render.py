"""Render rules.jsonl as reviewable markdown (spec section 4: spec/<slice>/rules.md)."""

from collections.abc import Mapping, Sequence
from typing import Any

VERDICT_ORDER = ("decide", "change", "keep", "discard")  # what the author must act on comes first


def render_rules_md(slice_name: str, rules: Sequence[Mapping[str, Any]]) -> str:
    ordered = sorted(rules, key=lambda r: (VERDICT_ORDER.index(r["verdict"]), r["id"]))
    counts = ", ".join(f"{v}: {sum(1 for r in rules if r['verdict'] == v)}" for v in VERDICT_ORDER)
    out = [f"# Rules: {slice_name}", "", f"{len(rules)} rules ({counts})", ""]
    for r in ordered:
        flags = f"`{r['kind']}` | confidence **{r['confidence']}** | intent **{r['intent']}** | verdict **{r['verdict']}**"
        if r["stack_incidental"]:
            flags += " | stack-incidental"
        out += [f"### {r['id']} - {r['title']}", "", flags, ""]
        out += [f"- **Given** {r['given']}", f"- **When** {r['when']}", f"- **Then** {r['then']}", ""]
        out += [f"- cite `{c['path']}:{c['start']}-{c['end']}`" for c in r["cites"]]
        if r["question"]:
            out += ["", f"> Question: {r['question']}"]
        out.append("")
    return "\n".join(out).rstrip() + "\n"
