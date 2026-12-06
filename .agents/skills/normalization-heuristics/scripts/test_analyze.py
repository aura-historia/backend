"""Regression classification, PR table and fixture generation, on synthetic replay records."""

import json
from pathlib import Path
import tempfile
import unittest

from analyze import (
    capture_time, comparison_rows, digest, fixture_line, is_decided, merge_shards, merged_summary, needs_review,
    regressions, synthetic_case,
)

FIXTURES = Path(__file__).resolve().parents[4] / (
    "src/product-listing-normalization-replay/tests/fixtures/reviewed_cases.jsonl")


def record(case_id, status, issues=(), **fields):
    return {"type": "case", "caseId": case_id, "status": status,
            "issues": [{"field": f, "reason": r} for f, r in issues], "fields": fields}


def compare(before, after):
    return regressions({case_id: digest(case) for case_id, case in before.items()}, after.values())


AVAILABLE = {"action": "SET", "value": "AVAILABLE"}
UNSUPPORTED = {"action": "SET", "value": "UNSUPPORTED"}


class DecidedTest(unittest.TestCase):
    def test_should_count_only_applied_values_as_decisions(self):
        self.assertTrue(is_decided(AVAILABLE))
        self.assertTrue(is_decided({"kind": "RESOLVED", "worldwide": True}))
        for value in (UNSUPPORTED, {"action": "SET", "value": "NO_ASSERTION"}, {"action": "UNCHANGED"},
                      {"kind": "NO_ASSERTION"}, {"kind": "UNSUPPORTED"}, None, {"error": "x"}):
            self.assertFalse(is_decided(value), value)


class RegressionTest(unittest.TestCase):
    def test_should_accept_repairs_and_reattributed_abstentions(self):
        before = {
            "a": record("a", "UNRESOLVED", [("AVAILABILITY", "AVAILABILITY_UNRECOGNIZED")], availability=UNSUPPORTED),
            "b": record("b", "UNRESOLVED", [("SHIPPING", "SHIPPING_CONDITIONAL_CLAUSE")]),
        }
        after = {
            "a": record("a", "RESOLVED", availability=AVAILABLE),
            "b": record("b", "UNRESOLVED", [("SHIPPING", "SHIPPING_UNRECOGNIZED_DELIVERY_CLAUSE")]),
        }
        report = compare(before, after)
        self.assertFalse(needs_review(report))
        self.assertEqual({("SHIPPING", "SHIPPING_CONDITIONAL_CLAUSE", "SHIPPING_UNRECOGNIZED_DELIVERY_CLAUSE"): 1},
                         dict(report["reattributed"]))

    def test_should_flag_worse_statuses_new_issues_changed_decisions_and_missing_cases(self):
        before = {
            "worse": record("worse", "RESOLVED"),
            "new": record("new", "RESOLVED"),
            "changed": record("changed", "RESOLVED", availability=AVAILABLE),
            "gone": record("gone", "RESOLVED"),
        }
        after = {
            "worse": record("worse", "INVALID", [("PRICE", "PRICE_PARSE_FAILED")]),
            "new": record("new", "UNRESOLVED", [("TITLE", "TITLE_UNKNOWN_LANGUAGE")]),
            "changed": record("changed", "RESOLVED", availability={"action": "SET", "value": "SOLD_OUT"}),
        }
        report = compare(before, after)
        self.assertTrue(needs_review(report))
        self.assertEqual(["gone"], report["missing"])
        self.assertEqual(2, sum(report["worse"].values()))
        self.assertIn(("TITLE", "TITLE_UNKNOWN_LANGUAGE"), report["new_issues"])
        self.assertEqual({"availability": 1}, dict(report["changed_decisions"]))


class ReportingTest(unittest.TestCase):
    def test_should_compare_resolved_counts_per_recorded_issue(self):
        before = {"recordedIssues": {"PRICE/PRICE_PARSE_FAILED": {"INVALID": 10}}, "statuses": {}}
        after = {"recordedIssues": {"PRICE/PRICE_PARSE_FAILED": {"INVALID": 7, "RESOLVED": 3}}, "statuses": {}}
        self.assertEqual([("PRICE/PRICE_PARSE_FAILED", 10, 0, 3)], comparison_rows(before, after))

    def test_should_build_fixtures_in_the_shape_and_style_of_the_reviewed_file(self):
        existing = json.loads(FIXTURES.read_text(encoding="utf-8").splitlines()[0])
        spec = {"name": "example", "category": "REPAIRED", "title": "Antique oak chair",
                "description": "A restored oak chair.", "availability": "Bestellen", "fields": ["availability"]}
        case = synthetic_case(spec)
        self.assertEqual(set(existing["case"]), set(case))
        self.assertEqual(set(existing["case"]["evidence"]["input"]), set(case["evidence"]["input"]))
        self.assertEqual("", case["listingSourceId"])
        result = {"status": "RESOLVED", "decision": "RESOLVED", "issues": [], "fields": {"availability": AVAILABLE}}
        line = fixture_line(spec, result)
        self.assertIn('"name": "example"', line)
        self.assertEqual({"status", "decision", "issues", "fields"}, set(json.loads(line)["expected"]))

    def test_should_refuse_to_pin_a_field_that_an_invalid_result_does_not_write(self):
        spec = {"name": "example", "category": "NEGATIVE", "title": "Antique oak chair",
                "description": "A restored oak chair.", "price": "12,- 13,- €", "fields": ["price"]}
        result = {"status": "INVALID", "decision": "INVALID", "issues": [], "fields": {}}
        with self.assertRaises(SystemExit):
            fixture_line(spec, result)
        self.assertEqual({}, json.loads(fixture_line({**spec, "fields": []}, result))["expected"]["fields"])


class MergeTest(unittest.TestCase):
    def summary(self, cases, resolved, completed=True, version=7):
        return {"type": "summary", "completed": completed, "error": None, "cases": cases,
                "statuses": {"RESOLVED": resolved, "UNRESOLVED": cases - resolved},
                "recordedIssues": {"PRICE/PRICE_PARSE_FAILED": {"RESOLVED": resolved}},
                "diagnosticsVersion": 1, "rawValuesEvaluatorVersion": version, "gitSha": "abc"}

    def test_should_add_up_the_counts_of_shard_replays(self):
        merged = merged_summary([self.summary(3, 1), self.summary(5, 2)])
        self.assertEqual(8, merged["cases"])
        self.assertEqual({"RESOLVED": 3, "UNRESOLVED": 5}, merged["statuses"])
        self.assertEqual({"PRICE/PRICE_PARSE_FAILED": {"RESOLVED": 3}}, merged["recordedIssues"])
        self.assertTrue(merged["completed"])

    def test_should_report_an_incomplete_shard_and_refuse_mixed_evaluators(self):
        self.assertFalse(merged_summary([self.summary(3, 1), self.summary(5, 2, completed=False)])["completed"])
        with self.assertRaises(SystemExit):
            merged_summary([self.summary(3, 1), self.summary(5, 2, version=8)])


class MergeShardsTest(unittest.TestCase):
    def shard(self, directory, name, cases, summaries):
        path = Path(directory) / name
        lines = [json.dumps(record("c" + str(i), "RESOLVED"), separators=(",", ":")) for i in cases]
        lines += [json.dumps(summary, separators=(",", ":")) for summary in summaries]
        path.write_text("\n".join(lines) + "\n")
        return path

    def test_should_write_every_case_and_one_summary_readable_only_by_the_owner(self):
        summary = MergeTest().summary(1, 1)
        with tempfile.TemporaryDirectory() as directory:
            shards = [self.shard(directory, "a", [1], [summary]), self.shard(directory, "b", [2], [summary])]
            out = Path(directory) / "out.jsonl"
            merge_shards(out, shards)
            records = [json.loads(line) for line in out.read_text().splitlines()]
            self.assertEqual(["c1", "c2"], [r["caseId"] for r in records if r.get("type") == "case"])
            self.assertEqual([2], [r["cases"] for r in records if r.get("type") == "summary"])
            self.assertEqual(0o600, out.stat().st_mode & 0o777)

    def test_should_not_replace_the_output_when_a_shard_has_no_summary_or_did_not_complete(self):
        incomplete = {**MergeTest().summary(1, 1), "completed": False, "error": "line 3: malformed"}
        for shard_summaries in ([], [incomplete]):
            with tempfile.TemporaryDirectory() as directory:
                out = Path(directory) / "out.jsonl"
                out.write_text("previous\n")
                with self.assertRaises(SystemExit):
                    merge_shards(out, [self.shard(directory, "a", [1], shard_summaries)])
                self.assertEqual("previous\n", out.read_text())
                self.assertEqual(["a", "out.jsonl"], sorted(p.name for p in Path(directory).iterdir()))


class CaptureTimeTest(unittest.TestCase):
    def test_should_read_the_capture_time_from_a_uuid_v7_revision_id(self):
        self.assertEqual("2026-11-10 13:41", capture_time("01a1c5b1-3f10-7000-8000-000000000000"))


if __name__ == "__main__":
    unittest.main()
