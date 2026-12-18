# Auction house discovery

Continue with **“Run $discover-auction-houses to find further auction houses.”** The
[repository skill](../../.agents/skills/discover-auction-houses/SKILL.md) owns the workflow and
[auction API notes](../../.agents/skills/discover-auction-houses/references/api.md) explain what
differs from dealer onboarding. Discovery order is Germany → Central Europe → rest of Europe →
US → Canada; suitable incidental finds elsewhere are welcome.

Add independent auction houses that meet the scope and the
[auction house rules](../../docs/provider-eligibility.md#auction-house-discovery) of Provider
eligibility, which owns every criterion, with first-party evidence for every imported fact. Do
not contact auction houses, register as a bidder or create partnerships. **Leave ingestion
methods empty. Identify platform technology independently.** Unknown platform remains absent.

## Country indexes

Country runs use `countries/ISO2/`:

| Country | Notes | Domain index | Evidence ledger |
| --- | --- | --- | --- |
| Germany (DE) | [Notes](countries/DE/README.md) | [Index](countries/DE/index.tsv) | [Ledger](countries/DE/auction-houses.jsonl) |

Each country keeps its evidence and checkpoint history in `auction-houses.jsonl`, queued leads
in `frontier.jsonl`, a generated lookup in `index.tsv`, and live readback results in
`verification.json`. Consult country notes, search history where present, and dated frontier
observations before repeating research. None of these files contains API credentials.

Each country agent also maintains its country's estimated number of eligible auction houses
through the admin API, sharing the country's estimate and note with the dealer agent (see the
skill's market estimate section); the reasoning stays in the country notes.

## Ledger and resumption

The ledger format, fold rules, statuses and single-writer journal are the
[dealer discovery ledger's](../dealer-discovery/README.md#ledger-and-resumption), with one
addition: the first event of every domain sets `"listingSourceType": "AUCTION_HOUSE"`, which
later events inherit through the fold. The onboarding and verification commands refuse a ledger
record without it.

Auction house records add these ledger-only facts, each with `value`, `confidence` and
evidence like any other fact:

| Fact | Value |
| --- | --- |
| `salesActivity` | `{lastSale, nextSale}` dates with their sale pages; the activity evidence |
| `auctionFormats` | Subset of `LIVE`, `LIVE_ONLINE`, `TIMED_ONLINE` |
| `liveBiddingPlatforms` | Hosts of the platforms offering live bidding on the house's sales |

Exclusions use the reason codes of the skill. `DEALER_BUSINESS` domains also go to the frontier
with `targetSkill: discover-antique-dealers`; foreign houses with `status:
FOREIGN_LEAD_FOR_OWNER`, `targetCountry` and `targetOwnerLedger`, as in the dealer frontiers.

```sh
python3 .agents/skills/discover-antique-dealers/scripts/api.py audit data/auction-house-discovery/countries/DE/auction-houses.jsonl
python3 .agents/skills/discover-antique-dealers/scripts/api.py index data/auction-house-discovery/countries/DE/auction-houses.jsonl > data/auction-house-discovery/countries/DE/index.tsv
```

## Parallel country runs

The dealer index's [parallel country rules](../dealer-discovery/README.md#parallel-country-runs)
apply: one agent and one writer per country ledger, assignment by verified business home
country, and duplicate checks across every auction house ledger, every dealer ledger (including
nested hosted ledgers) and the live API before claiming a house. Pass `--listing-source-type
AUCTION_HOUSE`, `--ledger` and, for verification, `--output` explicitly; without them the
commands use Germany's files. Country checkpoints describe only that ledger. Country agents use
free tools.

A dealer ledger owns its dealers' Parties. An auction house run by the same legal operator
reuses that Party without adding sites to it (see the skill); everything else about another
ledger's dealer is queued for its owner, never changed.
