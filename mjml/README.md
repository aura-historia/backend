# Email templates

The MJML sources of every email the backend sends. The image build ([`Dockerfile`](../Dockerfile))
compiles each `*.mjml` file with the pinned MJML into the image's template directory
(`MAIL_TEMPLATE_DIR`), as `<area>/<kind>/<language>.html`. The SES adapters
([`notification-email-aws`](../src/notification-email-aws),
[`user-email-aws`](../src/user-email-aws)) load and compile every template they send at
startup, so a missing or broken template stops the process instead of failing deliveries, and
fill it with Handlebars data.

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
  The newsletter confirmation email (its link keeps the token in the `#fragment`) and the
  Cognito verification email (static HTML) are not tagged.
- Emails to people without an account (external emails) carry no name and no account or
  settings links ([event flow](../docs/events/flow.md#external-email-delivery)).
