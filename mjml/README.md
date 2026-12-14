# Email templates

The MJML sources of every email the backend sends. The image build ([`Dockerfile`](../Dockerfile))
compiles each `*.mjml` file with the pinned MJML into the image's template directory
(`MAIL_TEMPLATE_DIR`), as `<area>/<kind>/<language>.html`. It minifies with
[`minify-options.json`](minify-options.json), which only collapses whitespace (and writes void
tags without their slash): comments, attributes and CSS stay as written, so Handlebars inside
attributes is safe. The template check fails if minifying changes anything else. Minifying helps keep a long
saved-search digest under the size at which Gmail clips a message. The SES adapter
([`notification-email-aws`](../src/notification-email-aws)) loads and compiles every template
it sends at startup, so a missing or broken template stops the worker instead of failing
deliveries, and fills it with Handlebars data.

## Design first

The [Aura Historia Redesign](https://claude.ai/artifact/QRhqGsVofXjs5c86d11mrV) design canvas is
the source of truth for how every email looks and reads. Its **E-Mail** page has one artboard per
template, named `Email · <template directory>` (for example `Email · content-notice/receipt`),
plus the `Email · Kit` artboard with the shared colours, type, actions and MJML build notes.

When you add or change a template:

1. **Change the design canvas first.** Add or edit the template's artboard on the E-Mail page,
   following the Kit and the neighbouring email artboards: the same header, body and footer
   bands, a `showVariables` tweak that swaps the sample copy for the template's Handlebars
   fields, and one artboard per variant a reader can receive (for example a listing and a
   whole-provider content notice receipt).
2. **Then mirror it in MJML** in every email language (`de`, `en`, `es`, `fr`, `it`), with the
   same structure, labels and variables. Draw copy in English on the canvas and translate it
   in the MJML.
3. **Keep them aligned.** A template change that is not on the canvas, or a canvas change that
   is not in the MJML, is unfinished. Mention the artboard in the pull request.

## Conventions

- One directory per template kind, one file per email language: `<area>/<kind>/<language>.mjml`.
  `template_mapping.rs` maps each template type to its directory, subject and sender name.
- **Headlines and eyebrows** follow the webapp's
  [Headings](https://github.com/aura-historia/webapp/blob/develop/docs/design-guidelines.md#headings):
  one plain statement that names the thing or the state, with no full stop (a question keeps its
  question mark), no `<em>` or other italic for effect, and no slogan or pair of short sentences.
  Quotation marks, not italics, set off a value such as a saved search's name. An eyebrow
  (`mj-class="eyebrow"`) is only for context, such as the kind of email or its status ("Price
  change", "Application approved"). It adds to the headline instead of repeating it; leave it
  out when it would only repeat it.
- **Listing photos** are a CSS `background-image` on the image ground (`#E6DDCD`), cropped to
  a fixed-height frame that follows the artboard's ratio (3:2 on a single listing card, 4:3 on
  a digest card) at full and phone width, never an `<img>`. The `background` shorthand comes
  first, for the Gmail apps that read `background-size` only there, then the longhands, for
  clients such as Yahoo that drop a shorthand holding a size.
  A provider's image can be gone or refuse the request, and a failed `<img>` shows the mail
  client's broken-image icon where a failed background leaves the ground. Only Outlook for
  Windows, which draws no CSS backgrounds, gets an `<img>` inside `<!--[if mso]>`. The adapter
  percent-encodes the characters of the image URL that would end the quoted `url('…')`.
- Each variable a template uses must be in the template data. The adapter's template tests
  render every file in Handlebars strict mode to prove it; delivery itself renders leniently,
  so a missing variable would silently render empty.
- Every webapp link in the notification and external emails is a template variable built by
  `FrontendLinks`, which opens the email's language and tags the link with
  `utm_source=transactional`, `utm_medium=email` and `utm_campaign=<email kind>` (one lowercase
  value per template type), so the webapp's analytics can tell the email kinds apart. The UTM
  values are fixed strings, never an identifier or an address, and changing one splits that
  kind's history. A link written into a template is untagged, and a test rejects it. The
  lifecycle emails Loops sends use `utm_source=loops` ([Loops emails](../loops/README.md#layout)).
  The newsletter confirmation link keeps the token in the `#fragment` and is not tagged; the
  email's other links are. The Cognito verification email (static HTML) is not tagged.
- Emails to people without an account (external emails) carry no name and no account or
  settings links ([event flow](../docs/events/flow.md#external-email-delivery)).
