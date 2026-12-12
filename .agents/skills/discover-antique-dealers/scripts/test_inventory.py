"""Dealer inventory policy decisions and readback; no network."""

import unittest

from unittest.mock import patch

from inventory import (LEGACY_REFERENCE, POLICY_REFERENCE, apply, decide, default_site, inspect,
                       sole_source_parties,
                       policy_evidence, read, same_inventory)

EXPLICIT = {"reference": "https://dealer.example/showroom", "scope": "ADVERTISED_INVENTORY", "granularity": "SITE"}
LEGACY = {"reference": LEGACY_REFERENCE, "scope": "ADVERTISED_INVENTORY", "granularity": "SITE"}


def site(id, roles=("BUSINESS_PREMISES",), country="DE", subdivision="DE-BY"):
    return {"id": id, "roles": roles, "country": country, "subdivision": subdivision}


def default(location="ploc_a", inventory=None, eligibility="ACTIVE", business=None):
    assignment = {"partyLocationId": location} | ({"advertisedInventory": inventory} if inventory else {}) \
        | ({"businessAssociation": business} if business else {})
    return {"revision": 2, "eligibility": eligibility, "assignment": assignment}


MAIL = ("CORRESPONDENCE",)


class DecideTest(unittest.TestCase):
    def test_should_set_site_for_dealer_with_single_selected_location(self):
        self.assertEqual(("SET", "SINGLE_STOCK_SITE"), decide("DEALER", [site("ploc_a")], default()))

    def test_should_ignore_correspondence_only_sites_when_counting_stock_sites(self):
        locations = [site("ploc_a"), site("ploc_b", MAIL, subdivision="DE-BE")]
        self.assertEqual(("SET", "SINGLE_STOCK_SITE"), decide("DEALER", locations, default()))

    def test_should_assert_subdivision_when_all_stock_sites_share_it(self):
        locations = [site("ploc_a"), site("ploc_b", ("WAREHOUSE",))]
        self.assertEqual(("SET", "SHARED_SUBDIVISION"), decide("DEALER", locations, default()))

    def test_should_assert_country_when_stock_sites_share_only_the_country(self):
        locations = [site("ploc_a"), site("ploc_b", subdivision="DE-BE")]
        self.assertEqual(("SET", "SHARED_COUNTRY"), decide("DEALER", locations, default()))

    def test_should_assert_country_when_a_stock_site_lacks_its_subdivision(self):
        locations = [site("ploc_a"), site("ploc_b", subdivision=None)]
        self.assertEqual(("SET", "SHARED_COUNTRY"), decide("DEALER", locations, default()))

    def test_should_skip_dealer_with_stock_sites_in_several_countries(self):
        locations = [site("ploc_a"), site("ploc_b", country="AT", subdivision="AT-9")]
        self.assertEqual((None, "SEVERAL_COUNTRIES"), decide("DEALER", locations, default()))

    def test_should_skip_stock_sites_without_known_country(self):
        locations = [site("ploc_a"), site("ploc_b", country=None, subdivision=None)]
        self.assertEqual((None, "STOCK_SITE_WITHOUT_COUNTRY"), decide("DEALER", locations, default()))

    def test_should_skip_non_dealer_sources(self):
        self.assertEqual((None, "NOT_DEALER"), decide("AUCTION_HOUSE", [site("ploc_a")], default()))

    def test_should_skip_sources_without_default(self):
        self.assertEqual((None, "NO_DEFAULT"), decide("DEALER", [site("ploc_a")], {"revision": 1}))

    def test_should_skip_retired_default(self):
        self.assertEqual((None, "RETIRED_DEFAULT"),
                         decide("DEALER", [site("ploc_b")], default(eligibility="RETIRED")))

    def test_should_keep_current_policy_assertion(self):
        locations = [site("ploc_a"), site("ploc_b", subdivision="DE-BE")]
        self.assertEqual((None, "POLICY_CURRENT"),
                         decide("DEALER", locations, default(inventory=policy_evidence("COUNTRY"))))

    def test_should_keep_legacy_assertion_while_policy_asserts_the_site(self):
        self.assertEqual((None, "POLICY_CURRENT"), decide("DEALER", [site("ploc_a")], default(inventory=LEGACY)))

    def test_should_coarsen_site_assertion_once_operator_has_another_stock_site(self):
        locations = [site("ploc_a"), site("ploc_b", subdivision="DE-BE")]
        for inventory in (LEGACY, policy_evidence("SITE"), policy_evidence("SUBDIVISION")):
            self.assertEqual(("SET", "SHARED_COUNTRY"), decide("DEALER", locations, default(inventory=inventory)))

    def test_should_refine_region_assertion_once_one_stock_site_remains(self):
        self.assertEqual(("SET", "SINGLE_STOCK_SITE"),
                         decide("DEALER", [site("ploc_a")], default(inventory=policy_evidence("COUNTRY"))))

    def test_should_clear_policy_assertion_once_stock_sites_span_countries(self):
        locations = [site("ploc_a"), site("ploc_b", country="FR", subdivision="FR-IDF")]
        self.assertEqual(("CLEAR", "POLICY_NO_LONGER_APPLIES"),
                         decide("DEALER", locations, default(inventory=policy_evidence("SITE"))))

    def test_should_clear_policy_assertion_for_non_dealer(self):
        self.assertEqual(("CLEAR", "POLICY_NO_LONGER_APPLIES"),
                         decide("MARKETPLACE", [site("ploc_a")], default(inventory=LEGACY)))

    def test_should_leave_policy_assertion_on_retired_reference(self):
        self.assertEqual((None, "POLICY_ON_RETIRED_REFERENCE"),
                         decide("DEALER", [], default(inventory=LEGACY, eligibility="RETIRED")))

    def test_should_not_assert_inventory_for_correspondence_only_locations(self):
        self.assertEqual((None, "CORRESPONDENCE_ONLY_LOCATIONS"),
                         decide("DEALER", [site("ploc_a", MAIL)], default()))

    def test_should_clear_policy_on_correspondence_only_location(self):
        self.assertEqual(("CLEAR", "POLICY_NO_LONGER_APPLIES"),
                         decide("DEALER", [site("ploc_a", MAIL)], default(inventory=LEGACY)))

    def test_should_move_default_from_correspondence_site_to_stock_site(self):
        locations = [site("ploc_a", MAIL), site("ploc_b")]
        self.assertEqual(("MOVE", "SINGLE_STOCK_SITE"), decide("DEALER", locations, default()))
        self.assertEqual(("MOVE", "SINGLE_STOCK_SITE"), decide("DEALER", locations, default(inventory=LEGACY)))

    def test_should_not_move_a_partner_default(self):
        locations = [site("ploc_a", MAIL), site("ploc_b")]
        self.assertEqual((None, "PARTNER_DEFAULT_ON_CORRESPONDENCE"),
                         decide("DEALER", locations, default(), partner=True))

    def test_should_move_a_non_partner_default_to_the_only_business_premises(self):
        locations = [site("ploc_a", ("REGISTERED_ADDRESS",)), site("ploc_b")]
        for inventory in (None, policy_evidence("SUBDIVISION")):
            with self.subTest(inventory=inventory):
                self.assertEqual(("MOVE", "PREFER_BUSINESS_PREMISES"),
                                 decide("DEALER", locations, default(inventory=inventory),
                                        may_move_to_premises=True))
        self.assertEqual("SET", decide("DEALER", locations, default())[0])

    def test_should_keep_a_default_when_business_premises_are_not_one_other_site(self):
        registered = site("ploc_a", ("REGISTERED_ADDRESS",))
        for locations, partner in [
            ([registered, site("ploc_b")], True),
            ([registered, site("ploc_b"), site("ploc_c")], False),
            ([registered, site("ploc_b", ("WAREHOUSE",))], False),
            ([site("ploc_a"), site("ploc_b", ("WAREHOUSE",))], False),
        ]:
            with self.subTest(locations=[l["id"] for l in locations], partner=partner):
                self.assertEqual("SET", decide("DEALER", locations, default(), partner=partner,
                                               may_move_to_premises=True)[0])

    def test_should_never_change_explicit_evidence(self):
        for locations in ([site("ploc_a")], [site("ploc_a"), site("ploc_b", country="FR")], [],
                          [site("ploc_a", MAIL), site("ploc_b")]):
            self.assertEqual((None, "EXPLICIT_EVIDENCE"),
                             decide("DEALER", locations, default(inventory=EXPLICIT)))


class PremisesMoveTest(unittest.TestCase):
    """Inspecting a source whose default selects a registered address beside one premises."""

    SOURCE = {"listingSourceId": "ls_a", "listingSourceType": "DEALER", "operator": {"partyId": "pty_a"}}
    LOCATIONS = [site("ploc_a", ("REGISTERED_ADDRESS",)), site("ploc_b")]

    def plan(self, premises_precision, movable=frozenset({"pty_a"})):
        candidate = {"index": 0, "acceptable": True, "geography": {"country": "DE"}}
        if premises_precision:
            candidate["position"] = {"precision": premises_precision}
        responses = {
            "/v1/admin/listing-sources/ls_a/location-default": default(),
            "/v1/admin/parties/pty_a/locations/ploc_b/resolution": {"resolution": {
                "status": "ACCEPTED", "candidates": [candidate], "selectedCandidateIndex": 0}},
        }

        class Api:
            def request(self, method, path, body=None):
                return responses[path]
        return inspect(Api(), self.SOURCE, lambda _: self.LOCATIONS, movable)

    def test_should_move_onto_premises_that_have_a_map_point(self):
        plan = self.plan("PREMISES")
        self.assertEqual(("MOVE", "ploc_b"), (plan["action"], plan["partyLocationId"]))

    def test_should_keep_the_default_when_the_premises_have_no_point_or_the_operator_is_not_movable(self):
        for precision, movable in [(None, frozenset({"pty_a"})), ("STREET", frozenset({"pty_a"})),
                                   ("PREMISES", frozenset())]:
            with self.subTest(precision=precision, movable=movable):
                self.assertEqual("SET", self.plan(precision, movable)["action"])

    def test_should_allow_the_move_only_for_operators_with_one_source(self):
        sources = [{"operator": {"partyId": p}} for p in ("pty_a", "pty_b", "pty_b")]
        self.assertEqual(frozenset({"pty_a"}), sole_source_parties(sources))


class DefaultSiteTest(unittest.TestCase):
    def test_should_prefer_business_premises_that_can_hold_stock(self):
        locations = [site("ploc_a", MAIL), site("ploc_b", ("WAREHOUSE",)),
                     site("ploc_c", ("BUSINESS_PREMISES", "CORRESPONDENCE"))]
        self.assertEqual("ploc_c", default_site(locations)["id"])

    def test_should_fall_back_to_first_stock_site_then_none(self):
        self.assertEqual("ploc_b", default_site([site("ploc_a", MAIL), site("ploc_b", ("WAREHOUSE",))])["id"])
        self.assertIsNone(default_site([site("ploc_a", MAIL)]))


class SameInventoryTest(unittest.TestCase):
    def test_should_treat_legacy_site_assertion_as_current_site_policy(self):
        self.assertTrue(same_inventory(LEGACY, policy_evidence("SITE")))
        self.assertFalse(same_inventory(LEGACY, policy_evidence("COUNTRY")))
        self.assertFalse(same_inventory(None, policy_evidence("SITE")))
        self.assertTrue(same_inventory(None, None))
        self.assertTrue(same_inventory({"reference": "x", "scope": "ADVERTISED_INVENTORY"},
                                       {"reference": "x", "scope": "ADVERTISED_INVENTORY", "granularity": "SITE"}))


class FakeApi:
    def __init__(self, stored, location="ploc_a"):
        self.stored, self.location, self.requests = stored, location, []

    def request(self, method, path, body=None):
        self.requests.append((method, path, body))
        if method in ("PATCH", "PUT"):
            return None
        return {"revision": 3, "eligibility": "ACTIVE",
                "assignment": {"partyLocationId": self.location} | (
                    {"advertisedInventory": self.stored} if self.stored else {})}


class ApplyTest(unittest.TestCase):
    def test_should_patch_only_inventory_with_expected_revision(self):
        api = FakeApi(policy_evidence("SUBDIVISION"))
        apply(api, {"listingSourceId": "ls_a", "action": "SET", "revision": 2, "granularity": "SUBDIVISION"})
        self.assertEqual(("PATCH", "/v1/admin/listing-sources/ls_a/location-default",
                          {"expectedRevision": 2, "advertisedInventory": policy_evidence("SUBDIVISION")}),
                         api.requests[0])
        self.assertEqual(POLICY_REFERENCE, api.requests[0][2]["advertisedInventory"]["reference"])

    def test_should_remove_policy_with_null(self):
        api = FakeApi(None)
        apply(api, {"listingSourceId": "ls_a", "action": "CLEAR", "revision": 4, "granularity": None})
        self.assertIsNone(api.requests[0][2]["advertisedInventory"])

    def test_should_move_default_keeping_business_evidence(self):
        business = {"reference": "https://dealer.example/imprint", "scope": "ASSOCIATED_BUSINESS"}
        api = FakeApi(policy_evidence("SITE"), location="ploc_b")
        apply(api, {"listingSourceId": "ls_a", "action": "MOVE", "revision": 5, "granularity": "SITE",
                    "partyLocationId": "ploc_b", "businessAssociation": business})
        self.assertEqual(("PUT", "/v1/admin/listing-sources/ls_a/location-default",
                          {"expectedRevision": 5, "partyLocationId": "ploc_b", "businessAssociation": business,
                           "advertisedInventory": policy_evidence("SITE")}), api.requests[0])

    def test_should_fail_when_moved_default_readback_differs(self):
        with self.assertRaisesRegex(ValueError, "readback"):
            apply(FakeApi(policy_evidence("SITE"), location="ploc_a"),
                  {"listingSourceId": "ls_a", "action": "MOVE", "revision": 5, "granularity": "SITE",
                   "partyLocationId": "ploc_b", "businessAssociation": None})

    def test_should_fail_when_readback_differs(self):
        with self.assertRaisesRegex(ValueError, "readback"):
            apply(FakeApi(None), {"listingSourceId": "ls_a", "action": "SET", "revision": 2, "granularity": "SITE"})


class FlakyApi:
    def __init__(self, failures, code=503):
        self.failures, self.code, self.calls = failures, code, 0

    def request(self, method, path, body=None):
        self.calls += 1
        if self.calls <= self.failures:
            raise RuntimeError(f"Aura API returned HTTP {self.code}; reconcile before retrying writes")
        return {"ok": True}


@patch("inventory.time.sleep")
class ReadTest(unittest.TestCase):
    def test_should_retry_temporary_unavailability(self, _sleep):
        api = FlakyApi(2)
        self.assertEqual({"ok": True}, read(api, "/v1/x"))
        self.assertEqual(3, api.calls)

    def test_should_give_up_after_bounded_attempts(self, _sleep):
        with self.assertRaisesRegex(RuntimeError, "503"):
            read(FlakyApi(9), "/v1/x")

    def test_should_not_retry_other_errors(self, _sleep):
        api = FlakyApi(1, code=403)
        with self.assertRaisesRegex(RuntimeError, "403"):
            read(api, "/v1/x")
        self.assertEqual(1, api.calls)


if __name__ == "__main__":
    unittest.main()
