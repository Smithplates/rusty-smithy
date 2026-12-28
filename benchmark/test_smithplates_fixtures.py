"""Check operation target diagnostics from the catalog host."""

import unittest
from collections import Counter

from smithplates_fixtures import matches_failures


class TargetDiagnostics(unittest.TestCase):
    message = "ERROR: invalid operation input target example#ClientMessage"
    source = "model.smithy at bytes 1..7"

    def test_rejects_longer_target_id(self):
        stderr = f'Error: "{self.source}: {self.message}V2"'
        self.assertFalse(matches_failures(stderr, "Target", Counter([self.message])))

    def test_counts_repeated_targets_with_optional_related_locations(self):
        line = f"{self.source}: {self.message}"
        stderr = f'Error: "{line} (related: {self.source})\\n{line}\\n{line}"'
        self.assertTrue(matches_failures(stderr, "Target", Counter({self.message: 3})))
        self.assertFalse(matches_failures(stderr, "Target", Counter({self.message: 2})))
