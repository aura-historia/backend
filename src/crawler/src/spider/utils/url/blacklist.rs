//! URLs the spider never follows or stores: shop actions, back office, downloads and files.
//!
//! The rules match whole path segments, whole tokens of a segment, parameter names and whole
//! parameter values, never substrings, so a product slug such as `cartier-watch` or
//! `cartel-clock` stays crawlable while `/cart` does not. Contact and enquiry forms are refused
//! only when their last path segment carries a query.

use regex::RegexSet;
use spider::compact_str::CompactString;
use std::sync::LazyLock;

/// Path segments of actions and non-page resources, matched ASCII case-insensitively and with
/// or without a file extension (`/cart`, `/cart.php`, `/account/login/`). PrestaShop's
/// `controller` and OpenCart's `route` parameters name the same actions
/// ([`ROUTE_PARAMETERS`]: `?controller=my-account`, `?route=checkout/cart`).
const ACTION_SEGMENTS: &[&str] = &[
    // cart and checkout
    "cart",
    "add-to-cart",
    "basket",
    "warenkorb",
    "panier",
    "carrello",
    "carrito",
    "winkelwagen",
    "checkout",
    "kasse",
    // wishlists, including the misspelling Marc Maison serves
    "wishlist",
    "whishlist",
    "add-to-wishlist",
    "add-to-whishlist",
    "wunschliste",
    "wunschzettel",
    "merkzettel",
    "compare",
    // login, registration and accounts
    "login",
    "logout",
    "signin",
    "sign-in",
    "signup",
    "sign-up",
    "register",
    "registrieren",
    "anmelden",
    "connexion",
    "authentication",
    "customer_authentication",
    "password",
    "account",
    "my-account",
    "myaccount",
    "mein-konto",
    "mon-compte",
    // site search
    "search",
    "suche",
    "recherche",
    "ricerca",
    "buscar",
    "catalogsearch",
    // back office, downloads and file stores
    "wp-admin",
    "wp-login",
    "download",
    "downloads",
    "downloadproductimages",
    "file",
    "files",
    "attachment",
    "attachments",
    // printer-friendly copies of a page
    "print",
    "printable",
    "printer-friendly",
    "print-friendly",
];

/// Action words that also name the action as one token of a segment or file stem whose tokens
/// `-`, `_` or `.` separate (`/product-compare`, `/wishlist_add/12`,
/// `catalogue_detail_printerfriendly.php`). Only words no product slug uses as a word: `cart`,
/// `basket`, `register`, `search`, `file` and `print` name products too (`tea-cart`,
/// `wicker-basket`, `cash-register`, `woodblock-print`), so they match as whole segments only.
const ACTION_TOKENS: &[&str] = &[
    "wishlist",
    "whishlist",
    "wunschliste",
    "wunschzettel",
    "merkzettel",
    "compare",
    "login",
    "logout",
    "signin",
    "signup",
    "checkout",
    "warenkorb",
    "myaccount",
    "catalogsearch",
    "printerfriendly",
    "printer[-_.]friendly",
    "print[-_.]friendly",
];

/// Query parameters that trigger an action or a site search when the link is followed. `s` is
/// WordPress's search.
const ACTION_PARAMETERS: &[&str] = &[
    "s",
    "wc-ajax",
    "add-to-cart",
    "add_to_cart",
    "add-to-wishlist",
    "add_to_wishlist",
    "remove_item",
    "replytocom",
    "print",
];

/// Parameters whose value is a route of path-like segments, with the [`ACTION_SEGMENTS`] and
/// PrestaShop's checkout controllers as actions.
const ROUTE_PARAMETERS: &[&str] = &["route", "controller"];
const ROUTE_ONLY_ACTIONS: &[&str] = &["order", "order-opc"];

/// The generic action parameter of older shop systems, also in Dutch
/// (`?aktie=toevoegen&Product=…` on De Franse Lelie). Older shops serve listings through it as
/// well (`products.asp?action=search&cat=5`), so only a whole value of [`BASKET_ACTIONS`] is
/// refused.
const ACTION_VALUE_PARAMETERS: &[&str] = &["action", "aktie", "actie"];
/// Values of [`ACTION_VALUE_PARAMETERS`] that put a product into the basket, take it out or show
/// the basket: osCommerce's and Zen Cart's `buy_now` and `add_product`, Dutch `toevoegen` (add),
/// `verwijderen` (remove) and `winkelwagen` (basket).
const BASKET_ACTIONS: &[&str] = &[
    "add",
    "add_to_cart",
    "add-to-cart",
    "addtocart",
    "buy_now",
    "add_product",
    "remove",
    "remove_from_cart",
    "removefromcart",
    "cart",
    "basket",
    "toevoegen",
    "verwijderen",
    "winkelwagen",
];

/// Path segments of contact and enquiry forms. The plain form is how shops link it and stays
/// crawlable; with a query the shop pre-fills it per product (Denim Antique Furniture's
/// `/contact/?icode=…&iname=…`), one useless fetch per product, so the last path segment is
/// refused only when a query follows it.
const ENQUIRY_SEGMENTS: &[&str] = &[
    "contact",
    "contact-us",
    "kontakt",
    "enquiry",
    "enquire",
    "inquiry",
    "anfrage",
    "contatto",
    "contatti",
    "contacto",
];

/// Extensions of files that are not HTML pages, matched on the last path segment.
const FILE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "svg", "ico", "pdf", "zip", "csv", "xml", "json",
];

/// Path prefixes of a site builder's per-item redirect links. Jimdo links each store item as
/// `/app/module/webproduct/goto/m/<id>` (written `//app/…` in its pages), which redirects to the
/// page that shows the item, at the item's anchor: a page its menu links, and never a page of the
/// item's own. Following them costs a request per item and finds nothing new, and under a
/// `Crawl-delay` of seconds they took most of a crawl's budget (#3272).
const SITE_BUILDER_REDIRECT_PREFIXES: &[&str] = &["app/module/webproduct/goto/"];

/// Scheme and authority, so the rules below never look at the host.
const ORIGIN: &str = r"^[A-Za-z][A-Za-z0-9+.-]*://[^/?#]*";
/// The start of a query parameter, also behind an undecoded `&amp;`, `&#038;` or `&#x26;`, which
/// Spider judges before the link decoder decodes it. Spider reads the `#` of a numeric reference
/// as the start of a fragment, so the parameter may follow it.
pub(super) const PARAMETER_START: &str = r"^[^?#]*\?(?:[^#]*&(?:amp;|#0*38;|#[Xx]0*26;)?|amp;)?";

static BLACKLIST: LazyLock<RegexSet> =
    LazyLock::new(|| RegexSet::new(patterns()).expect("URL blacklist patterns compile"));

pub(super) fn is_blacklisted(url: &str) -> bool {
    BLACKLIST.is_match(url)
}

/// The blacklist as regexes over an absolute URL, in the form Spider's deny list takes.
pub(super) fn patterns() -> Vec<CompactString> {
    let segments = alternation(ACTION_SEGMENTS);
    vec![
        format!(r"{ORIGIN}/(?:[^?#]*/)?(?i:{segments})(?:\.[A-Za-z0-9]+)?(?:[/?#;]|$)").into(),
        format!(
            r"{ORIGIN}/(?:[^?#]*/)?(?:[^/?#;]*[-_.])?(?i:{})(?:[-_.][^/?#;]*)?(?:[/?#;]|$)",
            ACTION_TOKENS.join("|")
        )
        .into(),
        format!(
            r"{PARAMETER_START}(?i:{})(?:[=&#]|$)",
            alternation(ACTION_PARAMETERS)
        )
        .into(),
        format!(
            r"{PARAMETER_START}(?i:{})=(?:[^&#]*(?:/|%2[Ff]))?(?i:{segments}|{})(?:[/&#]|%2[Ff]|$)",
            alternation(ROUTE_PARAMETERS),
            alternation(ROUTE_ONLY_ACTIONS),
        )
        .into(),
        format!(
            r"{PARAMETER_START}(?i:{})=(?i:{})(?:[&#]|$)",
            alternation(ACTION_VALUE_PARAMETERS),
            alternation(BASKET_ACTIONS),
        )
        .into(),
        format!(
            r"{ORIGIN}/(?:[^?#]*/)?(?i:{})(?:\.[A-Za-z0-9]+)?/?\?[^#]",
            alternation(ENQUIRY_SEGMENTS)
        )
        .into(),
        format!(
            r"{ORIGIN}/(?:[^?#]*/)?[^/?#]*\.(?i:{})(?:[?#;]|$)",
            alternation(FILE_EXTENSIONS)
        )
        .into(),
        format!(
            r"{ORIGIN}/+(?:{})",
            alternation(SITE_BUILDER_REDIRECT_PREFIXES)
        )
        .into(),
    ]
}

fn alternation(words: &[&str]) -> String {
    words
        .iter()
        .map(|word| regex::escape(word))
        .collect::<Vec<_>>()
        .join("|")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_refuse_action_urls_seen_on_shops() {
        for action in [
            "https://japantik.com/customer_authentication/login?return_to=%2Fproducts%2Fnetsuke",
            "https://japantik.com/account/login",
            "https://www.marcmaison.com/en/whishlist/add/4512",
            "https://example.com/wishlist/",
            "https://example.com/cart",
            "https://example.com/Cart.php?action=add",
            "https://example.com/checkout/cart/",
            "https://example.com/my-account/lost-password/",
            "https://example.com/de/suche?q=stuhl",
            "https://example.com/search?q=chair&type=product",
            "https://example.com/catalogsearch/result/?q=lamp",
            "https://example.com/product/1?add-to-cart=123",
            "https://example.com/product/1?amp;add-to-cart=123",
            "https://example.com/post?p=1&amp;replytocom=55",
            "https://example.com/post?p=1&replytocom=55",
            "https://example.com/index.php?controller=my-account",
            "https://example.com/index.php?controller=cart&add=1",
            "https://example.com/index.php?route=checkout/cart",
            "https://example.com/index.php?route=account/wishlist/add",
            "https://example.com/index.php?route=checkout%2Fcart",
            "https://example.com/index.php?controller=order&step=1",
            "https://example.com/?s=stuhl&post_type=product",
            "https://example.com/?wc-ajax=add_to_cart",
            "https://example.com/shop/?product_cat=lamps&#038;add-to-cart=12",
            "https://example.com/en/add-to-whishlist/4512",
            "https://example.com/wp-admin/admin-ajax.php",
            "https://example.com/wp-login.php?action=lostpassword",
            "https://www.antique-silver.com/product-compare?item=4711",
            "https://example.com/wishlist_add/12",
            "https://example.com/customer-login.html",
            "https://example.com/en/quick-checkout/",
            "https://www.marlboroughantiques.com/catalogue_detail_printerfriendly.php?id=1234",
            "https://example.com/products/oak-chair/printer-friendly",
            "https://example.com/products/oak-chair/print",
            "https://example.com/print.php?id=12",
            "https://example.com/printable/12",
            "https://example.com/product_print_friendly.php?id=12",
            "https://example.com/products/oak-chair?print=1",
        ] {
            assert!(is_blacklisted(action), "{action} should be refused");
        }
    }

    #[test]
    fn should_refuse_basket_actions_named_by_an_action_parameter_value() {
        for action in [
            "https://www.defranselelie.com/webshop.wxp?menuid=11647&aktie=toevoegen&Product=ProductEntity:114501&count=1,00",
            "https://www.defranselelie.com/webshop.wxp?menuid=11647&amp;aktie=toevoegen&amp;Product=ProductEntity:114501",
            "https://www.defranselelie.com/webshop.wxp?menuid=11647&aktie=winkelwagen",
            "https://example.com/shop.php?actie=toevoegen&id=12",
            "https://example.com/index.php?action=add&product_id=12",
            "https://example.com/index.php?action=ADD_TO_CART&id=12",
            "https://example.com/basket.asp?id=12&action=remove",
            "https://example.com/product_info.php?products_id=12&action=buy_now",
            "https://example.com/index.php?main_page=product_info&products_id=12&action=add_product",
            "https://example.com/shop.php?action=addtocart&id=12",
            "https://example.com/shop.php?action=add-to-cart&id=12",
            "https://example.com/shop.php?action=remove_from_cart&id=12",
            "https://example.com/shop.php?action=RemoveFromCart&id=12",
            "https://example.com/winkel.php?aktie=verwijderen&id=12",
        ] {
            assert!(is_blacklisted(action), "{action} should be refused");
        }
    }

    #[test]
    fn should_refuse_enquiry_forms_only_when_a_query_prefills_them() {
        for enquiry in [
            "https://www.denimantiquefurniture.com/contact/?icode=27715&iname=Victorian%20Oak%20Desk",
            "https://example.com/contact?icode=27715",
            "https://example.com/de/kontakt?artikel=4711",
            "https://example.com/enquiry.php?id=12",
            "https://example.com/products/oak-desk/enquire/?ref=12",
            "https://example.com/Inquiry/?item=12",
            "https://example.com/anfrage?produkt=12",
            "https://example.com/it/contatto?prodotto=12",
            "https://example.com/es/contacto/?producto=12",
            "https://example.com/contact-us/?product=oak-desk",
            "https://example.com/it/contatti?prodotto=12",
        ] {
            assert!(is_blacklisted(enquiry), "{enquiry} should be refused");
        }
        for page in [
            "https://www.denimantiquefurniture.com/contact/",
            "https://example.com/contact",
            "https://example.com/kontakt",
            "https://example.com/de/kontakt/",
            "https://example.com/enquiry.html",
            "https://example.com/contact?",
            "https://example.com/contact/#form",
            "https://example.com/contact-us",
            "https://example.com/contact/opening-hours?lang=en",
        ] {
            assert!(!is_blacklisted(page), "{page} should be followed");
        }
    }

    #[test]
    fn should_refuse_downloads_and_files() {
        for file in [
            "https://www.decorativecollective.com/product/downloadproductimages/581341",
            "https://example.com/download/catalog",
            "https://example.com/downloads/catalog.pdf",
            "https://example.com/files/catalog",
            "https://example.com/attachment/123",
            "https://example.com/attachments/123",
            "https://example.com/product/1.jpg",
            "https://example.com/product/1.JPEG",
            "https://example.com/img/1.png?v=2",
            "https://example.com/product/1.webp",
            "https://example.com/product/1.gif",
            "https://example.com/logo.svg",
            "https://example.com/favicon.ico",
            "https://example.com/catalog.pdf",
            "https://example.com/archive.zip",
            "https://example.com/export.csv",
            "https://example.com/sitemap.xml",
            "https://example.com/products/chair.json",
        ] {
            assert!(is_blacklisted(file), "{file} should be refused");
        }
    }

    #[test]
    fn should_refuse_a_site_builders_per_item_redirect_links_only() {
        for goto in [
            "https://www.maisondora.de//app/module/webproduct/goto/m/m600c6d982db56ed5",
            "https://www.buchgenuss.ch/app/module/webproduct/goto/m/mf21eaf777a5",
        ] {
            assert!(is_blacklisted(goto), "{goto} should be refused");
        }
        for page in [
            "https://www.maisondora.de/shop/",
            "https://example.com/app/products/1",
            "https://example.com/shop/app/module/webproduct/goto-a-better-lamp",
        ] {
            assert!(!is_blacklisted(page), "{page} should be followed");
        }
    }

    #[test]
    fn should_follow_pages_whose_words_only_contain_an_action() {
        for page in [
            "https://example.com/products/cartier-tank-watch",
            "https://example.com/brands/cartier",
            "https://example.com/product/cartel-clock-louis-xv",
            "https://example.com/shop/antique-carts/",
            "https://example.com/research/provenance",
            "https://example.com/accounting-ledger-1820",
            "https://example.com/profile-of-a-collector",
            "https://example.com/products/filet-crochet",
            "https://example.com/downloadable-prints",
            "https://example.com/product/1?a=1&b=2",
            "https://example.com/product/1?ref=cart",
            "https://example.com/index.php?controller=product&id_product=12",
            "https://example.com/index.php?route=product/product&product_id=50",
            "https://example.com/products/1?image=front.jpg",
            "https://example.com/json-collection",
            "https://cart.example.com/products/1",
            "https://example.com/products/1#cart",
            "https://example.com/products/1?sku=s",
            "https://example.com/order/how-to-order",
            "https://example.com/index.php?controller=product&id_product=12&order=x",
            "https://example.com/products/printed-cotton-quilt",
            "https://example.com/products/japanese-woodblock-print",
            "https://example.com/products/victorian-mahogany-tea-cart",
            "https://example.com/products/wicker-picnic-basket",
            "https://example.com/products/national-cash-register-1910",
            "https://example.com/products/blueprint-of-a-steam-engine",
            "https://example.com/products/comparison-of-hallmarks",
            "https://example.com/products/printers-tray-1900",
            "https://example.com/products/logo-plate?view=print-room",
            "https://www.defranselelie.com/webshop.wxp?menuid=11647&aktie=product&Product=ProductEntity:114501",
            "https://example.com/products/contact-lens-case-1920",
            "https://example.com/products/brass-contact-thermometer?variant=12",
            "https://example.com/contact-us/opening-hours?lang=en",
            "https://example.com/products/action-man-1964-boxed",
            "https://example.com/products/1?action=view",
            "https://example.com/index.php?action=product&id=12",
            "https://example.com/products/addison-mahogany-desk?ref=add",
            "https://example.com/products/add-on-shelf",
            "https://example.com/shop?actie=sale&page=2",
            "https://example.com/products.asp?action=search&cat=5",
            "https://example.com/stock.php?action=search&amp;category=furniture",
            "https://example.com/item.php?id=12&action=print",
            "https://example.com/item.php?id=12&action=view",
            "https://example.com/item.php?id=12&action=detail",
            "https://example.com/shop.php?action=order&id=12",
            "https://example.com/shop.php?action=addons",
            "https://www.defranselelie.com/webshop.wxp?menuid=11647&aktie=zoeken",
        ] {
            assert!(!is_blacklisted(page), "{page} should be followed");
        }
    }
}
