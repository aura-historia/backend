"""Exercise shared-operator onboarding with a stateful local API fixture; no network."""

import copy
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

from api import read_ledger
from inventory import LEGACY_REFERENCE, expected_inventory, policy_evidence
from onboard import onboard
import verify


LEGACY = {"reference": LEGACY_REFERENCE, "scope": "ADVERTISED_INVENTORY", "granularity": "SITE"}


def observation(domain, status):
    url = "https://" + domain + "/"
    def fact(value):
        return {"value": value, "confidence": .99, "evidence": [url]}
    location = {"label": "Office", "roles": ["REGISTERED_ADDRESS"],
                "geography": {"referenceRelease": "iso-codes-4.20.1", "country": "DE",
                              "addressText": "Berlin, Deutschland"},
                "evidence": {"reference": url, "scope": "REGISTERED_ADDRESS"}}
    return {"schemaVersion": 1, "run": "fixture", "domain": domain, "url": url,
            "observedAt": "2026-11-02T00:00:00Z", "status": status, "evidence": [url],
            "facts": {"name": fact(domain), "operatorName": fact("Shared dealer"),
                      "email": fact("dealer@example.org"), "phone": fact("+49301234"),
                      "platformTechnology": fact("SHOPWARE"), "locations": fact([location])},
            "qualification": {"confidence": .98}, "ingestion": {"methods": []}, "backend": {}}


class StatefulApi:
    def __init__(self, owner):
        self.requests = []
        self.fail_after_source = False
        self.parties = {"pty_owner": {"partyId": "pty_owner", "name": "Shared dealer",
                                      "contact": {"email": "dealer@example.org", "phone": "+49301234"}}}
        self.locations = {"ploc_owner": {"id": "ploc_owner", "partyId": "pty_owner",
                                        "lifecycle": "ACTIVE", **copy.deepcopy(owner["facts"]["locations"]["value"][0])}}
        self.sources = {"ls_owner": self.source(owner["url"], owner["domain"], "pty_owner", "SHOPWARE")}
        self.defaults = {"/v1/admin/listing-sources/ls_owner/location-default": {
            "revision": 3, "eligibility": "ACTIVE", "assignment": {
                "partyLocationId": "ploc_owner", "advertisedInventory": LEGACY}}}

    @staticmethod
    def source(url, name, party, platform, listing_source_type="DEALER"):
        return {"url": url, "name": name, "operator": {"partyId": party},
                "listingSourceType": listing_source_type, "platformTechnology": platform,
                "ingestionMethods": []}

    def request(self, method, path, body=None):
        self.requests.append((method, path, copy.deepcopy(body)))
        route = urlsplit(path).path
        if method == "GET" and route == "/v1/admin/parties":
            query = parse_qs(urlsplit(path).query)
            field = next(k for k in query if k != "size")
            items = [p for p in self.parties.values() if query[field][0] in
                     (p["name"] if field == "name" else p["contact"].get(field, ""))]
            return {"items": copy.deepcopy(items)}
        if method == "POST" and route == "/v1/admin/listing-sources":
            operator = body["operator"]
            if operator["type"] == "EXISTING":
                party = operator["partyId"]
                assert party in self.parties
            else:
                party = "pty_new"
                self.parties[party] = {"partyId": party, "name": operator["name"],
                                       "contact": {k: operator[k] for k in ("email", "phone") if k in operator}}
            self.sources["ls_second"] = self.source(body["url"], body["name"], party,
                                                     body.get("platformTechnology"), body["listingSourceType"])
            assert body["ingestionConfiguration"] == []
            assert body["listingSourceType"] in ("DEALER", "AUCTION_HOUSE")
            if self.fail_after_source:
                raise RuntimeError("Fixture lost response after source creation")
            return {"listingSourceId": "ls_second", "partyId": party}
        if method == "POST" and route.startswith("/v1/parties/") and route.endswith("/locations"):
            location_id = "ploc_" + str(len(self.locations))
            self.locations[location_id] = {"id": location_id, "partyId": route.split("/")[3],
                                           "lifecycle": "ACTIVE", **copy.deepcopy(body)}
            return {"id": location_id}
        if route.endswith("/location-default"):
            if method == "PATCH":
                stored = self.defaults[route]
                stored["assignment"]["advertisedInventory"] = body["advertisedInventory"]
                stored["revision"] += 1
            if method == "PUT":
                assignment = {key: body[key] for key in
                              ("partyLocationId", "businessAssociation", "advertisedInventory") if key in body}
                self.defaults[route] = {"revision": 2, "eligibility": "ACTIVE", "assignment": assignment}
            return copy.deepcopy(self.defaults.get(route, {"revision": 1, "assignment": None}))
        if method == "GET" and route.endswith("/shipping-default"):
            return {"revision": 1, "shippingProfileId": None}
        if method == "GET" and route.startswith("/v1/parties/") and route.endswith("/locations"):
            party = route.split("/")[3]
            return {"items": [copy.deepcopy(l) for l in self.locations.values() if l["partyId"] == party]}
        if method == "GET" and "/locations/" in route:
            return copy.deepcopy(self.locations[route.rsplit("/", 1)[1]])
        if method == "GET" and route.startswith("/v1/admin/parties/"):
            return copy.deepcopy(self.parties[route.rsplit("/", 1)[1]])
        if method == "GET" and route.startswith("/v1/admin/listing-sources/"):
            return copy.deepcopy(self.sources[route.rsplit("/", 1)[1]])
        raise AssertionError("Unexpected API request: " + method + " " + path)

    def writes(self):
        return [r for r in self.requests if r[0] != "GET"]

    def collection(self, path):
        if path == "/v1/admin/parties":
            return copy.deepcopy(list(self.parties.values()))
        if path == "/v1/admin/listing-sources":
            return [copy.deepcopy(source) | {"listingSourceId": source_id,
                    "presentation": {"url": source["url"], "image": source.get("image")}}
                    for source_id, source in self.sources.items()]
        raise AssertionError("Unexpected snapshot: " + path)


class OperatorReuseTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.ledger = Path(self.temporary.name) / "dealers.jsonl"
        self.owner = observation("first.example.org", "ADDED")
        self.owner.update(verifiedAt="2026-11-02T00:00:00Z",
                          backend={"partyId": "pty_owner", "listingSourceId": "ls_owner",
                                   "partyLocationIds": ["ploc_owner"]})
        self.row = observation("second.example.org", "REVIEWED")
        self.row["existingOperator"] = {"ownerDomain": self.owner["domain"], "partyId": "pty_owner",
                                        "partyLocationIds": ["ploc_owner"], "confidence": .99,
                                        "evidence": [self.owner["url"], self.row["url"]]}
        self.save()
        self.api = StatefulApi(self.owner)

    def save(self):
        self.ledger.write_text("".join(json.dumps(r) + "\n" for r in [self.owner, self.row]))

    def run_onboard(self, dry=False, row=None):
        with redirect_stdout(io.StringIO()):
            onboard(self.api, self.ledger, row or self.row,
                    self.api.collection("/v1/admin/listing-sources"), dry)

    def test_should_create_second_source_without_duplicate_party_or_location(self):
        self.run_onboard()
        state = read_ledger(self.ledger)
        child = state[self.row["domain"]]
        self.assertEqual("ADDED", child["status"])
        self.assertEqual("pty_owner", child["backend"]["partyId"])
        self.assertEqual(["ploc_owner"], child["backend"]["partyLocationIds"])
        self.assertEqual((1, 2, 1), (len(self.api.parties), len(self.api.sources), len(self.api.locations)))
        self.assertEqual(self.owner, state[self.owner["domain"]])
        self.assertEqual(["POST", "PUT"], [r[0] for r in self.api.writes()])
        self.assertEqual({"type": "EXISTING", "partyId": "pty_owner"},
                         self.api.writes()[0][2]["operator"])
        self.assertEqual(policy_evidence("SITE"), self.api.writes()[1][2]["advertisedInventory"])

    def test_should_assert_country_inventory_when_operator_sites_share_only_the_country(self):
        self.api.locations["ploc_other"] = self.api.locations["ploc_owner"] | {"id": "ploc_other"}
        self.run_onboard()
        self.assertEqual(policy_evidence("COUNTRY"), self.api.writes()[1][2]["advertisedInventory"])

    def test_should_not_infer_inventory_when_operator_sites_span_countries(self):
        other = copy.deepcopy(self.api.locations["ploc_owner"]) | {"id": "ploc_other"}
        other["geography"]["country"] = "AT"
        self.api.locations["ploc_other"] = other
        self.run_onboard()
        self.assertNotIn("advertisedInventory", self.api.writes()[1][2])

    def test_should_coarsen_sibling_inventory_when_onboarding_adds_a_location(self):
        showroom = copy.deepcopy(self.row["facts"]["locations"]["value"][0]) | {
            "label": "Showroom", "roles": ["BUSINESS_PREMISES"]}
        self.row["facts"]["locations"]["value"].append(showroom)
        self.save()
        self.run_onboard()
        second = self.api.defaults["/v1/admin/listing-sources/ls_second/location-default"]["assignment"]
        owner = self.api.defaults["/v1/admin/listing-sources/ls_owner/location-default"]["assignment"]
        self.assertEqual("ploc_1", second["partyLocationId"])
        self.assertEqual(policy_evidence("COUNTRY"), second["advertisedInventory"])
        self.assertEqual(policy_evidence("COUNTRY"), owner["advertisedInventory"])
        self.assertEqual("ploc_owner", owner["partyLocationId"])

    def test_should_select_a_stock_site_instead_of_a_correspondence_address(self):
        self.row.pop("existingOperator")
        for key, value in [("operatorName", "Another dealer"), ("email", "other@example.org"),
                           ("phone", "+49305678")]:
            self.row["facts"][key]["value"] = value
        mailbox = copy.deepcopy(self.row["facts"]["locations"]["value"][0]) | {
            "label": "Mailbox", "roles": ["CORRESPONDENCE"]}
        self.row["facts"]["locations"]["value"].insert(0, mailbox)
        self.save()
        self.run_onboard()
        assignment = self.api.defaults["/v1/admin/listing-sources/ls_second/location-default"]["assignment"]
        self.assertEqual("ploc_2", assignment["partyLocationId"])
        self.assertEqual(policy_evidence("SITE"), assignment["advertisedInventory"])

    def as_new_operator(self):
        self.row.pop("existingOperator")
        for key, value in [("operatorName", "Another dealer"), ("email", "other@example.org"),
                           ("phone", "+49305678")]:
            self.row["facts"][key]["value"] = value

    def test_should_record_the_operator_on_a_source_created_in_this_run(self):
        self.as_new_operator()
        self.save()
        created = []
        with redirect_stdout(io.StringIO()):
            onboard(self.api, self.ledger, self.row, created, False)
        self.assertEqual([{"listingSourceId": "ls_second", "url": self.row["url"],
                           "listingSourceType": "DEALER", "operator": {"partyId": "pty_new"}}], created)

    def test_should_reconcile_siblings_again_when_locations_were_created_by_an_earlier_run(self):
        self.api.locations["ploc_other"] = self.api.locations["ploc_owner"] | {"id": "ploc_other"}
        self.run_onboard()
        owner = self.api.defaults["/v1/admin/listing-sources/ls_owner/location-default"]["assignment"]
        self.assertEqual(policy_evidence("COUNTRY"), owner["advertisedInventory"])
        self.assertEqual(["POST", "PUT", "PATCH"], [r[0] for r in self.api.writes()])

    def test_should_keep_the_first_reviewed_site_as_default_for_first_party_inventory_evidence(self):
        self.as_new_operator()
        warehouse = copy.deepcopy(self.row["facts"]["locations"]["value"][0]) | {
            "label": "Warehouse", "roles": ["WAREHOUSE"]}
        premises = copy.deepcopy(warehouse) | {"label": "Shop", "roles": ["BUSINESS_PREMISES"]}
        self.row["facts"]["locations"]["value"] = [warehouse, premises]
        self.row["inventoryEvidence"] = "https://second.example.org/visit-our-showroom"
        self.save()
        self.run_onboard()
        assignment = self.api.defaults["/v1/admin/listing-sources/ls_second/location-default"]["assignment"]
        self.assertEqual("ploc_1", assignment["partyLocationId"])
        self.assertEqual(self.row["inventoryEvidence"], assignment["advertisedInventory"]["reference"])

    def test_should_expect_no_inventory_on_a_selected_site_that_cannot_hold_stock(self):
        self.api.locations["ploc_mail"] = self.api.locations["ploc_owner"] | {
            "id": "ploc_mail", "roles": ["CORRESPONDENCE"]}
        ids = {"partyId": "pty_owner"}
        self.assertIsNone(expected_inventory(self.api, self.row, ids, "ploc_mail"))
        self.assertEqual(policy_evidence("SITE"), expected_inventory(self.api, self.row, ids, "ploc_owner"))
        self.row["inventoryEvidence"] = "https://second.example.org/visit-our-showroom"
        self.assertIsNone(expected_inventory(self.api, self.row, ids, "ploc_mail"))

    def test_should_keep_explicit_inventory_evidence(self):
        self.row["inventoryEvidence"] = "https://second.example.org/visit-our-showroom"
        self.save()
        self.run_onboard()
        self.assertEqual({"reference": self.row["inventoryEvidence"], "scope": "ADVERTISED_INVENTORY",
                          "granularity": "SITE"}, self.api.writes()[1][2]["advertisedInventory"])

    def test_should_leave_api_and_ledger_unchanged_during_dry_run(self):
        before = self.ledger.read_bytes()
        self.run_onboard(dry=True)
        self.assertEqual([], self.api.writes())
        self.assertEqual(before, self.ledger.read_bytes())

    def test_should_count_unique_resources_after_full_shared_operator_verification(self):
        self.run_onboard()
        output = self.ledger.parent / "verification.json"
        args = ["verify.py", "--run", "fixture", "--ledger", str(self.ledger),
                "--output", str(output), "--paid-data-spend-usd", "0"]
        with patch.object(verify, "AuraApi", return_value=self.api), patch("sys.argv", args):
            with redirect_stdout(io.StringIO()):
                verify.main()
        result = json.loads(output.read_text())
        self.assertEqual("FULL", result["scope"])
        self.assertEqual(1, result["counts"]["parties"])
        self.assertEqual(2, result["counts"]["listingSources"])
        self.assertEqual(1, result["counts"]["locations"])
        self.assertEqual(2, result["counts"]["emptyIngestionMethods"])

    def test_should_stop_when_declared_owner_is_outside_its_ledger(self):
        self.row["existingOperator"]["ownerDomain"] = "unmanaged.example.org"
        with self.assertRaisesRegex(ValueError, "managed owner"):
            self.run_onboard()
        self.assertEqual([], self.api.writes())

    def test_should_stop_when_live_party_contact_changed(self):
        self.api.parties["pty_owner"]["contact"]["email"] = "changed@example.org"
        with self.assertRaisesRegex(ValueError, "Party contact differs"):
            self.run_onboard()
        self.assertEqual([], self.api.writes())

    def test_should_stop_when_location_has_another_live_owner(self):
        self.api.locations["ploc_owner"]["partyId"] = "pty_other"
        with self.assertRaisesRegex(ValueError, "Location owner"):
            self.run_onboard()
        self.assertEqual([], self.api.writes())

    def test_should_journal_uncertain_post_and_refuse_automatic_retry(self):
        self.api.fail_after_source = True
        with self.assertRaises(RuntimeError):
            self.run_onboard()
        current = read_ledger(self.ledger)[self.row["domain"]]
        self.assertEqual("POST", current["pendingOperation"]["method"])
        writes = len(self.api.writes())
        with self.assertRaisesRegex(ValueError, "Uncertain previous operation"):
            self.run_onboard(row=current)
        self.assertEqual(writes, len(self.api.writes()))
        self.assertEqual((1, 2, 1), (len(self.api.parties), len(self.api.sources), len(self.api.locations)))

    def test_should_preserve_new_operator_creation_for_new_dealer(self):
        self.row.pop("existingOperator")
        for key, value in [("operatorName", "Another dealer"), ("email", "other@example.org"),
                           ("phone", "+49305678"), ("locations", [])]:
            self.row["facts"][key]["value"] = value
        self.save()
        self.run_onboard()
        self.assertEqual("NEW", self.api.writes()[0][2]["operator"]["type"])
        self.assertEqual(2, len(self.api.parties))


class AuctionHouseOnboardingTest(unittest.TestCase):
    """An auction house row onboards an AUCTION_HOUSE source; the dealer inventory policy is not its."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        directory = Path(self.temporary.name)
        self.dealers = directory / "dealers.jsonl"
        self.ledger = directory / "auction-houses.jsonl"
        self.owner = observation("first.example.org", "ADDED")
        self.owner.update(verifiedAt="2026-11-02T00:00:00Z",
                          backend={"partyId": "pty_owner", "listingSourceId": "ls_owner",
                                   "partyLocationIds": ["ploc_owner"]})
        self.dealers.write_text(json.dumps(self.owner) + "\n")
        self.row = observation("auktion.example.org", "REVIEWED") | {"listingSourceType": "AUCTION_HOUSE"}
        for key, value in [("operatorName", "Auction house"), ("email", "auction@example.org"),
                           ("phone", "+49309999")]:
            self.row["facts"][key]["value"] = value
        self.row["facts"]["locations"]["value"][0] |= {"label": "Saleroom", "roles": ["BUSINESS_PREMISES"]}
        self.save()
        self.api = StatefulApi(self.owner)

    def save(self):
        self.ledger.write_text(json.dumps(self.row) + "\n")

    def run_onboard(self, listing_source_type="AUCTION_HOUSE"):
        with redirect_stdout(io.StringIO()):
            onboard(self.api, self.ledger, self.row, self.api.collection("/v1/admin/listing-sources"),
                    False, listing_source_type)

    def default(self):
        return self.api.defaults["/v1/admin/listing-sources/ls_second/location-default"]["assignment"]

    def reuse_owner(self, location_ids):
        self.row["existingOperator"] = {"ownerDomain": self.owner["domain"], "partyId": "pty_owner",
                                        "ownerLedger": str(self.dealers), "partyLocationIds": location_ids,
                                        "confidence": .99, "evidence": [self.owner["url"], self.row["url"]]}
        for key, value in [("operatorName", "Shared dealer"), ("email", "dealer@example.org"),
                           ("phone", "+49301234")]:
            self.row["facts"][key]["value"] = value
        self.row["facts"]["locations"] = copy.deepcopy(self.owner["facts"]["locations"])
        self.save()

    def test_should_create_an_auction_house_without_policy_inventory(self):
        self.run_onboard()
        self.assertEqual("AUCTION_HOUSE", self.api.writes()[0][2]["listingSourceType"])
        self.assertEqual("ADDED", read_ledger(self.ledger)[self.row["domain"]]["status"])
        self.assertNotIn("advertisedInventory", self.default())
        self.assertEqual("ploc_1", self.default()["partyLocationId"])

    def test_should_assert_inventory_only_from_first_party_evidence(self):
        self.row["inventoryEvidence"] = "https://auktion.example.org/viewing"
        self.save()
        self.run_onboard()
        self.assertEqual({"reference": self.row["inventoryEvidence"], "scope": "ADVERTISED_INVENTORY",
                          "granularity": "SITE"}, self.default()["advertisedInventory"])

    def test_should_refuse_a_row_of_another_type(self):
        with self.assertRaisesRegex(ValueError, "not of type DEALER"):
            self.run_onboard("DEALER")
        self.row.pop("listingSourceType")
        with self.assertRaisesRegex(ValueError, "not of type AUCTION_HOUSE"):
            self.run_onboard()
        self.assertEqual([], self.api.writes())

    def test_should_reuse_an_operator_of_another_ledger_with_its_existing_locations(self):
        self.reuse_owner(["ploc_owner"])
        self.run_onboard()
        self.assertEqual({"type": "EXISTING", "partyId": "pty_owner"}, self.api.writes()[0][2]["operator"])
        self.assertEqual((1, 2, 1), (len(self.api.parties), len(self.api.sources), len(self.api.locations)))
        self.assertEqual("ploc_owner", self.default()["partyLocationId"])
        self.assertNotIn("advertisedInventory", self.default())
        owner = self.api.defaults["/v1/admin/listing-sources/ls_owner/location-default"]["assignment"]
        self.assertEqual(LEGACY, owner["advertisedInventory"])

    def test_should_not_add_sites_to_an_operator_of_another_ledger(self):
        self.reuse_owner([])
        with self.assertRaisesRegex(ValueError, "only reuse its existing locations"):
            self.run_onboard()
        self.assertEqual([], self.api.writes())

    def test_should_verify_the_auction_house_ledger_by_type(self):
        self.run_onboard()
        output = self.ledger.parent / "verification.json"
        args = ["verify.py", "--run", "fixture", "--listing-source-type", "AUCTION_HOUSE",
                "--ledger", str(self.ledger), "--output", str(output), "--paid-data-spend-usd", "0"]
        with patch.object(verify, "AuraApi", return_value=self.api), patch("sys.argv", args):
            with redirect_stdout(io.StringIO()):
                verify.main()
        result = json.loads(output.read_text())
        self.assertEqual("AUCTION_HOUSE", result["listingSourceType"])
        self.assertEqual(1, result["counts"]["listingSources"])
        self.api.sources["ls_second"]["listingSourceType"] = "DEALER"
        with patch.object(verify, "AuraApi", return_value=self.api), patch("sys.argv", args):
            with self.assertRaisesRegex(ValueError, "type differs"):
                verify.main()
        args[args.index("AUCTION_HOUSE")] = "DEALER"
        with patch.object(verify, "AuraApi", return_value=self.api), patch("sys.argv", args):
            with self.assertRaisesRegex(ValueError, "all be of type DEALER"):
                verify.main()


class PremisesDefaultTest(unittest.TestCase):
    """verify accepts a default the inventory policy moved onto the operator's only premises."""

    ROW = {"facts": {"locations": {"value": [{"roles": ["REGISTERED_ADDRESS"]}]}}}
    IDS = {"partyLocationIds": ["ploc_reviewed"]}

    def check(self, selected, premises_id):
        current = {"eligibility": "ACTIVE", "assignment": {"partyLocationId": selected}}
        verify.check_location_default(current, self.ROW, self.IDS, None, premises_id)

    def test_should_accept_a_reviewed_site_or_the_policy_premises(self):
        self.check("ploc_reviewed", None)
        self.check("ploc_premises", "ploc_premises")

    def premises(self, selected, inventory=None):
        sites = [{"id": "ploc_reviewed", "lifecycle": "ACTIVE", "roles": ["REGISTERED_ADDRESS"]},
                 {"id": "ploc_premises", "lifecycle": "ACTIVE", "roles": ["BUSINESS_PREMISES"]},
                 {"id": "ploc_second", "lifecycle": "ACTIVE", "roles": ["BUSINESS_PREMISES", "CORRESPONDENCE"]},
                 {"id": "ploc_warehouse", "lifecycle": "ACTIVE", "roles": ["WAREHOUSE"]},
                 {"id": "ploc_retired", "lifecycle": "RETIRED", "roles": ["BUSINESS_PREMISES"]}]

        class Api:
            def request(self, method, path, body=None):
                return {"items": sites}
        assignment = {"partyLocationId": selected} | ({"advertisedInventory": inventory} if inventory else {})
        return verify.policy_premises(Api(), "pty_a", assignment)

    def test_should_accept_any_active_business_premises_with_policy_or_no_inventory(self):
        # A second premises, or a partnership, appearing after the move does not undo it.
        for selected, inventory in [("ploc_premises", None), ("ploc_second", None),
                                    ("ploc_premises", policy_evidence("SITE")), ("ploc_premises", LEGACY)]:
            with self.subTest(selected=selected, inventory=inventory):
                self.assertEqual(selected, self.premises(selected, inventory))

    def test_should_not_accept_sites_the_policy_never_moves_a_default_to(self):
        explicit = {"reference": "https://dealer.example/showroom", "scope": "ADVERTISED_INVENTORY"}
        for selected, inventory in [("ploc_warehouse", None), ("ploc_retired", None),
                                    ("ploc_unknown", None), ("ploc_premises", explicit)]:
            with self.subTest(selected=selected, inventory=inventory):
                self.assertIsNone(self.premises(selected, inventory))

    def test_should_reject_any_other_unreviewed_site(self):
        for premises_id in (None, "ploc_premises"):
            with self.subTest(premises_id=premises_id), self.assertRaisesRegex(ValueError, "default differs"):
                self.check("ploc_other", premises_id)


if __name__ == "__main__":
    unittest.main()
