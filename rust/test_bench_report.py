"""CLI checks for rust/bench_report.py. Stdlib only."""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPORT = Path(__file__).with_name("bench_report.py")
REQUIRED = (
    "typing/en",
    "typing/ko",
    "click",
    "scroll",
    "enter",
    "backspace",
)


def metric(n=20, p50=0.1, p95=0.2, p99=0.3, previews=20):
    data = {"n": n, "p50": p50, "p95": p95, "p99": p99}
    if previews is not None:
        data["previews"] = previews
    return data


def report(**overrides):
    data = {
        "mode": "full",
        "metrics": {
            name: metric()
            for name in REQUIRED
        },
        "cpu_ms": 123.4,
        "rss_kib": 1234,
        "binary_bytes": 123456,
    }
    data["metrics"]["delay/0"] = metric(n=8, p50=1.5, p95=2.0, p99=2.5, previews=None)
    data["metrics"]["output/4MiB"] = metric(n=4, p50=10.0, p95=12.0, p99=13.0, previews=None)
    data.update(overrides)
    if "metrics" in overrides:
        data["metrics"] = overrides["metrics"]
    return data


def compare_payload():
    one = {name: metric() for name in REQUIRED}
    return {
        "metrics": {
            "local": one,
            "ssh": {name: metric(p50=12.0, p95=20.0, p99=25.0) for name in REQUIRED},
            "mosh": {name: metric(p50=8.0, p95=11.0, p99=14.0) for name in REQUIRED},
            "sshift": {name: metric(p50=0.12, p95=0.22, p99=0.31) for name in REQUIRED},
        }
    }


def write_json(path, payload):
    Path(path).write_text(json.dumps(payload), encoding="utf-8")


def run_report(args, env=None):
    merged = os.environ.copy()
    merged.pop("GITHUB_STEP_SUMMARY", None)
    if env:
        merged.update(env)
    return subprocess.run(
        [sys.executable, str(REPORT), *args],
        capture_output=True,
        text=True,
        env=merged,
        check=False,
    )


class BenchReport(unittest.TestCase):
    def test_synthetic_preview_comparisons(self):
        cases = [
            # metric, baseline, current, mode, exit code, report text
            ("scroll", metric(), metric(previews=0), "full", 1, "functional loss: scroll previews 0"),
            ("scroll/400", metric(), metric(previews=0), "full", 1, "functional loss: scroll/400"),
            ("typing/ko", metric(), metric(previews=10), "full", 0, "-50.0%"),
            ("typing/ko", metric(), metric(previews=9), "full", 1, "functional loss: typing/ko"),
            ("scroll", metric(previews=0), metric(previews=0), "full", 0, "no baseline previews"),
            ("scroll", metric(), metric(previews=None), "full", 0, "unsupported"),
            ("scroll", metric(previews=None), metric(previews=0), "full", 0, "baseline unsupported"),
            ("scroll/400", None, metric(previews=0), "full", 0, "no baseline"),
            ("scroll", metric(n=0, previews=0), metric(previews=0), "full", 0, "no baseline samples"),
            ("scroll", metric(), metric(n=0, previews=0), "full", 0, "no samples"),
            ("scroll", metric(), metric(n=3, previews=0), "full", 0, "different sample counts"),
            ("scroll", metric(), metric(previews=0), "quick", 0, "different modes"),
        ]
        for name, before, after, mode, code, expected in cases:
            with self.subTest(name=name, expected=expected), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                baseline, current = report(), report(mode=mode)
                if before is not None:
                    baseline["metrics"][name] = before
                current["metrics"][name] = after
                write_json(root / "base.json", baseline)
                write_json(root / "current.json", current)
                proc = run_report([
                    "--current", str(root / "current.json"), "--label", "synthetic",
                    "--baseline", str(root / "base.json"), "--out", str(root),
                ])
                self.assertEqual(proc.returncode, code, proc.stderr)
                for filename in ("summary.md", "index.html"):
                    self.assertIn(expected, (root / filename).read_text(encoding="utf-8"))
                shown = after.get("previews", "n/a") if after["n"] else "n/a"
                prefix = "| %s | %d | %s |" % (name, after["n"], shown)
                row = next(line for line in proc.stdout.splitlines() if line.startswith(prefix))
                if not code:
                    self.assertIn(expected, row)

    def test_writes_dashboard_and_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            current = root / "current.json"
            out = root / "site"
            write_json(current, report())
            proc = run_report(
                ["--current", str(current), "--label", "v1", "--out", str(out)]
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            for name in ("index.html", "history.json", "summary.md", "badge.svg"):
                self.assertTrue((out / name).is_file(), name)
            summary = (out / "summary.md").read_text(encoding="utf-8")
            self.assertIn("typing/en", summary)
            self.assertIn("typing/ko", summary)
            self.assertIn("0.100ms", summary)
            self.assertIn("0.200ms", summary)
            self.assertIn("0.300ms", summary)
            self.assertIn("delay/0", summary)
            self.assertIn("output/4MiB", summary)
            self.assertIn("cpu 123.400ms", summary)
            self.assertIn("rss 1234 KiB", summary)
            self.assertIn("binary 123456 bytes", summary)
            self.assertIn("previews", summary)
            badge = (out / "badge.svg").read_text(encoding="utf-8")
            self.assertIn("en p50", badge)
            self.assertIn("0.100ms", badge)
            html = (out / "index.html").read_text(encoding="utf-8")
            self.assertNotIn("<script src", html)
            self.assertNotIn("fonts.googleapis", html)
            history = json.loads((out / "history.json").read_text(encoding="utf-8"))
            self.assertEqual(history[-1]["label"], "v1")

    def test_baseline_percent_warns_without_failing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            current = report()
            current["metrics"]["click"] = metric(p50=0.2, p95=0.4, p99=0.5)
            write_json(root / "current.json", current)
            write_json(root / "baseline.json", report())
            out = root / "site"
            proc = run_report(
                [
                    "--current",
                    str(root / "current.json"),
                    "--label",
                    "pr-9",
                    "--out",
                    str(out),
                    "--baseline",
                    str(root / "baseline.json"),
                    "--base-label",
                    "v0",
                ]
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            summary = (out / "summary.md").read_text(encoding="utf-8")
            self.assertIn("+100.0%", summary)
            self.assertIn("noisy PR regression", summary)
            self.assertIn("click p50", summary)

    def test_preview_loss_fails_after_writing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            current = report()
            current["metrics"]["typing/en"] = metric(previews=0)
            write_json(root / "current.json", current)
            write_json(root / "baseline.json", report())
            out = root / "site"
            proc = run_report(
                [
                    "--current",
                    str(root / "current.json"),
                    "--label",
                    "pr-bad",
                    "--out",
                    str(out),
                    "--baseline",
                    str(root / "baseline.json"),
                    "--base-label",
                    "v0",
                ]
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertTrue((out / "summary.md").is_file())
            summary = (out / "summary.md").read_text(encoding="utf-8")
            self.assertIn("functional loss", summary)
            self.assertIn("typing/en", summary)

    def test_rejects_nan_and_missing_metric(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out = root / "site"
            nan_metrics = {
                name: {"n": 1, "p50": 0.1, "p95": 0.2, "p99": 0.3} for name in REQUIRED
            }
            nan_metrics["typing/en"]["p50"] = "NaN"
            (root / "nan.json").write_text(
                json.dumps(
                    {
                        "mode": "full",
                        "metrics": nan_metrics,
                        "cpu_ms": 1,
                        "rss_kib": 1,
                        "binary_bytes": 1,
                    }
                ).replace('"NaN"', "NaN"),
                encoding="utf-8",
            )
            proc = run_report(
                ["--current", str(root / "nan.json"), "--label", "x", "--out", str(out)]
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertFalse((out / "index.html").exists())
            broken = report()
            del broken["metrics"]["typing/ko"]
            write_json(root / "missing.json", broken)
            proc = run_report(
                [
                    "--current",
                    str(root / "missing.json"),
                    "--label",
                    "x",
                    "--out",
                    str(out),
                ]
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("typing/ko", proc.stderr)

    def test_history_dedupes_and_bounds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            entries = []
            for index in range(80):
                item = report()
                item["label"] = "h%d" % index
                item["metrics"]["typing/en"] = metric(p50=0.1 + index / 1000.0)
                entries.append(item)
            entries.append(dict(entries[0]))
            write_json(root / "history.json", entries)
            write_json(root / "current.json", report())
            out = root / "site"
            proc = run_report(
                [
                    "--current",
                    str(root / "current.json"),
                    "--label",
                    "h79",
                    "--out",
                    str(out),
                    "--history",
                    str(root / "history.json"),
                ]
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            history = json.loads((out / "history.json").read_text(encoding="utf-8"))
            labels = [item["label"] for item in history]
            self.assertEqual(len(history), 50)
            self.assertEqual(len(set(labels)), 50)
            self.assertEqual(labels[-1], "h79")
            self.assertEqual(history[-1]["metrics"]["typing/en"]["p50"], 0.1)

    def test_escapes_untrusted_label(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_json(root / "current.json", report())
            out = root / "site"
            proc = run_report(
                [
                    "--current",
                    str(root / "current.json"),
                    "--label",
                    '<script>alert(1)</script>',
                    "--out",
                    str(out),
                ]
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            html = (out / "index.html").read_text(encoding="utf-8")
            self.assertNotIn("<script>alert(1)</script>", html)
            self.assertIn("&lt;script&gt;", html)

    def test_single_sample_trend_has_visible_point(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_json(root / "current.json", report())
            out = root / "site"
            proc = run_report(
                ["--current", str(root / "current.json"), "--label", "only", "--out", str(out)]
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            html = (out / "index.html").read_text(encoding="utf-8")
            self.assertIn("<circle", html)
            self.assertIn('r="4"', html)
            self.assertIn("only", html)

    def test_flood_rows_with_and_without_baseline(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            out = root / "site"
            write_json(root / "current.json", report())
            sample = dict(metric(n=68, previews=None), max=0.321)
            write_json(root / "flood.json", {"metrics": {
                "flood/ko": sample,
                "unknown/1MiB/header": dict(sample, n=5),
            }})
            write_json(root / "prior.json", {"metrics": {
                "flood/ko": dict(sample, max=0.678),
            }})
            args = [
                "--current", str(root / "current.json"),
                "--label", "now", "--out", str(out),
            ]
            self.assertEqual(run_report(args).returncode, 0)
            self.assertNotIn("Herdr flood", (out / "index.html").read_text())
            args.extend(["--flood", str(root / "flood.json")])
            for baseline in (False, True):
                if baseline:
                    args.extend([
                        "--baseline", str(root / "current.json"),
                        "--flood-baseline", str(root / "prior.json"),
                    ])
                proc = run_report(args)
                self.assertEqual(proc.returncode, 0, proc.stderr)
                summary = (out / "summary.md").read_text()
                self.assertIn("| flood/ko | current | 68 |", summary)
                self.assertIn("| unknown/1MiB/header | current | 5 |", summary)
                for text in (summary, (out / "index.html").read_text()):
                    self.assertIn("Herdr flood", text)
                    self.assertIn("Small samples", text)
                    self.assertIn("0.321ms", text)
                    self.assertEqual("0.678ms" in text, baseline)
                self.assertNotIn("flood/ko", (out / "history.json").read_text())

    def test_invalid_flood_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_json(root / "current.json", report())
            args = [
                "--current", str(root / "current.json"),
                "--label", "now", "--out", str(root / "site"),
            ]
            path = root / "flood.json"
            proc = run_report(args + ["--flood-baseline", str(path)])
            self.assertIn("--flood-baseline requires", proc.stderr)
            for changes in ({"n": 0}, {"max": 0.1}, {"max": None}):
                sample = dict(metric(previews=None), max=0.5)
                sample.update(changes)
                write_json(path, {"metrics": {"flood/tiny": sample}})
                proc = run_report(args + ["--flood", str(path)])
                self.assertEqual(proc.returncode, 1)
                self.assertIn("flood/tiny", proc.stderr)
                self.assertNotIn("Traceback", proc.stderr)

    def test_compare_and_github_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_json(root / "current.json", report())
            write_json(root / "compare.json", compare_payload())
            step = root / "step.md"
            out = root / "site"
            proc = run_report(
                [
                    "--current",
                    str(root / "current.json"),
                    "--label",
                    "rel-1",
                    "--out",
                    str(out),
                    "--compare",
                    str(root / "compare.json"),
                ],
                env={"GITHUB_STEP_SUMMARY": str(step)},
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            summary = (out / "summary.md").read_text(encoding="utf-8")
            self.assertIn("## Compare", summary)
            self.assertIn("mosh", summary)
            self.assertIn("sshift", summary)
            self.assertEqual(step.read_text(encoding="utf-8"), summary)
            html = (out / "index.html").read_text(encoding="utf-8")
            self.assertIn("Compare p50", html)


if __name__ == "__main__":
    unittest.main()
