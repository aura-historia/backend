"""Postal-code subdivision derivation and reconciliation decisions; no network."""

import unittest

from postal_subdivisions import derive, postal_key, reconciled_geography, with_derived_subdivision
from subdivisions import decide


def geography(country, postal=None, subdivision=None):
    return {"referenceRelease": "iso-codes-4.20.1", "country": country} | (
        {"postalCode": postal} if postal else {}) | ({"subdivision": subdivision} if subdivision else {})


def resolution(*candidates):
    return {"candidates": [{"index": i, "geography": geography(c, p)} for i, (c, p) in enumerate(candidates)]}


class DeriveTest(unittest.TestCase):
    def test_should_derive_state_level_codes_per_country(self):
        for country, postal, expected in [
            ("DE", "80331", "DE-BY"), ("DE", "10115", "DE-BE"), ("AT", "1010", "AT-9"),
            ("CH", "8001", "CH-ZH"), ("NL", "1012 JS", "NL-NH"), ("FR", "75001", "FR-IDF"),
            ("FR", "20000", "FR-20R"), ("IT", "00184", "IT-62"), ("ES", "28013", "ES-MD"),
            ("GB", "SW1A 2AA", "GB-ENG"), ("GB", "EH2 2EQ", "GB-SCT"), ("GB", "CF10 1BJ", "GB-WLS"),
            ("GB", "BT1 5GS", "GB-NIR"), ("BE", "1000", "BE-BRU"), ("BE", "2000", "BE-VLG"),
            ("BE", "4000", "BE-WAL"), ("US", "10118", "US-NY"), ("US", "20500", "US-DC"),
        ]:
            with self.subTest(country=country, postal=postal):
                self.assertEqual(expected, derive(country, postal))

    def test_should_tolerate_common_spellings(self):
        self.assertEqual("DE-BY", derive("DE", "D-80331"))
        self.assertEqual("CH-ZH", derive("CH", "CH-8001"))
        self.assertEqual("FR-IDF", derive("FR", "75008 CEDEX 08"))
        self.assertEqual("GB-ENG", derive("GB", "sw1a2aa"))
        self.assertEqual("GB-ENG", derive("GB", "SW1A 2"))
        self.assertEqual("GB-NIR", derive("GB", "BT23 4"))
        self.assertEqual("NL-NH", derive("NL", "1012JS"))
        self.assertEqual("US-NY", derive("US", "10118-0110"))

    def test_should_abstain_on_unknown_shapes_and_countries(self):
        self.assertIsNone(postal_key("DE", "8033"))
        self.assertIsNone(derive("DE", "Munich"))
        self.assertIsNone(derive("JP", "100-0001"))
        self.assertIsNone(derive("DE", None))

    def test_should_abstain_on_postcodes_listed_under_several_subdivisions(self):
        self.assertIsNone(derive("CH", "6340"))


class DecideTest(unittest.TestCase):
    def test_should_assert_subdivision_derived_from_postal_code(self):
        self.assertEqual(("DE-BY", "POSTAL_CODE"), decide(geography("DE", "80331"), None))

    def test_should_move_finer_subdivision_to_its_parent(self):
        self.assertEqual(("FR-IDF", "FINER_SUBDIVISION"), decide(geography("FR", "75001", "FR-75C"), None))

    def test_should_never_overwrite_an_asserted_subdivision(self):
        self.assertEqual((None, "CURRENT"), decide(geography("DE", "80331", "DE-BY"), None))
        self.assertEqual((None, "ASSERTED_DIFFERS"), decide(geography("DE", "80331", "DE-BW"), None))

    def test_should_skip_ambiguous_and_unrecognised_postal_codes(self):
        self.assertEqual((None, "AMBIGUOUS_POSTAL_CODE"), decide(geography("CH", "6340"), None))
        self.assertEqual((None, "UNRECOGNISED_POSTAL_CODE"), decide(geography("DE", "PLZ fehlt"), None))

    def test_should_skip_uncovered_countries(self):
        self.assertEqual((None, "COUNTRY_NOT_COVERED"), decide(geography("JP", "100-0001"), None))

    def test_should_use_geocoded_postal_codes_only_when_they_agree(self):
        agreeing = resolution(("GB", "EH1 1YZ"), ("GB", "EH2 2EQ"), ("CA", "N6A 1A1"))
        self.assertEqual(("GB-SCT", "GEOCODED_POSTAL_CODE"), decide(geography("GB"), agreeing))
        disagreeing = resolution(("GB", "NP20 1AA"), ("GB", "PO30 1AA"))
        self.assertEqual((None, "CANDIDATES_DISAGREE"), decide(geography("GB"), disagreeing))
        self.assertEqual((None, "NO_POSTAL_CODE"), decide(geography("GB"), resolution(("GB", None))))
        self.assertEqual((None, "NO_POSTAL_CODE"), decide(geography("GB"), None))


class OnboardingTest(unittest.TestCase):
    def test_should_add_derived_subdivision_only_when_missing(self):
        self.assertEqual("DE-BY", with_derived_subdivision(geography("DE", "80331"))["subdivision"])
        self.assertEqual("DE-BW", with_derived_subdivision(geography("DE", "80331", "DE-BW"))["subdivision"])
        self.assertNotIn("subdivision", with_derived_subdivision(geography("CH", "6340")))

    def test_should_accept_only_reconciled_subdivision_changes(self):
        reviewed = geography("DE", "80331")
        self.assertTrue(reconciled_geography(reviewed, reviewed))
        self.assertTrue(reconciled_geography(reviewed, geography("DE", "80331", "DE-BY")))
        self.assertTrue(reconciled_geography(geography("FR", "75001", "FR-75C"), geography("FR", "75001", "FR-IDF")))
        self.assertFalse(reconciled_geography(reviewed, geography("DE", "80333", "DE-BY")))
        self.assertFalse(reconciled_geography(reviewed, geography("DE", "80331", "AT-9")))
        self.assertFalse(reconciled_geography(geography("DE", "80331", "DE-BW"), geography("DE", "80331", "DE-BY")))


if __name__ == "__main__":
    unittest.main()
