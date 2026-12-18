"""Point selection decisions for dealer sites; no network."""

import unittest

import copy

from points import SELECT, apply, decide, discovery_parties, plan_parties, write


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
        hyphenated = resolution(candidate(0, postal="1000-001"), administrative_copy(1), accepted=1)
        self.assertEqual((0, SELECT), decide(location(postal="1000 001", country="PT"), hyphenated))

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


class DiscoveryPartiesTest(unittest.TestCase):
    def test_should_keep_operators_of_dealer_and_auction_house_sources_without_a_partnership(self):
        sources = [
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_b"}},
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_a", "partner": False}},
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_a"}},
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_p", "partner": True}},
            {"listingSourceType": "DEALER", "operator": {"partyId": "pty_p"}},
            {"listingSourceType": "AUCTION_HOUSE", "operator": {"partyId": "pty_h"}},
            {"listingSourceType": "MARKETPLACE", "operator": {"partyId": "pty_m"}},
            {"listingSourceType": "AUCTION_PLATFORM", "operator": {"partyId": "pty_q"}},
        ]
        self.assertEqual(["pty_a", "pty_b", "pty_h"], discovery_parties(sources))


LOCATION_PATH = "/v1/parties/pty_a/locations/ploc_a"
RESOLUTION_PATH = "/v1/admin/parties/pty_a/locations/ploc_a/resolution"


class FakeApi:
    """The location, its resolution and accept-candidate, with an optional failure per path."""

    def __init__(self, site, found):
        self.site, self.found, self.posts, self.fail = site, found, [], {}

    def request(self, method, path, body=None):
        if path in self.fail:
            raise RuntimeError(self.fail[path])
        if method == "POST" and path == RESOLUTION_PATH + "/accept-candidate":
            self.posts.append(body)
            self.found = self.found | {"selectedCandidateIndex": body["candidateIndex"]}
            return {"resolution": self.found}
        if path == RESOLUTION_PATH:
            return {"resolution": self.found}
        if path == LOCATION_PATH:
            return self.site
        if path.startswith("/v1/parties/pty_a/locations?"):
            return {"items": [self.site]}
        raise AssertionError(f"unexpected {method} {path}")


def unique_match():
    return resolution(candidate(0), administrative_copy(1), accepted=1)


class WriteTest(unittest.TestCase):
    def plans(self, api):
        return plan_parties(api, ["pty_a"], workers=1)

    def test_should_select_the_planned_candidate_with_the_current_location_revision(self):
        api = FakeApi(location(), unique_match())
        plans = self.plans(api)
        api.site = api.site | {"revision": 4}

        self.assertEqual((1, 0), write(api, plans, log=lambda *_, **__: None))
        self.assertEqual([{"expectedRevision": 4, "resolutionId": "res_a", "generation": 1,
                           "candidateIndex": 0}], api.posts)

    def test_should_not_select_when_the_resolution_changed_since_planning(self):
        api = FakeApi(location(), unique_match())
        plans = self.plans(api)
        api.found = api.found | {"generation": 2}

        with self.assertRaisesRegex(ValueError, "changed since planning"):
            apply(api, plans[0])
        self.assertEqual([], api.posts)

    def test_should_fail_when_the_selection_does_not_read_back(self):
        api = FakeApi(location(), unique_match())
        plan = self.plans(api)[0]
        api.request = (lambda original: lambda method, path, body=None: (
            None if method == "POST" else original(method, path, body)))(api.request)

        with self.assertRaisesRegex(ValueError, "readback"):
            apply(api, plan)

    def test_should_stop_writing_on_an_authorization_failure(self):
        api = FakeApi(location(), unique_match())
        plans = self.plans(api)
        plans = plans + [copy.deepcopy(plans[0])]
        api.fail[LOCATION_PATH] = "Aura API returned HTTP 401; reconcile before retrying writes"

        self.assertEqual((0, 1), write(api, plans, log=lambda *_, **__: None))


if __name__ == "__main__":
    unittest.main()
