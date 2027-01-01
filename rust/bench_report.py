#!/usr/bin/env python3
"""Render sshift bench JSON into a Pages dashboard and GitHub summary. Stdlib only."""
import argparse
import html
import json
import math
import os
import sys
from pathlib import Path

REQUIRED_METRICS = (
    "typing/en",
    "typing/ko",
    "click",
    "scroll",
    "enter",
    "backspace",
)
COMPARE_TRANSPORTS = ("local", "ssh", "mosh", "sshift")
REQUIRED_PREVIEWS = ("typing/en", "typing/ko")
PREVIEW_METRICS = REQUIRED_PREVIEWS + ("scroll", "scroll/400")
HISTORY_MAX = 50
MAX_JSON_BYTES = 1 << 20
MAX_LABEL = 80
MAX_NAME = 64
MODES = ("quick", "full")
NOISY_RATIO = 0.25
PREVIEW_LOSS_RATIO = 0.5


class InputError(ValueError):
    pass


def reject_constant(value):
    raise InputError("non-finite JSON number: %s" % value)


def finite_float(value, name, minimum=0.0):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise InputError("%s must be a finite number" % name)
    value = float(value)
    if not math.isfinite(value) or value < minimum:
        raise InputError("%s must be a finite number >= %s" % (name, minimum))
    return value


def count(value, name):
    value = finite_float(value, name, 0.0)
    if value != int(value):
        raise InputError("%s must be a whole number" % name)
    return int(value)


def clean_text(value, name, limit):
    if not isinstance(value, str):
        raise InputError("%s must be a string" % name)
    text = value.replace("\0", "").replace("\r", " ").replace("\n", " ").strip()
    if not text or len(text) > limit:
        raise InputError("%s must be 1..%d visible characters" % (name, limit))
    if any(ord(ch) < 32 for ch in text):
        raise InputError("%s contains control characters" % name)
    return text


def metric_name(value):
    name = clean_text(value, "metric", MAX_NAME)
    allowed = set("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_./+-")
    if any(ch not in allowed for ch in name):
        raise InputError("unsupported metric name")
    return name


def parse_metric(raw, name):
    if not isinstance(raw, dict):
        raise InputError("%s must be an object" % name)
    metric = {
        "n": count(raw.get("n"), "%s.n" % name),
        "p50": finite_float(raw.get("p50"), "%s.p50" % name),
        "p95": finite_float(raw.get("p95"), "%s.p95" % name),
        "p99": finite_float(raw.get("p99"), "%s.p99" % name),
    }
    if "previews" in raw:
        metric["previews"] = count(raw.get("previews"), "%s.previews" % name)
    return metric


def parse_metrics(raw, required=True):
    if not isinstance(raw, dict) or not raw:
        raise InputError("metrics must be a non-empty object")
    metrics = {}
    for key, value in raw.items():
        name = metric_name(key)
        metrics[name] = parse_metric(value, name)
    if required:
        missing = [name for name in REQUIRED_METRICS if name not in metrics]
        if missing:
            raise InputError("missing metrics: %s" % ", ".join(missing))
    return metrics


def parse_report(raw, what):
    if not isinstance(raw, dict):
        raise InputError("%s must be an object" % what)
    mode = raw.get("mode")
    if mode not in MODES:
        raise InputError("%s.mode must be quick or full" % what)
    try:
        report = {
            "mode": mode,
            "metrics": parse_metrics(raw.get("metrics")),
            "cpu_ms": finite_float(raw.get("cpu_ms"), "%s.cpu_ms" % what),
            "rss_kib": count(raw.get("rss_kib"), "%s.rss_kib" % what),
            "binary_bytes": count(raw.get("binary_bytes"), "%s.binary_bytes" % what),
        }
    except InputError as exc:
        raise InputError("%s: %s" % (what, exc)) from exc
    return report


def parse_transport(raw, name):
    if not isinstance(raw, dict) or not raw:
        raise InputError("compare.%s must be a non-empty object" % name)
    if "n" in raw and "p50" in raw:
        return {"all": parse_metric(raw, "compare.%s" % name)}
    return parse_metrics(raw, required=False)


def parse_compare(raw):
    if not isinstance(raw, dict) or not isinstance(raw.get("metrics"), dict):
        raise InputError("compare must be an object with metrics")
    metrics = {}
    for key, value in raw["metrics"].items():
        name = metric_name(key)
        metrics[name] = parse_transport(value, name)
    missing = [name for name in COMPARE_TRANSPORTS if name not in metrics]
    if missing:
        raise InputError("compare missing transports: %s" % ", ".join(missing))
    return metrics


FLOOD_COLUMNS = ("metric", "build", "n", "p50", "p95", "p99", "max")
FLOOD_NOTE = (
    "Local Herdr relay under output load. flood/ko and flood/tiny time Korean "
    "input through peer acknowledgement. On untracked channels, header measures "
    "header delivery and key_ack measures input after the header arrives. "
    "These timings exclude network and display latency. Small samples make "
    "tail percentiles noisy, especially with five observations."
)


def parse_flood(raw):
    if not isinstance(raw, dict):
        raise InputError("flood must be an object with metrics")
    metrics = parse_metrics(raw.get("metrics"), required=False)
    for name, data in raw["metrics"].items():
        if name not in metrics:
            raise InputError("invalid flood metric name")
        metric = metrics[name]
        metric["max"] = finite_float(data.get("max"), name + ".max")
        if not metric["n"] or not (
            metric["p50"] <= metric["p95"] <= metric["p99"] <= metric["max"]
        ):
            raise InputError("invalid flood samples for " + name)
    return metrics


def flood_rows(current, baseline):
    rows = []
    for name in sorted(current.keys() | baseline.keys()):
        for build, metrics in (("current", current), ("baseline", baseline)):
            if name in metrics:
                metric = metrics[name]
                cells = [name, build, str(metric["n"])]
                cells.extend(fmt_ms(metric[key]) for key in FLOOD_COLUMNS[3:])
                rows.append(cells)
    return rows


def parse_history_entry(raw):
    if not isinstance(raw, dict):
        raise InputError("history entry must be an object")
    label = clean_text(raw.get("label"), "history.label", MAX_LABEL)
    report = parse_report(
        {key: raw[key] for key in raw if key != "label"},
        "history",
    )
    report["label"] = label
    return report


def parse_history(raw):
    if not isinstance(raw, list):
        raise InputError("history must be a JSON array")
    entries = []
    for item in raw:
        try:
            entries.append(parse_history_entry(item))
        except (InputError, TypeError, ValueError):
            continue
    return entries


def load_json(path):
    path = Path(path)
    try:
        size = path.stat().st_size
    except OSError as exc:
        raise InputError("cannot read %s: %s" % (path, exc)) from exc
    if size > MAX_JSON_BYTES:
        raise InputError("%s is larger than %d bytes" % (path, MAX_JSON_BYTES))
    try:
        with path.open("r", encoding="utf-8") as handle:
            return json.load(handle, parse_constant=reject_constant)
    except InputError:
        raise
    except (OSError, UnicodeError, json.JSONDecodeError) as exc:
        raise InputError("invalid JSON in %s: %s" % (path, exc)) from exc


def ordered_metric_names(metrics):
    extra = sorted(name for name in metrics if name not in REQUIRED_METRICS)
    return [name for name in REQUIRED_METRICS if name in metrics] + extra


def fmt_ms(value):
    return "%.3fms" % value


def fmt_previews(metric):
    if "previews" not in metric or not metric["n"]:
        return "n/a"
    return "%d" % metric["previews"]


def pct_delta(current, baseline):
    if baseline == 0:
        return None if current != 0 else 0.0
    return (current - baseline) / baseline * 100.0


def fmt_pct(delta):
    if delta is None:
        return "n/a"
    if abs(delta) < 0.05:
        return "0.0%"
    return "%+.1f%%" % delta


def esc(value):
    return html.escape("" if value is None else str(value), quote=True)


def md_ticks(value):
    return "`%s`" % str(value).replace("`", "'")


def snapshot(report, label):
    item = dict(report)
    item["label"] = label
    return item


def merge_history(entries, current):
    latest = {}
    order = []
    for item in entries:
        label = item["label"]
        if label not in latest:
            order.append(label)
        latest[label] = item
    if current["label"] in latest:
        order = [label for label in order if label != current["label"]]
    order.append(current["label"])
    latest[current["label"]] = current
    merged = [latest[label] for label in order]
    return merged[-HISTORY_MAX:]


def preview_comparison(current, baseline, name):
    metric = current["metrics"][name]
    if "previews" not in metric:
        return None, "unsupported"
    if not metric["n"]:
        return None, "no samples"
    if baseline is None or name not in baseline["metrics"]:
        return None, "no baseline"
    base = baseline["metrics"][name]
    if "previews" not in base:
        return None, "baseline unsupported"
    if current["mode"] != baseline["mode"]:
        return None, "different modes"
    if not base["n"]:
        return None, "no baseline samples"
    if metric["n"] != base["n"]:
        return None, "different sample counts"
    if not base["previews"]:
        return None, "no baseline previews"
    return base["previews"], fmt_pct(pct_delta(metric["previews"], base["previews"]))


def preview_failures(current, baseline):
    failures = []
    for name in PREVIEW_METRICS:
        metric = current["metrics"].get(name)
        if metric is None:
            continue
        if name in REQUIRED_PREVIEWS and metric["n"] == 0:
            failures.append("functional loss: %s count is 0" % name)
            continue
        if name in REQUIRED_PREVIEWS and metric.get("previews") == 0:
            failures.append(
                "functional loss: %s previews 0/%d" % (name, metric["n"])
            )
            continue
        before, delta = preview_comparison(current, baseline, name)
        if before is not None and metric["previews"] < PREVIEW_LOSS_RATIO * before:
            failures.append(
                "functional loss: %s previews %d vs baseline %d (%s)"
                % (name, metric["previews"], before, delta)
            )
    return failures


def noisy_warnings(current, baseline):
    if baseline is None:
        return []
    warnings = []
    for name in ordered_metric_names(current["metrics"]):
        metric = current["metrics"][name]
        base = baseline["metrics"].get(name)
        if base is None:
            continue
        for key in ("p50", "p95", "p99"):
            before = base[key]
            after = metric[key]
            delta = pct_delta(after, before)
            worse = after > before and (
                delta is None or delta >= NOISY_RATIO * 100.0
            )
            if not worse:
                continue
            warnings.append(
                "noisy PR regression: %s %s %s -> %s (%s, n=%d)"
                % (
                    name,
                    key,
                    fmt_ms(before),
                    fmt_ms(after),
                    fmt_pct(delta),
                    metric["n"],
                )
            )
    return warnings


def metric_delta_cells(metric, base):
    if base is None:
        return " | ".join(["n/a"] * 3)
    return " | ".join(
        fmt_pct(pct_delta(metric[key], base[key])) for key in ("p50", "p95", "p99")
    )


def render_summary(label, current, baseline, base_label, compare, warnings, failures, flood=()):
    lines = ["# sshift bench %s (%s)" % (md_ticks(label), current["mode"]), ""]
    for item in failures:
        lines.append("**fail:** %s" % item)
    for item in warnings:
        lines.append("**warning:** %s" % item)
    if failures or warnings:
        lines.append("")
    lines.extend(
        [
            "## Metrics",
            "",
            "Synthetic PTY input times end at the first preview or peer acknowledgement. Small samples make tail percentiles noisy.",
            "",
            "| metric | n | previews | p50 | p95 | p99 | p50 vs base | p95 vs base | p99 vs base | previews vs base |",
            "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
        ]
    )
    base_metrics = None if baseline is None else baseline["metrics"]
    for name in ordered_metric_names(current["metrics"]):
        metric = current["metrics"][name]
        base = None if base_metrics is None else base_metrics.get(name)
        lines.append(
            "| %s | %d | %s | %s | %s | %s | %s | %s |"
            % (
                name,
                metric["n"],
                fmt_previews(metric),
                fmt_ms(metric["p50"]),
                fmt_ms(metric["p95"]),
                fmt_ms(metric["p99"]),
                metric_delta_cells(metric, base),
                preview_comparison(current, baseline, name)[1],
            )
        )
    lines.extend(
        [
            "",
            "## Resources",
            "",
            "cpu %s | rss %d KiB | binary %d bytes"
            % (fmt_ms(current["cpu_ms"]), current["rss_kib"], current["binary_bytes"]),
        ]
    )
    if baseline is not None:
        lines.append(
            "baseline %s: cpu %s (%s) | rss %d KiB (%s) | binary %d bytes (%s)"
            % (
                md_ticks(base_label),
                fmt_ms(baseline["cpu_ms"]),
                fmt_pct(pct_delta(current["cpu_ms"], baseline["cpu_ms"])),
                baseline["rss_kib"],
                fmt_pct(pct_delta(current["rss_kib"], baseline["rss_kib"])),
                baseline["binary_bytes"],
                fmt_pct(pct_delta(current["binary_bytes"], baseline["binary_bytes"])),
            )
        )
    if flood:
        lines.extend(["", "## Herdr flood", "", FLOOD_NOTE, ""])
        lines.append("| " + " | ".join(FLOOD_COLUMNS) + " |")
        lines.append("|---|---|" + "---:|" * (len(FLOOD_COLUMNS) - 2))
        lines.extend("| " + " | ".join(row) + " |" for row in flood)
    if compare:
        names = []
        seen = set()
        for transport in COMPARE_TRANSPORTS:
            for name in ordered_metric_names(compare[transport]):
                if name not in seen:
                    seen.add(name)
                    names.append(name)
        for transport, metrics in compare.items():
            if transport in COMPARE_TRANSPORTS:
                continue
            for name in ordered_metric_names(metrics):
                if name not in seen:
                    seen.add(name)
                    names.append(name)
        transports = [name for name in COMPARE_TRANSPORTS if name in compare]
        transports += sorted(name for name in compare if name not in COMPARE_TRANSPORTS)
        lines.extend(["", "## Compare (p50, ms) — local PTY and sshift locally, SSH and Mosh on loopback, 40ms peer delay", ""])
        lines.append("| metric | " + " | ".join(transports) + " |")
        lines.append("|" + "---|" * (len(transports) + 1))
        for name in names:
            cells = [name]
            for transport in transports:
                metric = compare[transport].get(name)
                cells.append(fmt_ms(metric["p50"]) if metric else "n/a")
            lines.append("| " + " | ".join(cells) + " |")
    lines.append("")
    return "\n".join(lines)


def delta_class(delta):
    if delta is None:
        return ""
    if delta > 5:
        return " bad"
    if delta < -5:
        return " good"
    return ""


def html_metric_rows(current, baseline):
    base_metrics = None if baseline is None else baseline["metrics"]
    rows = []
    for name in ordered_metric_names(current["metrics"]):
        metric = current["metrics"][name]
        base = None if base_metrics is None else base_metrics.get(name)
        cells = [
            esc(name),
            str(metric["n"]),
            esc(fmt_previews(metric)),
        ]
        for key in ("p50", "p95", "p99"):
            cells.append(esc(fmt_ms(metric[key])))
            delta = None if base is None else pct_delta(metric[key], base[key])
            cells.append(
                '<span class="d%s">%s</span>' % (delta_class(delta), esc(fmt_pct(delta)))
            )
        cells.append(esc(preview_comparison(current, baseline, name)[1]))
        rows.append("<tr><td>" + "</td><td>".join(cells) + "</td></tr>")
    return "\n".join(rows)


def html_compare(compare):
    if not compare:
        return ""
    transports = [name for name in COMPARE_TRANSPORTS if name in compare]
    transports += sorted(name for name in compare if name not in COMPARE_TRANSPORTS)
    names = []
    seen = set()
    for transport in transports:
        for name in ordered_metric_names(compare[transport]):
            if name not in seen:
                seen.add(name)
                names.append(name)
    head = "".join("<th>%s</th>" % esc(name) for name in ["metric"] + transports)
    rows = []
    for name in names:
        cells = [esc(name)]
        for transport in transports:
            metric = compare[transport].get(name)
            cells.append(esc(fmt_ms(metric["p50"])) if metric else "n/a")
        rows.append("<tr><td>" + "</td><td>".join(cells) + "</td></tr>")
    return (
        "<section class=\"card\"><h2>Compare p50</h2><p>Local PTY and sshift run locally. SSH and Mosh use loopback. All peers delay their reply by 40ms.</p><div class=\"tbl\"><table>"
        "<thead><tr>%s</tr></thead><tbody>%s</tbody></table></div></section>"
        % (head, "".join(rows))
    )


def html_flood(rows):
    if not rows:
        return ""
    head = "".join("<th>%s</th>" % esc(name) for name in FLOOD_COLUMNS)
    body = "".join(
        "<tr>" + "".join("<td>%s</td>" % esc(cell) for cell in row) + "</tr>"
        for row in rows
    )
    return (
        '<section class="card"><h2>Herdr flood</h2><p>%s</p>'
        '<div class="tbl"><table><thead><tr>%s</tr></thead>'
        '<tbody>%s</tbody></table></div></section>' % (esc(FLOOD_NOTE), head, body)
    )


def html_notes(items, kind):
    if not items:
        return ""
    body = "".join("<li>%s</li>" % esc(item) for item in items)
    return '<section class="%s"><ul>%s</ul></section>' % (kind, body)


def trend_svg(history):
    width, height = 720, 220
    left, right, top, bottom = 52, 16, 18, 42
    plot_w = width - left - right
    plot_h = height - top - bottom
    series = []
    for color, name in (("#0969da", "typing/en"), ("#8250df", "typing/ko")):
        points = []
        for index, item in enumerate(history):
            metric = item["metrics"].get(name)
            if metric is None:
                continue
            points.append((index, metric["p50"], item["label"]))
        if points:
            series.append((color, name, points))
    values = [point[1] for item in series for point in item[2]]
    max_y = max(values) if values else 1.0
    if max_y <= 0:
        max_y = 1.0
    max_y *= 1.15
    count_x = max(len(history) - 1, 1)

    def x_at(index):
        if len(history) == 1:
            return left + plot_w / 2.0
        return left + plot_w * (index / count_x)

    def y_at(value):
        return top + plot_h * (1.0 - (value / max_y))

    parts = [
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 %d %d" width="100%%" '
        'height="220" role="img" aria-label="typing p50 trend">'
        % (width, height),
        '<rect width="%d" height="%d" fill="#fff"/>' % (width, height),
    ]
    for frac, label in ((0.0, max_y), (0.5, max_y / 2.0), (1.0, 0.0)):
        y = top + plot_h * frac
        parts.append(
            '<line x1="%d" y1="%.1f" x2="%d" y2="%.1f" stroke="#d0d7de" '
            'stroke-width="1"/>' % (left, y, width - right, y)
        )
        parts.append(
            '<text x="%d" y="%.1f" text-anchor="end" font-size="11" '
            'font-family="ui-sans-serif,system-ui,sans-serif" fill="#656d76">%s</text>'
            % (left - 8, y + 4, esc("%.3f" % label if max_y < 10 else "%.1f" % label))
        )
    for color, name, points in series:
        if len(points) > 1:
            d = " ".join(
                "%s%.1f,%.1f" % ("M" if i == 0 else "L", x_at(p[0]), y_at(p[1]))
                for i, p in enumerate(points)
            )
            parts.append(
                '<path d="%s" fill="none" stroke="%s" stroke-width="2"/>' % (d, color)
            )
        for index, value, label in points:
            cx, cy = x_at(index), y_at(value)
            parts.append(
                '<circle cx="%.1f" cy="%.1f" r="4" fill="%s" stroke="#fff" '
                'stroke-width="1.5"><title>%s %s %s</title></circle>'
                % (cx, cy, color, esc(label), esc(name), esc(fmt_ms(value)))
            )
    step = 1 if len(history) <= 8 else max(1, len(history) // 8)
    for index, item in enumerate(history):
        if index % step != 0 and index != len(history) - 1:
            continue
        parts.append(
            '<text x="%.1f" y="%d" text-anchor="middle" font-size="11" '
            'font-family="ui-sans-serif,system-ui,sans-serif" fill="#656d76">%s</text>'
            % (x_at(index), height - 14, esc(item["label"][:16]))
        )
    legend_x = left
    for color, name, _points in series:
        parts.append(
            '<circle cx="%d" cy="10" r="4" fill="%s"/>'
            '<text x="%d" y="14" font-size="11" '
            'font-family="ui-sans-serif,system-ui,sans-serif" fill="#656d76">%s</text>'
            % (legend_x, color, legend_x + 10, esc(name))
        )
        legend_x += 110
    parts.append("</svg>")
    return "".join(parts)


def badge_svg(p50):
    left, right = "en p50", fmt_ms(p50)
    lw = max(54, 7 * len(left) + 16)
    rw = max(62, 7 * len(right) + 16)
    width = lw + rw
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" width="%d" height="20" '
        'role="img" aria-label="%s %s">'
        '<title>%s: %s</title>'
        '<rect width="%d" height="20" fill="#4c1"/>'
        '<rect width="%d" height="20" fill="#555"/>'
        '<rect x="%d" width="%d" height="20" fill="#4c1"/>'
        '<g fill="#fff" text-anchor="middle" '
        'font-family="Verdana,DejaVu Sans,sans-serif" font-size="11">'
        '<text x="%.1f" y="14">%s</text>'
        '<text x="%.1f" y="14">%s</text>'
        "</g></svg>"
        % (
            width,
            esc(left),
            esc(right),
            esc(left),
            esc(right),
            width,
            lw,
            lw,
            rw,
            lw / 2.0,
            esc(left),
            lw + rw / 2.0,
            esc(right),
        )
    )


def render_html(label, current, baseline, base_label, compare, history, warnings, failures, flood=()):
    resources = (
        "<tr><th>cpu</th><td>%s</td><td>%s</td></tr>"
        "<tr><th>rss</th><td>%d KiB</td><td>%s</td></tr>"
        "<tr><th>binary</th><td>%d bytes</td><td>%s</td></tr>"
        % (
            esc(fmt_ms(current["cpu_ms"])),
            esc(
                "n/a"
                if baseline is None
                else fmt_pct(pct_delta(current["cpu_ms"], baseline["cpu_ms"]))
            ),
            current["rss_kib"],
            esc(
                "n/a"
                if baseline is None
                else fmt_pct(pct_delta(current["rss_kib"], baseline["rss_kib"]))
            ),
            current["binary_bytes"],
            esc(
                "n/a"
                if baseline is None
                else fmt_pct(
                    pct_delta(current["binary_bytes"], baseline["binary_bytes"])
                )
            ),
        )
    )
    base_note = ""
    if baseline is not None:
        base_note = " vs %s" % esc(base_label)
    return """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1"/>
<title>sshift bench %s</title>
<style>
:root { color-scheme: light; }
* { box-sizing: border-box; }
body { margin: 0; font: 14px/1.45 ui-sans-serif, system-ui, sans-serif; color: #1f2328; background: #f6f8fa; }
main { max-width: 980px; margin: 0 auto; padding: 20px 16px 40px; }
h1 { font-size: 20px; font-weight: 650; margin: 0 0 4px; }
h2 { font-size: 15px; margin: 0 0 8px; }
.sub, footer { color: #656d76; }
.card { background: #fff; border: 1px solid #d0d7de; border-radius: 8px; padding: 12px 14px; margin-top: 12px; }
.tbl { overflow-x: auto; }
table { border-collapse: collapse; width: 100%%; font-variant-numeric: tabular-nums; }
th, td { border-bottom: 1px solid #d0d7de; padding: 6px 8px; text-align: right; white-space: nowrap; }
th:first-child, td:first-child { text-align: left; }
th { font-weight: 600; color: #656d76; }
.d.good { color: #1a7f37; }
.d.bad { color: #d1242f; }
.fail { background: #fff5f5; border-color: #ff8182; }
.warn { background: #fff8c5; border-color: #d4a72c; }
.fail ul, .warn ul { margin: 0; padding-left: 18px; }
img.badge { height: 20px; vertical-align: middle; }
@media (max-width: 640px) {
  main { padding: 12px 8px 28px; }
  table { font-size: 12px; }
  h1 { font-size: 18px; }
}
</style>
</head>
<body>
<main>
<h1>sshift bench %s <img class="badge" src="badge.svg" alt="en p50 %s"/></h1>
<p class="sub">%s · times in ms, lower is better%s</p>
%s
%s
<section class="card">
<h2>Metrics</h2><p>Synthetic PTY. First preview or peer acknowledgement, whichever arrives first. Small samples make tail percentiles noisy. <a href="https://github.com/justn-hyeok/sshift/blob/main/BENCHMARKS.md">Method</a></p>
<div class="tbl"><table>
<thead><tr><th>metric</th><th>n</th><th>previews</th><th>p50</th><th>p50 Δ</th><th>p95</th><th>p95 Δ</th><th>p99</th><th>p99 Δ</th><th>previews vs base</th></tr></thead>
<tbody>
%s
</tbody></table></div>
</section>
<section class="card">
<h2>Resources</h2>
<div class="tbl"><table>
<thead><tr><th></th><th>current</th><th>vs baseline</th></tr></thead>
<tbody>%s</tbody>
</table></div>
</section>
%s
<section class="card">
<h2>English and Korean p50 trend</h2>
%s
</section>
<footer>Self-contained report. No external scripts or fonts.</footer>
</main>
</body>
</html>
""" % (
        esc(label),
        esc(label),
        esc(fmt_ms(current["metrics"]["typing/en"]["p50"])),
        esc(current["mode"]),
        base_note,
        html_notes(failures, "card fail"),
        html_notes(warnings, "card warn"),
        html_metric_rows(current, baseline),
        resources,
        html_flood(flood) + html_compare(compare),
        trend_svg(history),
    )


def write_text(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def write_github_summary(text):
    target = os.environ.get("GITHUB_STEP_SUMMARY")
    if not target:
        return
    with open(target, "a", encoding="utf-8") as handle:
        handle.write(text)
        if not text.endswith("\n"):
            handle.write("\n")


def build_parser():
    parser = argparse.ArgumentParser(description="Render sshift bench JSON as a Pages report.")
    parser.add_argument("--current", required=True, help="current bench_ci JSON")
    parser.add_argument("--label", required=True, help="current version or run label")
    parser.add_argument("--out", required=True, help="output directory")
    parser.add_argument("--baseline", help="optional baseline bench_ci JSON")
    parser.add_argument("--base-label", help="baseline label")
    parser.add_argument("--compare", help="optional bench_compare JSON")
    parser.add_argument("--flood", help="optional bench_flood JSON")
    parser.add_argument("--flood-baseline", help="optional baseline bench_flood JSON")
    parser.add_argument("--history", help="optional prior history JSON")
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    if args.base_label and not args.baseline:
        raise InputError("--base-label requires --baseline")
    label = clean_text(args.label, "label", MAX_LABEL)
    current = parse_report(load_json(args.current), "current")
    baseline = None
    base_label = None
    if args.baseline:
        baseline = parse_report(load_json(args.baseline), "baseline")
        base_label = clean_text(args.base_label or "baseline", "base-label", MAX_LABEL)
    compare = parse_compare(load_json(args.compare)) if args.compare else None
    if args.flood_baseline and not (args.flood and args.baseline):
        raise InputError("--flood-baseline requires --flood and --baseline")
    flood = flood_rows(
        parse_flood(load_json(args.flood)) if args.flood else {},
        parse_flood(load_json(args.flood_baseline)) if args.flood_baseline else {},
    )
    prior = parse_history(load_json(args.history)) if args.history else []
    failures = preview_failures(current, baseline)
    warnings = noisy_warnings(current, baseline)
    history = merge_history(prior, snapshot(current, label))
    out = Path(args.out)
    summary = render_summary(
        label, current, baseline, base_label, compare, warnings, failures, flood
    )
    write_text(out / "summary.md", summary if summary.endswith("\n") else summary + "\n")
    write_text(out / "history.json", json.dumps(history, indent=2, sort_keys=True) + "\n")
    write_text(out / "badge.svg", badge_svg(current["metrics"]["typing/en"]["p50"]))
    write_text(
        out / "index.html",
        render_html(
            label, current, baseline, base_label, compare, history, warnings, failures, flood
        ),
    )
    write_github_summary(summary)
    sys.stdout.write(summary if summary.endswith("\n") else summary + "\n")
    if failures:
        sys.stderr.write("\n".join(failures) + "\n")
        return 1
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except InputError as exc:
        sys.stderr.write(str(exc) + "\n")
        sys.exit(1)
