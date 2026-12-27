"""Render a benchmark summary as Markdown and standalone SVGs."""

import re
from html import escape
from pathlib import Path

PEAK = (
    "Peak memory is the maximum concurrent cgroup v2 charge (memory.peak), "
    "including descendants, file cache and kernel memory."
)


def _markdown(value):
    return re.sub(r"[^a-zA-Z0-9.–-]", lambda m: f"&#{ord(m[0])};", str(value))


def _row(*cells):
    return "| " + " | ".join(_markdown(cell) for cell in cells) + " |"


def _report(summary):
    lines = [
        f"# Smithy benchmarks: {_markdown(summary['suite'])}",
        "",
        f"Status: **{_markdown(summary['status'])}**",
        "",
        f"- Target: `{_markdown(summary['target_sha'])}`",
        f"- Suite: `{_markdown(summary['suite_sha'])}`",
        f"- Seed: {_markdown(summary['seed'])}",
        "",
        (
            "[Raw samples](samples.jsonl) · [Environment](environment.json) · "
            "[Summary](summary.json)"
        ),
        "",
        "## Sample counts",
        "",
        "| Size | Case | Host | Count | Failed | Warm-up failures | Throttled |",
        "| --- | --- | --- | ---: | ---: | ---: | ---: |",
    ]
    for case in summary["cases"]:
        for host, stats in case["hosts"].items():
            counts = (
                stats[k] for k in ("count", "failed", "warmup_failed", "throttled")
            )
            lines.append(_row(case["size"], case["case"], host, *counts))
    if summary["status"] != "complete":
        lines.extend(["", "Diagnostics only. A comparison requires a complete run."])
        return "\n".join(lines) + "\n"

    lines.extend(
        [
            "",
            "## Measurements",
            "",
            "Each case uses two warm-up rounds and 24 measured rounds, one per host "
            "order. Wall time covers fresh CLI startup through the last descendant’s "
            "exit, excluding setup and verification. " + PEAK,
            "",
            "![Median wall time by host (ms)](time.svg)",
            "",
            "![Median peak cgroup memory by host (MiB)](memory.svg)",
            "",
            (
                "| Size | Case | Host | Median ms | Q1 ms | Q3 ms | IQR ms | p95 ms "
                "| Median peak MiB | Max peak MiB |"
            ),
            "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
        ]
    )
    for case in summary["cases"]:
        for host, stats in case["hosts"].items():
            wall, peak = stats["wall_ms"], stats["peak_mib"]
            values = [wall[k] for k in ("median", "q1", "q3", "iqr", "p95")]
            values.extend([peak["median"], peak["max"]])
            cells = (f"{value:.6g}" for value in values)
            lines.append(_row(case["size"], case["case"], host, *cells))

    lines.extend(
        [
            "",
            "## Paired ratios",
            "",
            (
                "Divide rusty-smithy by the comparator within each round. Values below 1 "
                "mean Rust used less time or memory. Median ratios have 95% confidence "
                "intervals from 2,000 seeded bootstrap iterations resampling paired rounds."
            ),
            "",
            "| Size | Case | Comparator | Wall median | Wall 95% CI | Peak median | Peak 95% CI |",
            "| --- | --- | --- | ---: | ---: | ---: | ---: |",
        ]
    )
    for case in summary["cases"]:
        for host, ratios in case["ratios"].items():
            cells = [case["size"], case["case"], host]
            for metric in ("wall", "peak"):
                lower, upper = ratios[metric]["ci95"]
                cells.append(f"{ratios[metric]['median']:.6g}")
                cells.append(f"{lower:.6g}–{upper:.6g}")
            lines.append(_row(*cells))
    return "\n".join(lines) + "\n"


def _svg(title, description, height, body):
    return "\n".join(
        [
            (
                f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 860 {height}" '
                'role="img" aria-labelledby="title desc" font-family="sans-serif" font-size="14">'
            ),
            f'<title id="title">{escape(title)}</title>',
            f'<desc id="desc">{escape(description)}</desc>',
            f'<path d="M0 0 H860 V{height} H0 Z" fill="white"/>',
            f'<text x="12" y="26" font-size="19" font-weight="bold">{escape(title)}</text>',
            *body,
            "</svg>",
            "",
        ]
    )


def _chart(summary, metric, title, unit):
    if summary["status"] != "complete":
        message = "See README.md for diagnostic counts."
        body = [f'<text x="12" y="55">{message}</text>']
        return _svg(f"Run status: {summary['status']}", message, 72, body)

    description = "Host medians by size and case. All bars start at zero."
    if metric == "peak_mib":
        description += " " + PEAK
    cases = summary["cases"]
    maximum = max(
        stats[metric]["median"] for case in cases for stats in case["hosts"].values()
    )
    y = 54
    body = ['<text x="240" y="48" text-anchor="middle">0</text>']
    for case in cases:
        label = f"{escape(case['size'])} / {escape(case['case'])}"
        body.append(f'<text x="12" y="{y + 22}" font-weight="bold">{label}</text>')
        y += 36
        start = y
        for host, stats in case["hosts"].items():
            value = stats[metric]["median"]
            width = 460 * (value / maximum) if maximum else 0
            body.extend(
                [
                    f'<text x="230" y="{y + 14}" text-anchor="end">{escape(host)}</text>',
                    f'<rect x="240" y="{y}" width="{width:.2f}" height="18" fill="#18649b"/>',
                    f'<text x="{248 + width:.2f}" y="{y + 14}">{value:.5g} {unit}</text>',
                ]
            )
            y += 26
        body.append(f'<path d="M240 {start} V{y - 8}" stroke="#475569"/>')
    return _svg(title, description, y + 8, body)


def write_charts(directory: Path, summary: dict):
    """Write the report and replace both charts, including for diagnostic runs."""
    (directory / "README.md").write_text(_report(summary), encoding="utf-8")
    for filename, metric, title, unit in (
        ("time.svg", "wall_ms", "Median wall time (ms)", "ms"),
        ("memory.svg", "peak_mib", "Median peak cgroup memory (MiB)", "MiB"),
    ):
        svg = _chart(summary, metric, title, unit)
        (directory / filename).write_text(svg, encoding="utf-8")
