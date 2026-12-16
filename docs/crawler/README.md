# Crawler

The `crawler` crate discovers and extracts generic product evidence from enabled `WEB_CRAWL` ListingSources. It has its own Postgres state for crawl roots, URLs, schemas, retries, budgets, and review artifacts.

It is not a ProductListing writer: its business database role may only enqueue ingestion commands and can read or write no table. It reads its ListingSource scope from the admin API and submits immutable raw observations to the shared product-listing ingestion queue; the normalization worker is the sole authority that turns raw evidence into canonical ProductListings. The crawler does not query canonical ProductListing tables, create ProductListing events, or assign Parties, sellers, auctioneers, auctions, or lot facts. R17 crawler-local scheduling, review and raw-capture completion remain independent of the worker transport: an accepted submission is not proof of capture, and a capture is not proof of normalization.

## Flow

```mermaid
flowchart LR
    Source[Admin API: WEB_CRAWL ListingSources] --> Sync[Local crawler scope]
    Sync --> Spider[Spider]
    Spider --> Urls[Local URL state]
    Urls --> Scraper[Scraper]
    Scraper --> Raw[Immutable raw observation]
    Raw --> Queue[Ingestion FIFO job queue in PostgreSQL]
    Queue --> Capture[Ingestion consumer: transactional raw capture]
    Capture --> Outbox[Delivery outbox and dispatcher]
    Outbox --> Scope[Normalization job scope]
    Scope --> Normalizer[ProductListing normalization worker]
```

Each spider or scraper pass first refreshes the complete ListingSource scope from the admin API. A failed or partial refresh skips that pass; a scope is applied only whole. `crawl_enabled` admits work only; disabling a source retains its crawler history and configuration. A withdrawn ListingSource is out of scope like one without `WEB_CRAWL`, and raw capture discards, unsubmitted, the observations of a source that left the scope while its pages were in flight ([`raw_capture.rs`](../../src/crawler/src/service/raw_capture.rs)).

## ListingSource scope

A ListingSource is the crawler's only entity. It keeps its business identity from the authoritative source, and the crawler mirrors only its work scope: `WEB_CRAWL` enablement and the crawl root. Nobody configures crawl roots; each scope refresh derives them ([`crawl_root.rs`](../../src/crawler/src/crawl_root.rs)):

- The crawl root is the presentation URL the admin API gives the source, on `https`, without credentials, query or fragment. Its path is the start page; its host without one leading `www.` is the crawl host, the scope the spider stays on and the host that owns the source's URLs.
- A source whose presentation URL is missing or names no domain host on the default port, or whose crawl host another crawl-enabled source of the scope presents (a marketplace), gets no crawl root. It is neither crawled nor scraped, and the refresh warns `crawler.listing_source_crawl_skipped` once per source and reason. Crawling a shared host needs a path-scoped crawl root, which the crawler does not have.
- A refresh that gives a source another crawl root moves it: the crawl state of the old root (last crawls, failure and truncation counts, rate-limit hold, crawl outcome), its frontier and what its [URL shapes](scheduling-and-retries.md#unproductive-url-shapes) led to are cleared, so the next spider cycle crawls the new root in full. The source's URLs, URL pattern and scrape state stay; a URL left on the former host moves to the product page it redirects to on the new crawl host when it is next scraped, and nothing such a redirect shows withdraws its listing ([destination policy](networking.md#destination-policy)). A run of the old root that is still crawling records nothing over the move.
- A source that leaves the scope keeps its crawl root and history with `crawl_enabled = false`, and resumes from them when it returns with the same URL.
- A human, or in `agent` mode the author agent on the review it works, the [qualifier](#listingsource-qualification) or the crawler's [review cap](extraction-and-review.md#review-cap) (`AGENTS_UNRESOLVED` only), can label a source the crawler should not crawl: a site that offers no items for sale (`NOT_AN_ESHOP`), one that offers items for sale but not art or antiques (`NOT_AN_ANTIQUE_SHOP`), a shop whose product URLs no URL pattern tells apart (`URL_PATTERN_APPROACH_NOT_APPLICABLE`) or whose product pages no product schema extracts reliably (`PRODUCT_SCHEMA_APPROACH_NOT_APPLICABLE`), one whose robots.txt refuses the crawler (`ROBOTS_DISALLOWED`, a refused permission, not a technical block), one that is parked, for sale or closed (`SHOP_CLOSED`, never for one failed fetch), one kept out of reach by `BOT_PROTECTION`, `JAVASCRIPT_RENDERED` pages or a `LOGIN_REQUIRED`, one the review agents could not finish even in their final round (`AGENTS_UNRESOLVED`, which only they set), or one with an `OTHER` reason its note names. An approach label set on a review must name that review's artifact type. `APPROACH_NOT_APPLICABLE` is retired: labels that carry it stay valid and keep their source disabled, but no new label may use it. Labelling sets `crawl_enabled = false` and the refresh keeps a labelled source disabled however the scope admits it, so it costs no crawl, scrape, review-agent or LLM budget and never needs attention; it keeps its crawl root, URLs, schemas and reviews. A new label replaces the source's label, and every label set, replaced or cleared is appended to the source's append-only label history in the same transaction, so no label or note is ever lost. A human clears any label; clearing resets the source's crawl failure streak and [qualifies](#listingsource-qualification) the source, and the next refresh enables it again. A review agent's `BOT_PROTECTION`, `JAVASCRIPT_RENDERED`, `LOGIN_REQUIRED`, approach or `AGENTS_UNRESOLVED` label parks the source: it expires `CRAWLER_REVIEW_AGENT_PARK_MAX_AGE_DAYS` (default 30) after it was set, doubled for each earlier agent park since a human last labelled the source or cleared its label, at most 180 days, and the label stores that retry time when it is set. The agents then clear it as the author agent, which resets the crawl failure state as a human's clear does, and the source goes back to qualification; a qualification a human decided stands instead, so the next refresh enables the source. Human labels, `ROBOTS_DISALLOWED`, `NOT_AN_ESHOP`, `NOT_AN_ANTIQUE_SHOP`, `SHOP_CLOSED` and `OTHER` never expire. The label is crawler-local operator state, not a business attribute of the ListingSource; the console contract is in [operations](operations.md#review-service).

Two crawl-enabled sources never share a crawl host; the schema refuses it.

### Domain moves

A shop that moves to another domain redirects its pages there. The crawler detects the move and an operator applies it by changing the presentation URL; the source, its listings and their identity stay ([`domain_move`](../../src/crawler/src/domain_move/mod.rs)):

1. **Detection.** A product page that redirects to the same page on another host is evidence of a move to that host. The move becomes the source's candidate when the `REDIRECT_OFF_HOST_BURST` [scrape circuit](scheduling-and-retries.md#scraper-circuits) opens on a run of such pages in one batch, which also pauses the source's scraping, or when three distinct pages redirected to the same host within 14 days of the first, as when a moved shop's pages come due one at a time between other failures. Each new candidate warns `crawler.domain_move_detected` with both hosts, as does every circuit opening, and the review console shows the source as moved to another domain, with the new host and what to do. Only pages on the source's crawl host count; a URL left on a former host shows what became of that host. A source has one move: evidence or a circuit pointing at another host, or from the host the source is on since, replaces it, but a single page does not replace a candidate. A scraper batch whose pages the crawl host serves, with none redirecting to another host, clears the source's undecided move (`crawler.domain_move_cleared`), so a shop that only redirected for a while is not offered as moved.
2. **Operator.** The operator checks that the new site is the same shop and points the source's presentation URL at it, keeping the paths. A source whose new site is not the same shop is labelled or has its crawling switched off, as for any shop that is gone, which ends its attention.
3. **Application.** The refresh that moves the crawl root onto the host of a candidate move carries, in the same transaction, the source's stored URLs on the former host over to the same pages on the new root's origin, keeping their captured identity and record key, clearing their URL failures and redirect state, and forgetting their page hash, so each is captured again under its new URL. A page the crawler already stores on the new host keeps its row, and the former URL stays to settle by its redirect ([destination policy](networking.md#destination-policy)). The source's review pages and review samples move too, a sample forgetting the redirect the console recorded for it, so a page a review rejected stays rejected, and a pending URL pattern review's proposed and live patterns and labelled sample URLs name the new host; one whose proposed pattern cannot be carried over by the same rule is superseded. The source keeps its qualification, its paused scraping resumes, and a `FULL_URL_SEARCH` URL pattern or exclusion naming the former host names the new one, in the new root's `www.` or bare spelling (`crawler.domain_move_applied`). A moved pattern stands only when it takes each carried URL exactly when the former pattern took the stored URL it came from, in either `www.` spelling of the former host; one that does not, as when it names the former host in a spelling the move cannot rewrite or names the former scheme, is left as it was and the source is qualified again, as on any root move (`crawler.domain_move_pattern_unmovable`).

A root moved to any other host, or before a move became a candidate, is an ordinary root move: the URLs stay and move one by one by their redirects as they are scraped, and the source is qualified again. So is a move that also changes the paths.

## ListingSource qualification

The crawler crawls real art and antiques e-shops only: sites that offer art or antiques for sale online as a catalogue of individual items, each of which can be bought or enquired about, shown by a price, price on request, an estimate or an availability status. How an item is bought does not matter: a cart, an enquiry or a bid, since a listing's price is optional; nor who sells it: dealers, galleries, auction houses, and marketplaces and auction platforms of many sellers qualify alike. An auction's lots are crawled as listings with their estimates; the crawler's observations carry no Auction facts. The qualifier confirms the sign of sale on an item page or list it read. A source whose item pages lie on another host than its crawl root, such as an auction subdomain, and an auction house showing only past results between sales are `NEEDS_HUMAN`: the crawler crawls only the crawl root's host, and a sale's lots come online later. What counts as art and antiques is defined in the [scope of provider eligibility](../provider-eligibility.md#scope): contemporary art does not count, antique and vintage collectibles count as antiques, ordinary second-hand goods, new collectibles and reproductions do not. The crawler never dates a shop's stock, so the stricter share-made-before-about-1970 test of partner admission and discovery is not applied here. In `agent` mode Claude decides each ListingSource's qualification before the source's first crawl, through the [qualifier](operations.md#review-agent-runner), and the scope refresh enables a source only once it is qualified ([`listing_source_registration.rs`](../../src/crawler/src/service/listing_source_registration.rs)). Each refresh records which sources it admits with a crawl root; those without a qualification form the qualification queue.

- The qualifier reads the source's own pages through the crawler's network, with its user agent and obeying robots.txt, and decides in this order, stopping at the first step that fails: robots.txt allows the crawler, by its rules and a `Crawl-delay` of at most 60 seconds (`ROBOTS_DISALLOWED`), the shop is still there (`SHOP_CLOSED`), it offers items for sale (`NOT_AN_ESHOP`; a brochure site, a museum or collection, an artist's portfolio or exhibition pages without works for sale, or a record of sold items only does not), it sells art or antiques (`NOT_AN_ANTIQUE_SHOP`; a mixed shop qualifies when they are a significant part of what it sells, and contemporary art does not count and is named in the note). A source that fails a step is `DISQUALIFIED` with that step's label, which switches its crawling off. A real art and antiques e-shop is `QUALIFIED`, with a label only when the crawler cannot crawl it for one of the other reasons.
- It fails closed: a source the qualifier cannot decide, such as an unreachable site without proof that it closed, is `NEEDS_HUMAN` and is not crawled until it is decided. A `NEEDS_HUMAN` decision and a cleared qualification switch the source's crawling off in their own transaction, a backfill source's included, so no crawl or review of it starts before the next refresh; only the refresh enables a source. Since most such sites are unreachable for the moment only, the agents try a source again a day after their own `NEEDS_HUMAN`, with its note as evidence, for the first three since a human last decided or cleared its qualification, so an unreachable site builds the several days of failed attempts a `SHOP_CLOSED` needs. The fourth try is the agents' final round, on a stronger model; a `NEEDS_HUMAN` after it parks the source uncrawled on the park schedule of labels (30 days, doubling, at most 180), and no source waits for a human. Each decision stores its retry time. Every decision carries a note naming its evidence.
- A crawl root that moves to another presentation URL clears the source's qualification and its backfill pass, so the new site is qualified before it is crawled.
- A review agent clears no label but its own expired park (above). Qualifying a labelled source without a label keeps the label, and the source stays disabled until a human clears it or the park expires. A human decides or clears any source's qualification on the console; a human's qualification without a label clears the source's label, and clearing a qualification puts the source back in the queue, uncrawled until it is decided again, unless a human set its label.
- Every source the scope admitted when qualification was introduced joins a one-off backfill (a source then out of scope that returns later waits like a new one): it keeps being crawled while it waits for its first qualification, and that one decision may replace a label a human set before qualification existed; the decision ends the source's backfill. Outside the backfill the queue holds no source whose label a human set, and an agent's decision or review label that would replace a human's label is refused.
- Every decision and clear is appended to the source's append-only qualification history in its transaction.
- In the other authoring modes no agent qualifies sources and the refresh does not wait for a qualification; humans can still decide one. Switching to `manual` therefore lifts the gate.

## Source phases

The review console narrows every ListingSource through four phases on its way to live listings ([`source_phase.rs`](../../src/crawler/src/review/model/source_phase.rs)). Each phase answers one question, and a blocker belongs to the phase whose question it answers, however it was recorded: a label, a crawl failure kind and a scrape circuit kind of one cause are one blocker.

| Phase | Question | Blocking here |
|---|---|---|
| Antique shop | Do we want this shop? | Disqualified; the labels `NOT_AN_ESHOP`, `NOT_AN_ANTIQUE_SHOP` and `SHOP_CLOSED`; a `NEEDS_HUMAN` qualification; no qualification yet, in or out of the scope |
| Reachable | Do we get its pages? | The labels `BOT_PROTECTION`, `LOGIN_REQUIRED` and `ROBOTS_DISALLOWED`; a crawl failing on a bot challenge, an access denial, robots.txt, a connection, TLS, redirect or server error or too few pages; a scrape streak of refusals, connection failures or redirects off the host; no crawl root, crawling off, or crawling that starts at the next scope refresh |
| Extractable | Do we find and read its product pages? | The approach labels, `JAVASCRIPT_RENDERED`, `AGENTS_UNRESOLVED` and `OTHER`; crawls that find no product URL or, parked, too few product pages; no URL pattern that found product pages, or one in review; no product schema |
| Live | Are fresh listings coming in? | A domain move; scrape streaks of timeouts, server errors or rate limits; a crawl rate limit; identity conflicts, URLs blocked by review or held removals on at least half of the source's product URLs, or failed scrapes on at least half of the pages the scraper tried; no product page scraped within three days |

- A source counts at the first phase it fails, under its primary blocker: the first blocker that blocks it in the table's order, which runs within a phase from "nothing works" to "partly works". Every other blocker that holds for it stays visible as a secondary one. A source without a blocker is live.
- A label or a qualification always blocks. A crawl failure or a scrape circuit streak blocks only while no product page of the source was scraped within three days: a scraped page shows the shop answers, whatever the spider's last outcome says. A crawl's error kind is read only while its outcome is `FAILED` or `NEEDS_OPERATOR`. A rate limit is an answer, not a refusal, so it blocks only in Live, and a rate-limited source that still scrapes stays live.
- "Needs operator" is no cause: a crawl that waits for an operator counts under its failure kind's blocker, as parked.
- A source crawled before its first qualification, as the qualification backfill and the authoring modes without the gate do, passes the Antique shop phase.
- The share of the Extractable phase's sources that pass it measures the URL-pattern and product-schema approach; its blockers tell whether the pattern or the schema fails.

## Local state

Crawler-local Postgres is authoritative for crawler operations:

- crawl roots and the crawl and scrape state of each ListingSource;
- discovered URL class, disposition, scrape fingerprint, and retry metadata;
- cached product and removed-page schemas;
- LLM budget accounting; and
- review artifacts and their audit state.

A URL belongs to one ListingSource and lies on its crawl host. Exact URLs cannot move between sources.

Crawler IDs exposed by the review service use TypeIDs: reviews `cr`, review pages `crp`, review URLs `cru` and review events `cre`. Postgres stores their backing UUIDs. See [object IDs](../object-ids.md).

## Binaries

- `server` runs the scheduled crawler and review console. It reads its scope from the admin API and submits raw observations to the ingestion queue through a business database role that may only enqueue.
- `dev` runs the same crawler locally against demo ListingSources, writes raw observations to a file, and needs neither AWS nor the API.
- `dev-spider` and `dev-scraper` are focused development entry points for their respective passes.
- `fetch-fixture` saves source HTML for stable parser and schema snapshots; it is not a production ingestion path.
- `review-mcp` serves the review console's tools to one review agent of `agent` authoring mode as an MCP server over stdio; see [review MCP server](operations.md#review-mcp-server).
- `review-agent-runner` works the pending reviews with the author and reviewer agents of `agent` authoring mode, one headless Claude Code CLI process per review and role; see [review agent runner](operations.md#review-agent-runner).

`server` and `dev` share one composition root, [`crawler::runtime`](../../src/crawler/src/runtime.rs). Each binary supplies only its ListingSource source, raw-capture sink, cron settings, review-console settings and state directory, so new crawler dependencies are wired there rather than in a binary. They stay separate binaries so local fixtures and the tokenless review console never ship in `server`.

## Boundaries

- [ListingSource API contract](../swagger.yaml) defines business source identity, `WEB_CRAWL` configuration and the admin search the crawler reads its scope from.
- [ProductListing event flow](../events/flow.md#productlisting-write-flow) owns raw capture and normalization.
- [Workspace architecture](../arch.md) owns dependency and authority rules.
- [Networking](networking.md), [scheduling and retries](scheduling-and-retries.md), [extraction and review](extraction-and-review.md), and [operations](operations.md) define crawler-specific contracts.
