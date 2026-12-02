## Analysis: why the final round ends `AGENTS_UNRESOLVED`

I read the final-round trails of the **35** sources the ticket's query returns for 2026-11-25/26, all product-schema reviews except modernera.ch. The 30 in the ticket plus five parked on the evening of the 26th: antik-rendsburg, antiques-international, archivesdunord, em-military, lillys-art, selecteditems. The source was the prod `crawler_review_events` and the park notes, read-only. A note can name more than one cause, so the counts below add up to more than 35.

### Causes

| Cause | Primary | Any | What happens |
|---|---|---|---|
| **The author's reasons never reach the reviewer** | 6 | ~20 | `CANDIDATE_EDITED` carries no notes. The runner gives the reviewer the trail but never the author's report, although `reviewer.product-schema.md` already says to weigh "the author's summary". So when the author tries the fix, sees it refused and stages something else, the reviewer reads "the fix was never applied" and asks again word for word (eicklingen, kotte, lesaugustines, musikantiquariat, tafelblicke, selecteditems, raidezinc, oldprintshop, giacomini, burbri, …). |
| **The reviewer asks for a fix the console cannot take** | 17 | ~19 | Sanitize, a regex or a pattern on `title` or `source_listing_id`: altberliner, antik-lenz, antiques-international, lillys-art, eicklingen, kotte. `sanitize` is description-only. Sanitize on `state`: seiyudo, asked again on 12-02. A sanitize text shorter than 8 characters: burbri " \| Burbri", and likely galerieh "V E N D U". Images that only a CSS `background-image` holds, which no rule reads: antikes-glas, giacomini, elbufer (a human approved it). A new ID rule on a shop whose listings were captured under the URL hash, which the guard refuses with `CAPTURED_IDENTITY_DIFFERS`: antiquearchitectureprints, militarymaps, lesaugustines, likely eicklingen and kotte. A pattern the guard refuses with `PATTERN_TAKES_PROBE_PATHS`: modernera, which a human approved. Removing the not-product mark on the primary page: loecker. |
| **The second judgment raises a new defect** | 8 | 11 | After the repair pass applied everything the first final-round verdict asked for, the second verdict names fields it had said to leave alone, or new pages: antik-stein, coulborn, em-military, hehegalerie, kunsthandel-hardner, swaen, wiltshireclocks, antiques-international. Most of these were approved in the next round (coulborn, swaen, wiltshire), so the first judgment simply missed them. |
| Genuine defect, author's repair wrong | 2 | 3 | archivesdunord (byline in title), maps-prints (id blank on sale page). |
| Author skipped without a reason | 1 | 5 | eastindies: id asked for in every round. |
| Unclassified | 1 | | antik-rendsburg: its trail no longer holds the 11-26 round. |

By field, the second verdicts name: `state` 12, `source_listing_id` 8, `title` 7, images 5, description 4, price 4, raw attributes 2, URL pattern 1. Of these 35, 10 were approved in a later round, 2 of them by a human. The suspects in the ticket hold. The `source_listing_id` requests collide with the captured-identity guard, the `state` requests ask for sanitize or a status the normalization does not resolve, and the reviewer repeats requests because it never sees why they failed.

### What this PR changes (branch `task/#3161-final-round-agent-deadlock`)

1. **The reviewer gets the author's report.** The runner appends the report the author left in the same pass or final-round exchange to the reviewer's prompt, as data: the action, candidate_version, summary and up to ten risks. This applies to regular rounds and the final round alike (`review_agent_runner/pass.rs`, `AgentProcess::Reviewer { author }`).
2. **Prompts.** The author must say, for each fix it did not apply as asked, what it tried, what the console answered (the failed check or error) and what it staged instead. The reviewer must check such a reason before repeating the fix; where no fix the console takes exists, the defect goes into risks, not into NEEDS_REPAIR. The reviewer asks only for fixes the console takes: no sanitize or regex outside `description`, sanitize texts of at least 8 characters, no CSS background images. It also reads `live_identity_rules` and `captured_identity` before asking for an ID rule the guard would refuse (`CAPTURED_IDENTITY_DIFFERS`). In the final round, the first judgment checks everything, because nothing it leaves out can be repaired in the round. The second judgment repairs only what the first verdict asked for and what the repair changed; a newly found defect blocks only when it captures wrong values. The guard stays authoritative throughout.
3. **Digest.** The "Final rounds and parked sources" section now reads `Final rounds on reviews that ended AGENTS_UNRESOLVED: N of M (P%)`, so the next digests show whether the share drops.

I did not add the early stop (item 3 of the proposal). With the author's reasons visible, the reviewer can stop repeating itself, and the next digests will show whether the stop is still needed.

### Follow-ups (capabilities the reviewers kept asking for)

- `sanitize` for `title` and `source_listing_id` (and maybe `state`): 7 sources. `sanitize.rs` documents how to add a field.
- Image URLs from a CSS `background-image` in the `image_url` rule: 3 sources.
- Sold labels the normalization resolves to nothing: letter-spaced "V E N D U", a badge image whose `src` names the status, and "(price)売約済/sold out(JPY)". This spans seiyudo, galerieh, hehegalerie and possibly galerie-balbach.
- An author tool to clear its own not-product mark: loecker.

The example sources need a re-run once their parks expire or a human clears the labels.
