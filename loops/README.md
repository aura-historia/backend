# Loops lifecycle emails

The lifecycle emails that Loops sends to contacts on the newsletter list: contact properties,
footers, workflows and email copy, kept as code. Pull requests are the copy and translation
review; a manually approved release job pushes the result to Loops. Consent, the newsletter list
and what Loops owns are defined in [marketing consent](../docs/marketing-consent.md); the flows
come from the [lifecycle email epic](https://github.com/aura-historia/backend/issues/3212).

## Design first

The [Aura Historia Redesign](https://claude.ai/artifact/QRhqGsVofXjs5c86d11mrV) design canvas is
the source of truth for how every email looks and reads, exactly as for the
[backend's MJML emails](../mjml/README.md#design-first). Its **E-Mail** page has one artboard per
email, plus the `Email · Kit` artboard with the shared colours, type and actions. The Loops
emails sit in its "Emails — Loops lifecycle" row, next to the
[`Loops · footer`](https://claude.ai/artifact/QRhqGsVofXjs5c86d11mrV#artboard-LoopsFooter) artboard
that `footers/` mirrors.

When you add or change an email or a footer:

1. **Change the design canvas first.** Add or edit its artboard on the E-Mail page, named
   `Loops · <email key>` (for example `Loops · feature-search-alerts`), following the Kit. Draw
   the copy in English, with the subject and preview text, and one artboard per variant a contact
   can receive.
2. **Then write it in LMX** in every language (`de`, `en`, `es`, `fr`, `it`), with the same
   structure, links and variables, translated.
3. **Keep them aligned.** A change that is not on the canvas, or a canvas change that is not in
   the LMX, is unfinished. Mention the artboard in the pull request.

## Layout

| Path | Contents |
| --- | --- |
| [`manifest.json`](manifest.json) | Languages, sender, contact properties, footer settings, segments and workflows |
| `emails/<email>/<language>.lmx` | One email in one language: subject, preview text and LMX body |
| `footers/<language>.lmx` | The footer of one language |
| [`src/`](src) | The `validate`, `plan` and `apply` tool (Node, no dependencies) |
| [`test/`](test) | Manifest rules and plan/apply against an in-memory Loops |

The backend writes the property values ([lifecycle properties](../docs/marketing-consent.md#lifecycle-properties)).
A new property needs a backend change too, including clearing it on withdrawal.

An email file starts with front matter, then the body in
[LMX](https://loops.so/docs/creating-emails/lmx):

```text
---
subject: Your first search alert
previewText: Tell us what you are looking for, we watch the market daily.
fallback.firstName: there
---
<H1>Hello {contact.firstName}</H1>
<Paragraph>…</Paragraph>
```

- Variables are contact properties only, as `{contact.<property>}`: one the manifest declares
  or a Loops built-in such as `firstName`. There are no Loops events.
- `fallback.<property>` sets the value Loops uses when a contact has none.
- Links are absolute URLs or a whole variable. Links into the webapp open the email's language
  (`https://aura-historia.com/<language>/…`) and carry `utm_source=loops`, `utm_medium=email`,
  `utm_campaign=<flow>` (for example `onboarding`) and `utm_content=<email key>`, each once and
  before any `#fragment`. Write `&` in an attribute as `&amp;`.
- A body starts with the same `<Style>` line as every other email, then the masthead: a dark
  `<Section>` with `AURA HISTORIA` and the email's kicker (`PLANS`, `WELCOME`, …) in two columns
  that do not stack on mobile. The `<Style>` line sets every attribute the emails rely on (body
  padding, radius, border, Geist, type sizes, the pill button, the divider), because Loops fills
  any attribute it does not set with its own defaults: no padding, Inter at 14 px. LMX has one font
  per email and no heading font, so the headline is Geist, not the Kit's Newsreader. Give every
  block its spacing with `paddingTop`/`paddingBottom`; Loops adds none between blocks.
- **Headlines and kickers** follow the webapp's
  [Headings](https://github.com/aura-historia/webapp/blob/develop/docs/design-guidelines.md#headings):
  the `<H1>` is one plain statement that names what the email is about, with no full stop (a
  question keeps its question mark), no `<Em>` or other italic for effect, and no slogan or pair of
  short sentences. Quotation marks, not italics, set off a value. The masthead kicker only labels
  the email's topic or kind (`SEARCH ALERTS`, `WELCOME`); it does not carry the message.
- Footers can use only `{system.company_name}`, `{system.company_address}`,
  `{system.mailing_list_name}`, `{contact.email}` and must link to `{system.unsubscribe_link}`.
  Loops takes the company name and address from its domain settings.

## Workflows

Each manifest workflow becomes one Loops workflow in the `workflowGroup`, and its email nodes and
graph are generated, so the language lanes stay identical:

1. an **added to list** trigger on the newsletter list, once per contact; or, with a `trigger`,
   a **contact property** trigger every time that property changes from one value to another
   (`{ "property": "engagement", "from": "ACTIVE", "to": "DORMANT" }`), which Loops only runs
   for contacts on the workflow's newsletter list;
2. the optional `initialWait`, then a timer to the email's `day` (counted from that wait, or from
   the trigger);
3. a **language branch** with one lane per language on `language`; the default language (`en`)
   is the last lane and takes every contact the others do not match, including contacts without
   a language;
4. in each lane, the email behind its own `audience` filter, which applies to that email only.
   A workflow with several emails is one branch of variants: a contact gets the first variant
   whose audience matches, so every variant but the last needs an `audience`.

```json
{
  "key": "feature-search-alerts",
  "name": "Feature: search alerts",
  "feature": true,
  "day": 2,
  "emails": [
    {
      "key": "feature-search-alerts",
      "audience": {
        "match": "all",
        "conditions": [
          { "key": "auraUserId", "operator": "notEmpty" },
          { "key": "searchAlertCount", "operator": "equals", "value": 0 }
        ]
      }
    }
  ]
}
```

Audience operators follow the property type: `equals`, `notEquals`, `contains`, `notContains`,
`empty`, `notEmpty` for strings; `equals`, `notEquals`, `greaterThan`, `lessThan`, `empty`,
`notEmpty` for numbers; `isTrue`, `isFalse` for booleans; `after`, `before`, `dateEmpty`,
`dateNotEmpty` for dates. A condition can also ask whether a contact was `sent`, `opened` or
`clicked` an email of a manifest workflow, any language and variant:
`{ "activity": "opened", "workflow": "reengagement-lapsed", "negate": true }`. A workflow
audience may name a `segment` as well; Loops applies its conditions on top of the segment's.

### Onboarding

The onboarding workflows in the manifest follow the
[lifecycle email epic](https://github.com/aura-historia/backend/issues/3212). Every path starts
when a contact joins the newsletter list, once per contact. Days count from that moment, and
each email goes out in the contact's language lane:

```mermaid
flowchart LR
  join(["Joins the newsletter list"])

  join --> welcome["Welcome<br/>after 15 min"]
  welcome --> account{"auraUserId set?"}
  account -- no --> newsletter["<b>welcome-newsletter</b><br/>what Aura is, a free account"]
  account -- yes --> alert{"searchAlertCount > 0?"}
  alert -- yes --> withAlert["<b>welcome-account-with-alert</b><br/>the daily email, rate matches"]
  alert -- "no, or not set" --> withoutAlert["<b>welcome-account-without-alert</b><br/>search, save it as an alert"]

  join --> day2["Day 2"] -- "account,<br/>searchAlertCount = 0" --> searchAlerts["<b>feature-search-alerts</b><br/>save a search as an alert"]
  join --> day4["Day 4"] -- "account,<br/>searchAlertCount > 0,<br/>ratedMatchCount = 0" --> rateMatches["<b>feature-rate-matches</b><br/>like or dislike matches"]
  join --> day7["Day 7"] -- "account,<br/>watchlistCount = 0" --> watchlist["<b>feature-watchlist</b><br/>watch price and availability"]
  join --> day10["Day 10"] -- "account, tier = FREE,<br/>searchAlertCount > 0" --> plans["<b>feature-plans</b><br/>what Pro and Ultimate add"]
```

Each of the five branches is its own workflow. "account" means `auraUserId` is set. A contact
who does not meet a feature email's condition on its day gets nothing from that workflow.

- **Welcome**, 15 minutes after joining the list, which also gives the backend time to write the
  properties. Its variants, in order: an account holder with a search alert, an account holder
  without one (the fallback when the count is not known yet), and a newsletter-only subscriber,
  who gets no reminder later.
- **One workflow per feature**, each to account holders (`auraUserId` set) who do not use the
  feature yet. CTAs open the search, where people type their own query, or the page of the
  feature, never a prefilled search.
- A count the backend has not written yet matches neither `equals 0` nor `greaterThan 0`, so a
  feature email skips such a contact rather than guess. Loops filters cannot say "0 or not set"
  next to the `auraUserId` condition.

### Adding an email for a new feature

1. Draw it on the design canvas as `Loops · feature-<feature>` ([Design first](#design-first)).
2. Write `emails/feature-<feature>/<language>.lmx` in every language, starting with the shared
   `<Style>` line, with links as above and `utm_campaign=onboarding`.
3. Add a workflow with `"feature": true`, a `day` at least two days from every other feature
   email, and an audience that requires `auraUserId` and names the property showing the
   contact does not use the feature yet. A feature without such a property needs a backend
   change first ([layout](#layout)). Add the email to the [onboarding diagram](#onboarding).
4. After the release job's `apply`, review its previews in every language and start the new
   workflow in the Loops UI. Contacts who joined earlier hear about the feature through a
   campaign, not this workflow.

### Re-engagement

Account holders who stop visiting get a reminder, and those who open none of these emails stop
getting campaigns. The backend derives `engagement` from the last active day
([lifecycle properties](../docs/marketing-consent.md#lifecycle-properties)): `DORMANT` after 30
days without a visit, `LAPSED` after 60. Both workflows send at once and run again after every
return, and their links carry `utm_campaign=reengagement`:

```mermaid
flowchart LR
  dormant(["engagement ACTIVE → DORMANT"]) --> sunsetD{"in campaign audience?"}
  sunsetD -- yes --> alerts{"searchAlertCount > 0?"}
  alerts -- yes --> withAlerts["<b>reengagement-dormant-with-alerts</b><br/>your alerts kept looking, rate the matches"]
  alerts -- "no, or not set" --> withoutAlerts["<b>reengagement-dormant-without-alerts</b><br/>save a search as an alert"]
  lapsed(["engagement DORMANT → LAPSED"]) --> sunsetL{"in campaign audience?"}
  sunsetL -- yes --> last["<b>reengagement-lapsed</b><br/>one last email"]
```

- Each trigger needs the stage before it, so a stage the backend writes first, such as for a
  contact who consents after a long absence, starts nothing. Such a contact first written as
  `DORMANT` gets only the lapsed email, later.
- **Sunset** is the segment of contacts who are `LAPSED`, were sent the lapsed email and never
  opened or clicked an email of either workflow (a click counts too, since images may be blocked).
  Activity counts across every cycle, and machine opens keep a contact out of it. Its complement,
  **Campaign audience**, is the `campaignSegment`: campaigns use it, and every re-engagement email
  filters by it, so a contact who returns and lapses again without opening gets no second lapsed
  email. A contact leaves sunset by visiting, which makes `engagement` `ACTIVE`. Consent and list
  membership do not change: unsubscribing stays a Loops preference.
- `plan` names every draft or scheduled campaign to the newsletter list that does not use the
  campaign segment, or that has no list. Choose them in the Loops UI.

## Segments

`segments` are saved audiences in Loops, matched by name. `apply` creates a missing one after the
workflows its conditions name exist, with their Loops IDs. Loops cannot exclude a segment, so a
segment declared with `complementOf` matches exactly the contacts the other one does not: each
condition negated, any of them matching. An `equals` condition is negated as `notEquals` or
`empty`, so contacts without the property are in the complement. `campaignSegment` names the
segment every campaign to the newsletter list uses.

The Loops API can create a segment but cannot change or delete one. A segment whose filter differs
from the manifest, or that names a workflow `apply` has yet to create, blocks `apply`: set the
filter the plan prints in the Loops UI, or delete the segment there so `apply` recreates it
(workflows that filter by it then need a pause to point at the new one). A rebuilt workflow keeps
its ID, but its email nodes are new; check in Loops that its activity history still counts before
rebuilding a workflow a segment names.

## Rules checked offline

`npm --prefix loops test` runs in pull requests and before every push to Loops. It fails when
an email is missing in a language, a variable or audience filter names an unknown property or a
value outside its declared `values`, a webapp link opens another language or lacks its UTM
parameters, a link is not absolute, a footer lacks the required content, two `feature`
workflows are less than two days apart, a trigger names a value its property does not have, a
condition or audience names an unknown workflow or segment, a complement cannot be derived, or a
`fontSize` is outside the 12–64 px that Loops compiles.
For the repository's own content, it also fails when an email does not start with the shared
`<Style>` line, a feature email does not require `auraUserId`, or a re-engagement email does not
filter by the campaign segment.

## Pushing to Loops

The [Loops content](../.github/workflows/loops-content.yml) workflow runs `plan` or `apply` on a
backend release tag in the `prod` environment, after a reviewer approves it. It uses the
environment's `LOOPS_API_KEY` secret, which can email real contacts, and its
`LOOPS_NEWSLETTER_LIST_ID` and `LOOPS_PREVIEW_RECIPIENTS` variables.

- **`plan`** lists what `apply` would change, what blocks it and the steps left for the Loops
  UI, then runs Loops' Guardian content checks on every managed email in Loops and uploads their
  rendered HTML as a job artifact. Guardian and the HTML show the copy in Loops, so an email the
  plan changes shows its new content after `apply`.
- **`apply`** creates missing contact properties, creates or updates and publishes the footers,
  creates missing workflows and segments, updates the workflows and their email drafts, and
  sends a preview of every email it
  wrote to `LOOPS_PREVIEW_RECIPIENTS`. It then plans again and fails unless Loops matches the
  repo.

Locally, with the same environment variables: `npm --prefix loops run plan -- --html <dir>` and
`npm --prefix loops run apply`.

### What stays in the Loops UI

The Loops API cannot start or pause a workflow, and cannot edit a running one. So:

- **Start** a new workflow in the UI once its previews are reviewed; `plan` lists drafts.
- To change a **running** workflow, pause it in the UI, run `apply`, check the previews and
  resume it. `apply` refuses to change a running workflow and names the one to pause. Contacts
  who join while it is paused are queued for up to 24 hours.
- Footers are shared: a published footer change reaches running workflows at once, which Loops
  allows, so review footer changes in the plan before applying.
- `apply` never deletes workflows or discards queued contacts. A workflow removed from the
  manifest is reported; delete it in the UI.
- Segments: a changed segment is deleted or edited in the UI ([segments](#segments)), and each
  campaign chooses the campaign segment there.

### Edits made in Loops

Edit copy in the repo, not in Loops. Each `apply` records, in the description of the workflow
group and of each workflow, the revision Loops returned for every footer and email it wrote, each
footer's placement, and a hash of the workflow's name, mailing list and graph as it left them. A later revision means someone edited the object in Loops: `plan`
reports it and `apply` refuses rather than overwrite it. Port the edit into the repo, then run
`apply` with `--overwrite <target>` (the job's `overwrite` input) for the target the report
names, such as `email:feature-search-alerts/de`, `footer:de` or `workflow:welcome`.

Loops caps a workflow description at 255 characters, so a workflow's record keeps short marks of
each email's revision and content, in graph order, instead of IDs and full hashes. Its length
depends only on the workflow key and the number of emails, and `validate` rejects a workflow whose
record would not fit (about 23 emails with a short key).

An `apply` that fails part-way records what it wrote, so the next `plan` resumes. A workflow that
changed after its last graph write, whether edited in Loops or by a write whose answer was lost,
keeps its previous record instead, so the next `plan` reports it: check it in Loops before naming
it with `--overwrite`. When the record write itself failed, a draft workflow apply created is left
without a graph hash; the next `plan` then lists its written emails as updates, with a note to port
any Loops edit first, and `apply` writes them again. Once a workflow has been started, such emails
are reported as edited instead.

A changed `day`, wait or audience updates the workflow's nodes in place. A change to the shape,
such as a new variant, a new language, or adding or removing a wait or a `day` (a `day` of 0 has
no timer), rebuilds the workflow's graph: its email nodes, and their Loops metrics, are replaced.
