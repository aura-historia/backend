-- One-off (#3266, #3267, #3268): asks the live schema audit to reopen the crawl-enabled
-- ListingSources from the issues whose `state` rule still reads a price, a form's submit button or
-- a class attribute, each with a note of what the review agents should repair. The approval guard
-- in the same release refuses such rules, so the repairs are judged by it. Sources whose schemas
-- were already repaired, and crawl-disabled ones, are left out. Each source is matched by its
-- crawl host, which is stored without `www.`; a database without them, such as a local or test
-- one, is unchanged.

-- #3268: `state` reads a CSS class list.

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads the class attribute of article.product.sold (type attribute_or_text, class), e.g. "node node--type-product … product sold", which the normalization cannot resolve. Keep the selector and change the rule to type label_when_present with label "Sold": the selector matches only sold items, and items for sale get no state.'
WHERE crawl_host = 'bretagneancienne.com' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = 'The second schema''s `state` reads the class attribute of div.product-slide.sold, e.g. "product-slide mt-6 sold", which the normalization cannot resolve. Keep the selector and change that rule to type label_when_present with label "Sold". Leave the first schema''s a.btn-cart rule as it is.'
WHERE crawl_host = 'dekorative.at' AND crawl_enabled;

-- #3267: `state` reads a contact or feedback form's submit button, or the wrong attribute of a cart button.

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads the aria-label of the cart button button.ajouter-caddie-btn, which the shop sets to "Ajouter le message", in both schemas. Read the button''s visible text instead where the normalization resolves it, or another per-listing status element; otherwise drop the rule.'
WHERE crawl_host = 'booksimonin.ch' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads the Contact Form 7 submit button (button.cf7-submit, "Envoyer →"), the same on every page, and the shop shows no cart button. Drop the `state` rule, or read a per-listing sold marker with label_when_present if sold items carry one.'
WHERE crawl_host = 'antiquiteslefoyer.ch' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads the Contact Form 7 submit input (form.wpcf7-form input[type=submit], "Senden"), the same on every page. The only enquiry element is an "Anfrage" link, which the normalization does not resolve either. Drop the `state` rule unless a per-listing status element exists.'
WHERE crawl_host = 'sparbuchgruber.at' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads the contact form''s submit button (button#Absenden, "Nachricht senden"), the same on every page. The "Anfrage Formular" link does not resolve either. Drop the `state` rule unless a per-listing status element exists.'
WHERE crawl_host = 'schmuck-pintar.at' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = 'Where the cart button input.item_detail2_button ("Comprar") is missing, `state` falls back to the request form''s submit input.datosusu_button ("Enviar solicitud"); the input[name=''DES''][value^=''Agotado''] fallback matched nothing on the page checked. Drop the datosusu_button fallback and read the sold markup of a sold page instead.'
WHERE crawl_host = 'filateliafilgest.com' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = 'The second schema''s `state` rule reads button#feedbackSubmit, a feedback form''s submit ("Envoyer"). Drop that rule. Keep the first schema''s div.product-buy-label ("Acheter cet objet") only if the normalization resolves it; otherwise read a per-listing status element.'
WHERE crawl_host = 'brikbroc.fr' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads every Wix button label (button[data-testid=buttonElement] span.wixui-button__label), so it captures "Send request", or "Vorheriger Beitrag" on some pages. Drop the `state` rule unless a per-listing status element exists.'
WHERE crawl_host = 'brunnen-skulpturen.ch' AND crawl_enabled;

-- #3266: `state` reads the price slot before the action, so items for sale capture their price.

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads the price slot div.prix first and p.popup-info only as a fallback, so every item for sale captures its price, e.g. "3 200 €", and gets no availability. Check a sold page: if p.popup-info is absent there, make it the primary selector and keep div.prix as the fallback that shows the sold label; otherwise read an element that holds only the sold label.'
WHERE crawl_host = 'anticstore.com' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads the price slot p.price first and a.cm-btn-price-request only as a fallback, so every item for sale captures its price, e.g. "850.00 EUR", and gets no availability. Read a cart or enquiry action of items for sale first and keep the price slot only as the fallback that shows the sold label (check a sold page), or read an element that holds only the sold label.'
WHERE crawl_host = 'carlosmoita.com' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads p.text-secondary first and a.button.primary only as a fallback, so every item for sale captures its price, e.g. "18.000 €", and gets no availability. Check a sold page: if a.button.primary is absent there, make it the primary selector and keep p.text-secondary as the fallback that shows the sold label; otherwise read an element that holds only the sold label.'
WHERE crawl_host = 'kunkelfineart.de' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads the price slot div.placement-band div.price-value first and a.btn.btn-sage only as a fallback, so every item for sale captures its price, e.g. "€ 1,450". The audit review approved on 2026-12-05 left this rule unchanged. Check a sold page: if a.btn.btn-sage is absent there, make it the primary selector and keep the price slot as the fallback that shows the sold label.'
WHERE crawl_host = 'vanpruissen.art' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = 'Items for sale captured their price as `state`, e.g. "€ 285,00", up to the rewrite of 2026-12-06. Check whether the first schema''s div.detail table td strong still reads the price before a.button_dark; if so, make a.button_dark the primary selector where it is absent on sold pages, or read an element that holds only the sold label.'
WHERE crawl_host = 'argenterieantique.nl' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = '`state` reads only the price block div#produit_prix, so every item for sale captures its price, e.g. "3 500 €", and gets no availability. Read a cart or enquiry action or a status label, and keep the price block only as a fallback where sold pages show the sold label there, or drop it.'
WHERE crawl_host = 'we-art-together.fr' AND crawl_enabled;

UPDATE listing_sources
SET schema_audit_requested_at = NOW(),
    schema_audit_request_note = 'A `state` rule (h3.h3 b or div.price a) reads the price, e.g. "12 000 €", so items for sale get no availability. Read a cart or enquiry action or a status label instead, and keep the price element only as a fallback where sold pages show the sold label there.'
WHERE crawl_host = 'lasculpturefrancoise.com' AND crawl_enabled;
