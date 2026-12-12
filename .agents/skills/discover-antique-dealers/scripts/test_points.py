"""Point selection decisions for dealer sites; no network."""

import unittest

from points import SELECT, decide, dealer_parties


def location(roles=("REGISTERED_ADDRESS",), postal="80331", country="DE", **extra):
    geography = {"country": country} | ({"postalCode": postal} if postal else {})
    return {"id": "ploc_a", "partyId": "pty_a", "lifecycle": "ACTIVE", "roles": list(roles),
            "geography": geography, "revision": 3} | extra


def candidate(index, postal="80331", precision="PREMISES", acceptable=True):
    found = {"index": index, "acceptable": acceptable, "geography": {"country": "DE"}}
    if postal:
        found["geography"]["postalCode"] = postal
    if precision:
        found["position"] = {"latitudeDegrees": 48.1, "longitudeDegrees": 11.5, "precision": precision}
    return found


def resolution(*candidates, status="ACCEPTED", accepted=None, selected=None):
    found = {"resolutionId": "res_a", "generation": 1, "status": status, "candidates": list(candidates)}
    if accepted is not None:
        found["acceptedCandidateIndex"] = accepted
    if selected is not None:
        found["selectedCandidateIndex"] = selected
    return found


def administrative_copy(index):
    """The country/subdivision-only candidate PRECISION_FIRST_V1 accepts after a unique match."""
    return {"index": index, "acceptable": True, "geography": {"country": "DE"}}


class DecideTest(unittest.TestCase):
    def test_should_select_the_unique_premises_candidate_whose_postal_code_matches(self):
        accepted = resolution(candidate(0), administrative_copy(1), accepted=1)
        ambiguous = resolution(candidate(0, postal="10115"), candidate(1, postal="80 331"),
                               status="AMBIGUOUS")
        for roles in [("BUSINESS_PREMISES",), ("REGISTERED_ADDRESS", "CORRESPONDENCE"), ("WAREHOUSE",)]:
            with self.subTest(roles=roles):
                self.assertEqual((0, SELECT), decide(location(roles), accepted))
        self.assertEqual((1, SELECT), decide(location(postal="80331"), ambiguous))
        zip_plus_four = resolution(candidate(0, postal="10118-0110"), administrative_copy(1), accepted=1)
        self.assertEqual((0, SELECT), decide(location(postal="10118", country="US"), zip_plus_four))
        self.assertEqual((None, "NO_POSTAL_MATCH"),
                         decide(location(postal="10118"), zip_plus_four))

    def test_should_leave_sites_the_rule_cannot_decide(self):
        for site, found, reason in [
            (location(("CORRESPONDENCE",)), resolution(candidate(0), accepted=0), "CORRESPONDENCE_ONLY"),
            (location(lifecycle="RETIRED"), resolution(candidate(0)), "NOT_ACTIVE"),
            (location(position={"precision": "PREMISES"}), None, "SUBMITTED_POSITION"),
            (location(), None, "NO_RESOLUTION"),
            (location(), resolution(status="PENDING"), "PENDING"),
            (location(), resolution(status="NO_MATCH"), "NO_MATCH"),
            (location(), resolution(candidate(0), administrative_copy(1), accepted=1, selected=1), "REVIEWED"),
            (location(), resolution(candidate(0), accepted=0), "POINT_ACCEPTED"),
            (location(postal=None), resolution(candidate(0), administrative_copy(1), accepted=1),
             "NO_SUBMITTED_POSTAL_CODE"),
            (location(), resolution(candidate(0, postal="10115"), administrative_copy(1), accepted=1),
             "NO_POSTAL_MATCH"),
            (location(), resolution(candidate(0), candidate(1), status="AMBIGUOUS"), "SEVERAL_POSTAL_MATCHES"),
            (location(), resolution(candidate(0, precision="STREET"), administrative_copy(1), accepted=1),
             "MATCH_NOT_PREMISES"),
            (location(), resolution(candidate(0, acceptable=False), status="AMBIGUOUS"), "MATCH_NOT_PREMISES"),
        ]:
            with self.subTest(reason=reason):
                self.assertEqual((None, reason), decide(site, found))


class DealerPartiesTest(unittest.TestCase):
    def test_should_keep_operators_of_dealer_sources_without_a_partnership(self):
        sources = [
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_b"}},
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_a", "partner": False}},
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_a"}},
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_p", "partner": True}},
            {"listingSourceType": "AUCTION_HOUSE", "operator": {"partyId": "pty_h"}},
        ]
        self.assertEqual(["pty_a", "pty_b"], dealer_parties(sources))


if __name__ == "__main__":
    unittest.main()
