use product_listing_core::listing_availability::ListingAvailability;
use regex::{Error as RegexError, RegexSet};
use std::sync::LazyLock;

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

pub const MAX_AVAILABILITY_TEXT_BYTES: usize = 512;

const AVAILABLE_REGEX_PATTERNS: &[&str] = &[
    r"\b[1-9][0-9]*\s+(available|remaining|left|in stock|on hand)\b",
    r"\b(only|just)\s+[1-9][0-9]*\s+(remaining|left)\b",
    r"\b[1-9][0-9]*\s+(verfügbar|vorrätig|auf lager|en stock|disponibles?|disponibili|en existencia|en existencias|em estoque|em stock|op voorraad|i lager|på lager|varastossa|w magazynie|skladem|na sklade|în stoc|raktáron)\b",
    r"\b[1-9][0-9]*\s+(в наличии|на складе|в наявності|на складі|在庫あり|在庫有り|재고 있음|有货|有庫存)\b",
    r"\b(quedan|restan|rimangono|resten|bleiben|verbleibend|осталось|залишилось)\s+[1-9][0-9]*\b",
    // A purchase action that repeats the display price (`Buy now — £195`).
    r"\b(buy now|add to cart|add to basket|add to bag)\s+[£$€]?\s?[0-9][0-9.,]*(\s?[£$€])?",
    // A Japanese stock count with its counter word (`在庫: 1個`, `在庫数1点`).
    r"在庫数?\s*[:：]?\s*[1-9][0-9]*\s*(個|点)",
    // A German piece count, optionally after `Unikat` (`Unikat 1 Stück verfügbar`).
    r"\b(unikat\s+)?[1-9][0-9]*\s+stück\s+(verfügbar|vorrätig|auf lager)\b",
    // German and French "only N left" (`Nur noch 1 vorrätig`, `Plus que 1 en stock`).
    r"\bnur noch\s+[1-9][0-9]*\s+(verfügbar|vorrätig|auf lager)\b",
    r"\bplus que\s+[1-9][0-9]*\s+en stock\b",
    // A count of items (`1 item in stock`, `2 Artikel vorhanden`).
    r"\b[1-9][0-9]*\s+items?\s+(available|in stock)\b",
    r"\b[1-9][0-9]*\s+artikel\s+(vorhanden|verfügbar|vorrätig|auf lager)\b",
];

const OUT_OF_STOCK_REGEX_PATTERNS: &[&str] = &[
    r"\b0\s+(available|remaining|left|in stock|on hand)\b",
    r"\b0\s+(verfügbar|vorrätig|auf lager|en stock|disponibles?|disponibili|en existencia|en existencias|em estoque|em stock|op voorraad|i lager|på lager|varastossa|w magazynie|skladem|na sklade|în stoc|raktáron)\b",
    r"\b0\s+(в наличии|на складе|в наявності|на складі|在庫あり|在庫有り|재고 있음|有货|有庫存)\b",
    r"在庫数?\s*[:：]?\s*0\s*(個|点)",
    r"\b(unikat\s+)?0\s+stück\s+(verfügbar|vorrätig|auf lager)\b",
];

// Both results are immutable after their synchronized first construction.
static AVAILABLE_REGEX_SET: LazyLock<Result<QuantityRegexSet, RegexError>> =
    LazyLock::new(|| initialize_regex_set(AVAILABLE_REGEX_PATTERNS));
static OUT_OF_STOCK_REGEX_SET: LazyLock<Result<QuantityRegexSet, RegexError>> =
    LazyLock::new(|| initialize_regex_set(OUT_OF_STOCK_REGEX_PATTERNS));

/// Quantity evidence resolves only when it is the whole label. Matches anywhere else in the
/// label (negation, contradiction, future or conditional context) are diagnosed, never applied.
#[derive(Debug)]
struct QuantityRegexSet {
    anywhere: RegexSet,
    whole_label: RegexSet,
}

// Test-only inspection avoids timing or allocator thresholds on the warm path.
#[cfg(test)]
static REGEX_SET_INITIALIZATIONS: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListingAvailabilityQuickCheck {
    Resolved(ListingAvailability),
    NoAssertion,
    Unsupported(AvailabilityUnsupportedReason),
}

/// Why a nonblank label produced no availability decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvailabilityUnsupportedReason {
    /// The label is not a recognized status label.
    UnrecognizedLabel,
    /// The label carries both zero and positive quantity evidence.
    ConflictingQuantity,
    /// Quantity evidence is embedded in surrounding words such as negation or future context.
    QualifiedQuantity,
}

impl ListingAvailabilityQuickCheck {
    pub const fn availability(self) -> Option<ListingAvailability> {
        match self {
            Self::Resolved(value) => Some(value),
            Self::NoAssertion | Self::Unsupported(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AvailabilityNormalizationError {
    #[error("availability input exceeds the maximum length")]
    InputTooLong { len: usize, max: usize },
    #[error("availability input contains an embedded NUL")]
    EmbeddedNul,
    #[error("availability regex set configuration is invalid")]
    RegexSetCompilationFailed,
}

/// Recognizes generic availability evidence without provider mapping or I/O.
///
/// The check accepts short, self-contained status labels. It intentionally does not
/// infer availability from arbitrary product prose: unknown or contradictory input is
/// `Unsupported`, so callers cannot accidentally clear or overwrite canonical state.
pub fn quick_check_availability(
    raw: &str,
) -> Result<ListingAvailabilityQuickCheck, AvailabilityNormalizationError> {
    if raw.len() > MAX_AVAILABILITY_TEXT_BYTES {
        return Err(AvailabilityNormalizationError::InputTooLong {
            len: raw.len(),
            max: MAX_AVAILABILITY_TEXT_BYTES,
        });
    }
    if raw.contains('\0') {
        return Err(AvailabilityNormalizationError::EmbeddedNul);
    }
    quick_check_availability_with_regex_sets(
        raw,
        LazyLock::force(&AVAILABLE_REGEX_SET).as_ref(),
        LazyLock::force(&OUT_OF_STOCK_REGEX_SET).as_ref(),
    )
}

fn quick_check_availability_with_regex_sets(
    raw: &str,
    available_regex_set: Result<&QuantityRegexSet, &RegexError>,
    out_of_stock_regex_set: Result<&QuantityRegexSet, &RegexError>,
) -> Result<ListingAvailabilityQuickCheck, AvailabilityNormalizationError> {
    let available_regex_set = available_regex_set
        .map_err(|_| AvailabilityNormalizationError::RegexSetCompilationFailed)?;
    let out_of_stock_regex_set = out_of_stock_regex_set
        .map_err(|_| AvailabilityNormalizationError::RegexSetCompilationFailed)?;

    let raw_value = raw.trim();
    if raw_value.is_empty() {
        return Ok(ListingAvailabilityQuickCheck::NoAssertion);
    }
    if let Some(result) = schema_org_availability(raw_value) {
        return Ok(result);
    }

    let normalized = normalize_availability_text(raw_value);
    let value = strip_terminal_punctuation(strip_status_label(strip_enclosing_brackets(
        normalized.as_str(),
    )));
    if let Some(result) = exact_availability(value) {
        return Ok(result);
    }
    if let Some(result) = regex_availability(value, available_regex_set, out_of_stock_regex_set) {
        return Ok(result);
    }
    if is_sold_with_details_label(value) {
        return Ok(ListingAvailabilityQuickCheck::Resolved(
            ListingAvailability::SoldOut,
        ));
    }

    Ok(ListingAvailabilityQuickCheck::Unsupported(
        AvailabilityUnsupportedReason::UnrecognizedLabel,
    ))
}

/// Scraped labels commonly contain non-breaking whitespace, decorative separators and icon-font
/// glyphs (Unicode private use area). Normalize only layout and case; words, accents, and
/// scripts remain intact.
fn normalize_availability_text(raw: &str) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut needs_space = false;

    for character in raw.trim().chars().flat_map(char::to_lowercase) {
        if character.is_whitespace()
            || matches!(
                character,
                '-' | '_'
                    | '/'
                    | '\\'
                    | '‐'
                    | '‑'
                    | '‒'
                    | '–'
                    | '—'
                    | '−'
                    | '→'
                    | '›'
                    | '»'
                    | '>'
                    | '✉'
                    | '✓'
                    | '\u{e000}'..='\u{f8ff}'
            )
        {
            needs_space = !normalized.is_empty();
        } else {
            if needs_space {
                normalized.push(' ');
                needs_space = false;
            }
            // Turkish capital dotted I case-folds to `i` plus this combining mark.
            if character != '\u{307}' {
                normalized.push(character);
            }
        }
    }

    normalized
}

/// `[在庫なし]` and `(sold)` carry the same label as their bracketed content.
fn strip_enclosing_brackets(value: &str) -> &str {
    for (open, close) in [('[', ']'), ('(', ')'), ('【', '】'), ('「', '」')] {
        if let Some(inner) = value
            .strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
        {
            return inner.trim();
        }
    }
    value
}

/// Field captions that precede the status label (`Disponibilité : vendu`).
const STATUS_LABEL_CAPTIONS: &[&str] = &[
    "availability",
    "stock status",
    "verfügbarkeit",
    "lieferstatus",
    "disponibilité",
    "disponibilidad",
    "disponibilità",
    "beschikbaarheid",
    "status",
    "statut",
    "preis",
];

fn strip_status_label(value: &str) -> &str {
    STATUS_LABEL_CAPTIONS
        .iter()
        .find_map(|caption| {
            value
                .strip_prefix(caption)?
                .trim_start()
                .strip_prefix(':')
                .map(str::trim_start)
                .filter(|label| !label.is_empty())
        })
        .unwrap_or(value)
}

/// Labels written as sentences end in their own punctuation (`This work has been sold.`,
/// `Make an enquiry about this piece...`). A label that is only punctuation stays as it is.
fn strip_terminal_punctuation(value: &str) -> &str {
    let stripped = value.trim_end_matches(['.', '…', '!']).trim_end();
    if stripped.is_empty() { value } else { stripped }
}

/// Whether `text` names, as whole words, a label that offers the item in some form: available, in
/// stock, limited, orderable, made to order, pre-order or pre-sale. Scripts written without spaces
/// have no word boundary, so their labels match anywhere.
fn mentions_an_offer(text: &str) -> bool {
    let is_word_character =
        |character: char| character.is_alphanumeric() && !is_written_without_spaces(character);
    [
        AVAILABLE,
        IN_STOCK,
        LIMITED_AVAILABILITY,
        BACK_ORDER,
        MADE_TO_ORDER,
        PRE_ORDER,
        PRE_SALE,
    ]
    .into_iter()
    .flatten()
    .any(|label| {
        text.match_indices(label).any(|(start, _)| {
            let before = text[..start].chars().next_back();
            let after = text[start + label.len()..].chars().next();
            !before.is_some_and(is_word_character) && !after.is_some_and(is_word_character)
        })
    })
}

/// Scripts whose words follow each other without spaces (the same ranges the content policy's
/// keyword matching treats so, in `product_listing_core::content_policy`).
fn is_written_without_spaces(character: char) -> bool {
    matches!(
        character,
        '\u{0E00}'..='\u{0EFF}' // Thai, Lao
            | '\u{1100}'..='\u{11FF}' // Hangul Jamo
            | '\u{3040}'..='\u{30FF}' // Hiragana, Katakana
            | '\u{3130}'..='\u{318F}' // Hangul compatibility Jamo
            | '\u{31F0}'..='\u{31FF}' // Katakana phonetic extensions
            | '\u{3400}'..='\u{4DBF}' // CJK extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK unified ideographs
            | '\u{AC00}'..='\u{D7AF}' // Hangul syllables
            | '\u{F900}'..='\u{FAFF}' // CJK compatibility ideographs
            | '\u{FF66}'..='\u{FF9F}' // Halfwidth Katakana
            | '\u{20000}'..='\u{3134F}' // CJK extensions B to G
    )
}

/// `SOLD, Now located in Milano` and a sale whose price the dealer hides (`Sold in 2019 for Please
/// login to see price`) report a past sale. Other `Sold for …` notes describe a live offer
/// (`Sold for parts or repair`, `Sold for display purposes only`), and a place followed by an
/// offer or another sentence (`… now located in our showroom, available to order`, `… in our
/// showroom. Reserved`) is no sale note.
fn is_sold_with_details_label(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("sold") else {
        return false;
    };
    if let Some(place) = rest
        .strip_prefix([',', ';'])
        .unwrap_or(rest)
        .strip_prefix(" now located in ")
    {
        let one_sentence = !place.contains([';', '!', '?']) && !place.contains(". ");
        return one_sentence && !mentions_an_offer(place);
    }
    let Some(rest) = rest.strip_prefix(' ') else {
        return false;
    };
    let rest = rest
        .strip_prefix("in ")
        .and_then(|year| {
            let (digits, rest) = year.split_at_checked(4)?;
            digits
                .bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| rest.strip_prefix(' '))
                .flatten()
        })
        .unwrap_or(rest);
    rest == "for please login to see price"
}

fn schema_org_availability(value: &str) -> Option<ListingAvailabilityQuickCheck> {
    let tail = value.rsplit('/').next().unwrap_or(value);
    let result = match tail {
        "InStock" => ListingAvailabilityQuickCheck::Resolved(ListingAvailability::InStock),
        "LimitedAvailability" => {
            ListingAvailabilityQuickCheck::Resolved(ListingAvailability::LimitedAvailability)
        }
        "BackOrder" => ListingAvailabilityQuickCheck::Resolved(ListingAvailability::BackOrder),
        "MadeToOrder" => ListingAvailabilityQuickCheck::Resolved(ListingAvailability::MadeToOrder),
        "PreOrder" => ListingAvailabilityQuickCheck::Resolved(ListingAvailability::PreOrder),
        "PreSale" => ListingAvailabilityQuickCheck::Resolved(ListingAvailability::PreSale),
        "Reserved" => ListingAvailabilityQuickCheck::Resolved(ListingAvailability::Reserved),
        "OutOfStock" => ListingAvailabilityQuickCheck::Resolved(ListingAvailability::OutOfStock),
        "SoldOut" => ListingAvailabilityQuickCheck::Resolved(ListingAvailability::SoldOut),
        "OnlineOnly" | "InStoreOnly" | "Discontinued" => ListingAvailabilityQuickCheck::NoAssertion,
        _ if value.contains("schema.org/") => ListingAvailabilityQuickCheck::Unsupported(
            AvailabilityUnsupportedReason::UnrecognizedLabel,
        ),
        _ => return None,
    };
    Some(result)
}

fn exact_availability(value: &str) -> Option<ListingAvailabilityQuickCheck> {
    let availability = if contains(IN_STOCK, value) {
        ListingAvailability::InStock
    } else if contains(AVAILABLE, value) {
        ListingAvailability::Available
    } else if contains(LIMITED_AVAILABILITY, value) {
        ListingAvailability::LimitedAvailability
    } else if contains(BACK_ORDER, value) {
        ListingAvailability::BackOrder
    } else if contains(MADE_TO_ORDER, value) {
        ListingAvailability::MadeToOrder
    } else if contains(PRE_ORDER, value) {
        ListingAvailability::PreOrder
    } else if contains(PRE_SALE, value) {
        ListingAvailability::PreSale
    } else if contains(UNAVAILABLE, value) {
        ListingAvailability::Unavailable
    } else if contains(RESERVED, value) {
        ListingAvailability::Reserved
    } else if contains(OUT_OF_STOCK, value) {
        ListingAvailability::OutOfStock
    } else if contains(SOLD_OUT, value) {
        ListingAvailability::SoldOut
    } else if contains(NO_ASSERTION, value) {
        return Some(ListingAvailabilityQuickCheck::NoAssertion);
    } else {
        return None;
    };

    Some(ListingAvailabilityQuickCheck::Resolved(availability))
}

fn contains(values: &[&str], value: &str) -> bool {
    values.contains(&value)
}

// Generic availability and purchase actions. The remaining lists are intentionally
// exact labels, not substring rules, because a scraped description may mention both
// availability and an unrelated historical state.
const AVAILABLE: &[&str] = &[
    "available",
    "available now",
    "currently available",
    "ready to buy",
    "buy now",
    "add to cart",
    "add to basket",
    "add to bag",
    "add to trolley",
    "add to shopping cart",
    "in den warenkorb",
    "in den warenkorb legen",
    "in warenkorb",
    "bestellen",
    "ajouter au panier",
    "in winkelwagen",
    "カートに入れる",
    "カゴに入れる",
    "かごに入れる",
    "buy",
    "buy it now",
    "order",
    "add to my shopping bag",
    "acquire this piece",
    "zum warenkorb",
    "toevoegen aan winkelwagen",
    "toevoegen aan winkelmand",
    "koop nu",
    "acquérez cette pièce",
    "comprar",
    "añadir al carrito",
    "añadir a mi bolsa",
    "加入購物車",
    "我要买",
    "구매하기",
    "장바구니 담기",
    "장바구니담기",
    "kopen",
    "kaufen",
    "acheter",
    "acquistare",
    "购买",
    "agregar al carrito",
    "añadir a la cesta",
    "aggiungi al carrello",
    "in the cart",
    "in het mandje",
    "bestel deze prent",
    "bestel deze kaart",
    "bestel deze kuyperkaart",
    "bestel deze plattegrond",
    "bestel deze vogelvlucht",
    "bestel",
    "buch bestellen",
    "dieses buch bestellen",
    "commander",
    "commander maintenant",
    "ajout au panier",
    "ajouter au panier panier",
    "acheter ce meuble",
    "acheter cet objet",
    "añadir",
    "añadir al carro",
    "añadir al pedido",
    "comprar o hacer una oferta",
    "put into shopcart",
    "into the cart",
    "buy now at the sale price",
    "buy now with credit card or paypal",
    "purchase now",
    "order now",
    "jetzt kaufen",
    "zum warenkorb hinzufügen",
    "hinzufügen zum warenkorb",
    "cart in den warenkorb",
    "in den einkaufswagen legen",
    "toevoegen aan mandje",
    "aan winkelmandje toevoegen",
    "в корзину",
    "купить",
    "加入购物车",
    "立即购买",
    "お買い物かごに入れる",
    "カートへ",
    "أضف إلى السلة",
    "افزودن به سبد",
    // A purchase action beside an enquiry action; sold items carry a `Sold for` label.
    "inquire or buynow",
    // Enquiry-only dealers show these actions on offered items and a sold label otherwise.
    "enquire",
    "enquire by email",
    "inquire",
    "objekt anfragen",
    "anfrage über dieses werk",
    "details zu diesem werk anfragen",
    // Price-on-request dealers show these on offered items and a sold label otherwise.
    "poa",
    "price on request",
    "prijs op aanvraag",
    "ask for price",
    "demander le prix",
    "op aanvraag",
    "make enquiry",
    "make an enquiry",
    "make an enquiry about this piece",
    "contact us to enquire",
    "anfragen",
    "cet objet vous intéresse ?",
    "verfügbar",
    "lieferbar",
    "sofort lieferbar",
    "en vente",
    "disponible",
    "disponível",
    "disponibile",
    "disponibel",
    "beschikbaar",
    "tillgänglig",
    "tilgængelig",
    "tilgjengelig",
    "saatavilla",
    "dostępny",
    "dostupné",
    "dostupny",
    "disponibil",
    "elérhető",
    "διαθέσιμο",
    "mevcut",
    "в наличии",
    "доступно",
    "в наявності",
    "доступно",
    "наявний",
    "доступний",
    "dostupno",
    "na voljo",
    "достъпно",
    "可用",
    "有货",
    "有貨",
    "購入可能",
    "재고 있음",
    "구매 가능",
    "متاح",
    "متوفر",
    "זמין",
    "उपलब्ध",
    "tersedia",
    "có sẵn",
    "còn hàng",
    "พร้อมจำหน่าย",
];

const IN_STOCK: &[&str] = &[
    "in stock",
    "instock",
    "produit en stock",
    "disponible en stock",
    "in inventory",
    "in store",
    "on hand",
    "stock available",
    "auf lager",
    "vorrätig",
    "lagernd",
    "en stock",
    "en inventaire",
    "en existencia",
    "en existencias",
    "en inventario",
    "en almacén",
    "em estoque",
    "em stock",
    "op voorraad",
    "voorradig",
    "i lager",
    "på lager",
    "varastossa",
    "w magazynie",
    "na stanie",
    "skladem",
    "na sklade",
    "în stoc",
    "raktáron",
    "σε απόθεμα",
    "stokta",
    "на складе",
    "в наличии на складе",
    "на складі",
    "у наявності",
    "на склад",
    "na zalihi",
    "na stanju",
    "na zalogi",
    "в наличност",
    "在庫",
    "在庫あり",
    "在庫有り",
    "库存",
    "庫存",
    "有庫存",
    "재고 있음",
    "재고 보유",
    "متوفر في المخزون",
    "במלאי",
    "в наличии",
    "स्टॉक में",
    "ada stok",
    "còn kho",
    "มีสินค้าในสต็อก",
];

const LIMITED_AVAILABILITY: &[&str] = &[
    "limited availability",
    "limited stock",
    "limited quantity",
    "low stock",
    "few left",
    "last items in stock",
    "derniers articles en stock",
    "nur noch wenige teile verfügbar",
    "limited",
    "begrenzt verfügbar",
    "begrenzte verfügbarkeit",
    "begrenzter bestand",
    "stock limité",
    "quantité limitée",
    "disponibilidad limitada",
    "existencias limitadas",
    "disponibilidade limitada",
    "estoque limitado",
    "disponibilità limitata",
    "scorte limitate",
    "beperkte beschikbaarheid",
    "beperkte voorraad",
    "begränsad tillgänglighet",
    "begränsat lager",
    "begrænset tilgængelighed",
    "begrænset lager",
    "begrenset tilgjengelighet",
    "begrenset lager",
    "rajoitettu saatavuus",
    "rajoitettu varasto",
    "ograniczona dostępność",
    "ograniczony stan",
    "omezená dostupnost",
    "omezené množství",
    "obmedzená dostupnosť",
    "disponibilitate limitată",
    "stoc limitat",
    "korlátozott elérhetőség",
    "korlátozott készlet",
    "περιορισμένη διαθεσιμότητα",
    "sınırlı stok",
    "ограниченное наличие",
    "ограниченный запас",
    "обмежена наявність",
    "обмежений запас",
    "ograničena dostupnost",
    "ограничена наличност",
    "数量限定",
    "残りわずか",
    "限量",
    "限量供應",
    "재고 한정",
    "수량 한정",
    "كمية محدودة",
    "מלאי מוגבל",
    "सीमित उपलब्धता",
    "stok terbatas",
    "số lượng có hạn",
    "จำนวนจำกัด",
];

const BACK_ORDER: &[&str] = &[
    "back order",
    "backorder",
    "on backorder",
    "back ordered",
    "backordered",
    "nachbestellung",
    "nachbestellbar",
    "rückstand",
    "en réapprovisionnement",
    "en commande",
    "sur commande",
    "bajo pedido",
    "pendiente de reposición",
    "por encomenda",
    "sob encomenda",
    "su ordinazione",
    "in riordino",
    "nabestelling",
    "in nabestelling",
    "restorder",
    "restordre",
    "restordre",
    "jälkitoimitus",
    "na zamówienie",
    "zamówienie oczekujące",
    "na objednávku",
    "na objednavku",
    "la comandă",
    "la comanda",
    "utánrendelés",
    "utánrendelhető",
    "κατόπιν παραγγελίας",
    "sipariş üzerine",
    "предзаказ поставщику",
    "под заказ",
    "під замовлення",
    "po narudžbi",
    "по поръчка",
    "取り寄せ",
    "お取り寄せ",
    "入荷待ち",
    "예약 주문",
    "طلب مسبق",
    "طلب مؤجل",
    "בהזמנה",
    "בהזמנה חוזרת",
    "पुनः ऑर्डर",
    "pesan ulang",
    "đặt hàng trước",
    "สั่งจอง",
];

const MADE_TO_ORDER: &[&str] = &[
    "made to order",
    "made on demand",
    "manufactured to order",
    "custom made",
    "made for you",
    "auf bestellung gefertigt",
    "anfertigung auf bestellung",
    "maßanfertigung",
    "fabriqué sur commande",
    "fait sur commande",
    "hecho por encargo",
    "fabricado por encargo",
    "feito por encomenda",
    "feito sob encomenda",
    "realizzato su ordinazione",
    "fatto su ordinazione",
    "op bestelling gemaakt",
    "gemaakt op bestelling",
    "tillverkas på beställning",
    "fremstilles på bestilling",
    "laget på bestilling",
    "tilauksesta valmistettu",
    "produkowany na zamówienie",
    "vyrobeno na zakázku",
    "vyrobené na objednávku",
    "fabricat la comandă",
    "gyártás rendelésre",
    "κατασκευή κατόπιν παραγγελίας",
    "siparişe özel üretim",
    "изготовление на заказ",
    "виготовлення на замовлення",
    "izrađeno po narudžbi",
    "изработка по поръчка",
    "受注生産",
    "オーダーメイド",
    "주문 제작",
    "يصنع حسب الطلب",
    "מיוצר לפי הזמנה",
    "ऑर्डर पर बनाया गया",
    "dibuat sesuai pesanan",
    "làm theo đơn đặt hàng",
    "ผลิตตามสั่ง",
];

const PRE_ORDER: &[&str] = &[
    "pre order",
    "preorder",
    "available for pre order",
    "pre purchase",
    "advance order",
    "vorbestellung",
    "vorbestellbar",
    "précommande",
    "precommande",
    "preorden",
    "pre pedido",
    "pré encomenda",
    "pre encomenda",
    "preordine",
    "voorbestelling",
    "förbeställning",
    "forudbestilling",
    "forhåndsbestilling",
    "ennakkotilaus",
    "przedsprzedaż",
    "przedsprzedaz",
    "předobjednávka",
    "predobjednavka",
    "predobjednávka",
    "precomandă",
    "precomanda",
    "előrendelés",
    "προπαραγγελία",
    "ön sipariş",
    "предзаказ",
    "передзамовлення",
    "prednarudžba",
    "предварителна поръчка",
    "予約注文",
    "予約販売",
    "入荷予約",
    "사전 주문",
    "예약 구매",
    "طلب مسبق",
    "הזמנה מוקדמת",
    "प्री ऑर्डर",
    "preorder",
    "đặt trước",
    "สั่งซื้อล่วงหน้า",
];

const PRE_SALE: &[&str] = &[
    "pre sale",
    "presale",
    "pre sale only",
    "early sale",
    "advance sale",
    "vorverkauf",
    "im vorverkauf",
    "prévente",
    "prevente",
    "venta anticipada",
    "pre venta",
    "pré venda",
    "prevenda",
    "prevendita",
    "voorverkoop",
    "förköp",
    "forsalg",
    "forhåndssalg",
    "ennakkomyynti",
    "przedsprzedaż",
    "předprodej",
    "predpredaj",
    "prevânzare",
    "prevanzare",
    "elővétel",
    "προπώληση",
    "ön satış",
    "предпродажа",
    "передпродаж",
    "pretprodaja",
    "предпродажба",
    "先行販売",
    "사전 판매",
    "بيع مسبق",
    "מכירה מוקדמת",
    "पूर्व बिक्री",
    "penjualan awal",
    "bán trước",
    "ขายล่วงหน้า",
];

const UNAVAILABLE: &[&str] = &[
    "unavailable",
    "not available",
    "currently unavailable",
    "temporarily unavailable",
    "not purchasable",
    "nicht verfügbar",
    "derzeit nicht verfügbar",
    "nicht mehr verfügbar",
    "this item is no longer available",
    "artikel nicht verfügbar",
    "dieses produkt ist momentan nicht verfügbar",
    "currently not available",
    "product unavailable",
    "produit indisponible",
    "oeuvre indisponible à la vente",
    "non disponible",
    "indisponible",
    "no disponible",
    "no está disponible",
    "não disponível",
    "indisponível",
    "non disponibile",
    "niet beschikbaar",
    "inte tillgänglig",
    "ej tillgänglig",
    "ikke tilgængelig",
    "ikke tilgjengelig",
    "ei saatavilla",
    "niedostępny",
    "nedostępny",
    "není dostupné",
    "neni dostupne",
    "nie je dostupné",
    "indisponibil",
    "nem elérhető",
    "μη διαθέσιμο",
    "mevcut değil",
    "недоступно",
    "недоступен",
    "недоступно",
    "недоступний",
    "недоступна",
    "nije dostupno",
    "ni na voljo",
    "недостъпно",
    "不可用",
    "使用不可",
    "利用不可",
    "구매 불가",
    "사용 불가",
    "غير متاح",
    "غير متوفر",
    "לא זמין",
    "उपलब्ध नहीं",
    "tidak tersedia",
    "không có sẵn",
    "ไม่มีสินค้า",
];

const RESERVED: &[&str] = &[
    "reserved",
    "currently on reserve",
    "on hold",
    "held",
    "pending reservation",
    "reserviert",
    "zurückgelegt",
    "réservé",
    "pièce réservée",
    "reserve",
    "reservado",
    "reservada",
    "riservato",
    "riservata",
    "gereserveerd",
    "reserverad",
    "reserveret",
    "reservert",
    "varattu",
    "zarezerwowany",
    "zarezerwowano",
    "rezervováno",
    "rezervovane",
    "rezervat",
    "fenntartva",
    "δεσμευμένο",
    "ayırtıldı",
    "зарезервировано",
    "зарезервований",
    "rezervisano",
    "rezervirano",
    "резервирано",
    "予約済み",
    "取り置き",
    "キャンセル待ち",
    "예약됨",
    "예약 완료",
    "محجوز",
    "שמור",
    "आरक्षित",
    "dipesan",
    "đã đặt trước",
    "จองแล้ว",
];

const OUT_OF_STOCK: &[&str] = &[
    "out of stock",
    "out of inventory",
    "no stock",
    "not in stock",
    "stock unavailable",
    "nicht auf lager",
    "nicht vorrätig",
    "aus dem lager",
    "rupture de stock",
    "en rupture de stock",
    "this product is no longer in stock",
    "ce produit n'est plus en stock",
    "dieser titel ist derzeit nicht vorrätig",
    "inventory out of stock",
    "hors stock",
    "sin existencias",
    "sin stock",
    "fuera de stock",
    "sem estoque",
    "sem stock",
    "non disponibile a magazzino",
    "esaurito a magazzino",
    "niet op voorraad",
    "niet voorradig",
    "slut i lager",
    "ej i lager",
    "ikke på lager",
    "ikke i lager",
    "ikke på lager",
    "ei varastossa",
    "brak w magazynie",
    "brak na stanie",
    "není skladem",
    "neni skladem",
    "nie je na sklade",
    "nu este în stoc",
    "nu este in stoc",
    "nincs raktáron",
    "εκτός αποθέματος",
    "stokta yok",
    "нет в наличии",
    "нет на складе",
    "немає в наявності",
    "немає на складі",
    "nema na stanju",
    "ni na zalogi",
    "няма наличност",
    "在庫切れ",
    "在庫なし",
    "在庫 在庫切れ",
    "在庫数 在庫なし",
    "无库存",
    "無庫存",
    "缺货",
    "품절 임박",
    "재고 없음",
    "غير متوفر في المخزون",
    "غير موجود بالمخزون",
    "אזל מהמלאי",
    "स्टॉक में नहीं",
    "stok habis",
    "hết hàng",
    "หมดสต็อก",
];

const SOLD_OUT: &[&str] = &[
    "sold",
    "sold out",
    "soldout",
    "all sold",
    "fully sold",
    "this item has been sold",
    "this item is sold",
    "this item is now sold",
    "this work has been sold",
    "this item is already sold",
    "this item is already sold! however, you can send us a free search request",
    "sorry item sold",
    "product sold out",
    "poster sold",
    "we're sorry, this item has been sold",
    "gone",
    "verkauft",
    "ausverkauft",
    "vergriffen",
    "leider verkauft",
    "leider ausverkauft",
    "leider vergriffen",
    "objekt bereits verkauft",
    "artikel ist verkauft",
    "verkauft nicht mehr verfügbar",
    "dieser artikel ist bereits verkauft",
    "dieser artikel wurde leider schon verkauft",
    "leider zu spät! dieser artikel ist bereits verkauft",
    "leider verkauft! kontaktieren sie uns, um dieses buch diesen artikel zu finden",
    "verkauft. verbindlicher suchauftrag möglich",
    "dieser artikel ist bereits verkauft! sie können uns jedoch eine kostenlose suchanfrage stellen",
    "épuisé",
    "epuise",
    "vendu",
    "vendue",
    "vendu sold",
    "vendue sold",
    "déjà vendu",
    "objet vendu",
    "produit vendu",
    "article vendu",
    "cet objet est vendu",
    "cet article est déjà vendu",
    "cet article est déjà vendu ! vous pouvez toutefois nous envoyer une demande de recherche gratuite",
    "trop tard, cet objet a été vendu récemment",
    "cet ouvrage a été vendu",
    "agotado",
    "agotada",
    "vendido",
    "vendida",
    "articulo vendido",
    "producto agotado",
    "esgotado",
    "esgotada",
    "venduto",
    "venduta",
    "esaurito",
    "esaurita",
    "uitverkocht",
    "verkocht",
    "deze kaart is verkocht",
    "deze prent is verkocht",
    "deze plattegrond is verkocht",
    "slutsåld",
    "udsolgt",
    "utsolgt",
    "loppuunmyyty",
    "wyprzedany",
    "wyprzedane",
    "vyprodáno",
    "vypredané",
    "epuizat",
    "epuizată",
    "eladva",
    "elfogyott",
    "εξαντλήθηκε",
    "tükendi",
    "satıldı",
    "распродано",
    "продано",
    "розпродано",
    "продано",
    "rasprodano",
    "prodano",
    "разпродадено",
    "完売",
    "売り切れ",
    "售罄",
    "售完",
    "已售完",
    "품절",
    "매진",
    "نفد",
    "تم البيع",
    "אזל",
    "נמכר",
    "बिक गया",
    "बिक चुका",
    "habis terjual",
    "đã bán hết",
    "หมด",
    "ขายหมดแล้ว",
];

const NO_ASSERTION: &[&str] = &[
    "listed",
    "listing",
    "gelistet",
    "listé",
    "liste",
    "listado",
    "inserito",
    "elencato",
    "catalogued",
    "cataloged",
    "online only",
    "in store only",
    "disponible sólo en tienda",
    "discontinued",
    "eingestellt",
    "arrêté",
    "descatalogado",
    "fuori catalogo",
    "uit assortiment",
];

fn regex_availability(
    value: &str,
    available_regex_set: &QuantityRegexSet,
    out_of_stock_regex_set: &QuantityRegexSet,
) -> Option<ListingAvailabilityQuickCheck> {
    match (
        available_regex_set.anywhere.is_match(value),
        out_of_stock_regex_set.anywhere.is_match(value),
    ) {
        // A label with both zero and positive quantity evidence is corrupt or ambiguous.
        (true, true) => Some(ListingAvailabilityQuickCheck::Unsupported(
            AvailabilityUnsupportedReason::ConflictingQuantity,
        )),
        (true, false) if available_regex_set.whole_label.is_match(value) => Some(
            ListingAvailabilityQuickCheck::Resolved(ListingAvailability::Available),
        ),
        (false, true) if out_of_stock_regex_set.whole_label.is_match(value) => Some(
            ListingAvailabilityQuickCheck::Resolved(ListingAvailability::OutOfStock),
        ),
        // `not 2 available` or `sold out; 2 available next month` must not resolve.
        (true, false) | (false, true) => Some(ListingAvailabilityQuickCheck::Unsupported(
            AvailabilityUnsupportedReason::QualifiedQuantity,
        )),
        (false, false) => None,
    }
}

fn compile_regex_set(patterns: &[&str]) -> Result<QuantityRegexSet, RegexError> {
    let whole_label = patterns
        .iter()
        .map(|pattern| format!(r"^(?:{pattern})[.!]?$"))
        .collect::<Vec<_>>();
    RegexSet::new(patterns).and_then(|anywhere| {
        Ok(QuantityRegexSet {
            anywhere,
            whole_label: RegexSet::new(whole_label)?,
        })
    })
}

fn initialize_regex_set(patterns: &[&str]) -> Result<QuantityRegexSet, RegexError> {
    let regex_set = compile_regex_set(patterns);

    #[cfg(test)]
    if regex_set.is_ok() {
        REGEX_SET_INITIALIZATIONS.fetch_add(1, Ordering::SeqCst);
    }

    regex_set
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(
        availability: ListingAvailability,
    ) -> Result<ListingAvailabilityQuickCheck, AvailabilityNormalizationError> {
        Ok(ListingAvailabilityQuickCheck::Resolved(availability))
    }

    #[test]
    fn should_resolve_common_multilingual_status_labels() {
        for (raw, expected) in [
            (" verfügbar ", ListingAvailability::Available),
            ("在庫あり", ListingAvailability::InStock),
            ("en stock", ListingAvailability::InStock),
            (
                "begränsad tillgänglighet",
                ListingAvailability::LimitedAvailability,
            ),
            ("под заказ", ListingAvailability::BackOrder),
            ("fabriqué sur commande", ListingAvailability::MadeToOrder),
            ("ön sipariş", ListingAvailability::PreOrder),
            ("предпродажа", ListingAvailability::PreSale),
            ("غير متاح", ListingAvailability::Unavailable),
            ("zarezerwowany", ListingAvailability::Reserved),
            ("在庫切れ", ListingAvailability::OutOfStock),
            ("품절", ListingAvailability::SoldOut),
        ] {
            assert_eq!(quick_check_availability(raw), resolved(expected), "{raw}");
        }
    }

    #[test]
    fn should_resolve_purchase_actions_and_status_labels_observed_in_shops() {
        for (raw, expected) in [
            ("Bestellen", ListingAvailability::Available),
            ("in Warenkorb", ListingAvailability::Available),
            ("In den Warenkorb legen", ListingAvailability::Available),
            ("Ajouter au panier", ListingAvailability::Available),
            ("In winkelwagen", ListingAvailability::Available),
            ("カートに入れる", ListingAvailability::Available),
            ("カゴに入れる", ListingAvailability::Available),
            ("Buy Now — £195", ListingAvailability::Available),
            ("Buy Now — £4,000", ListingAvailability::Available),
            ("入荷予約", ListingAvailability::PreOrder),
            ("キャンセル待ち", ListingAvailability::Reserved),
            ("[在庫なし]", ListingAvailability::OutOfStock),
            ("\u{e5ca}\nIn Stock", ListingAvailability::InStock),
            ("This item has been sold", ListingAvailability::SoldOut),
            ("Leider vergriffen", ListingAvailability::SoldOut),
            ("Disponibilité : vendu", ListingAvailability::SoldOut),
            ("Availability: In stock", ListingAvailability::InStock),
            ("Enquire", ListingAvailability::Available),
            ("Make enquiry →", ListingAvailability::Available),
            ("Anfragen", ListingAvailability::Available),
            ("Cet objet vous intéresse ?", ListingAvailability::Available),
            ("Order", ListingAvailability::Available),
            ("Buy", ListingAvailability::Available),
            ("BUY IT NOW", ListingAvailability::Available),
            ("add to my shopping bag", ListingAvailability::Available),
            ("Acquire this piece", ListingAvailability::Available),
            ("Zum Warenkorb", ListingAvailability::Available),
            ("Toevoegen aan winkelwagen", ListingAvailability::Available),
            ("toevoegen aan winkelmand", ListingAvailability::Available),
            ("Koop nu", ListingAvailability::Available),
            ("Acquérez cette pièce", ListingAvailability::Available),
            ("Comprar", ListingAvailability::Available),
            ("Añadir al carrito", ListingAvailability::Available),
            ("AÑADIR A MI BOLSA", ListingAvailability::Available),
            ("加入購物車", ListingAvailability::Available),
            ("我要买", ListingAvailability::Available),
            ("구매하기", ListingAvailability::Available),
            (
                "Make an enquiry about this piece...",
                ListingAvailability::Available,
            ),
            ("Contact Us To Enquire »", ListingAvailability::Available),
            ("This item is now sold.", ListingAvailability::SoldOut),
            ("This work has been sold.", ListingAvailability::SoldOut),
            (
                "We're sorry, this item has been sold",
                ListingAvailability::SoldOut,
            ),
            ("Cet ouvrage a été vendu", ListingAvailability::SoldOut),
            ("Currently On Reserve.", ListingAvailability::Reserved),
            ("在庫: 1個", ListingAvailability::Available),
            ("在庫数1点", ListingAvailability::Available),
            ("在庫：12個", ListingAvailability::Available),
            ("在庫: 0個", ListingAvailability::OutOfStock),
            ("장바구니담기", ListingAvailability::Available),
            ("장바구니 담기", ListingAvailability::Available),
            ("Kopen", ListingAvailability::Available),
            ("Kaufen", ListingAvailability::Available),
            ("Acheter", ListingAvailability::Available),
            ("Acquistare", ListingAvailability::Available),
            ("购买", ListingAvailability::Available),
            ("Agregar al carrito", ListingAvailability::Available),
            ("Añadir a la cesta", ListingAvailability::Available),
            ("Aggiungi al carrello", ListingAvailability::Available),
            ("In the cart", ListingAvailability::Available),
            ("In het mandje", ListingAvailability::Available),
            ("bestel deze prent", ListingAvailability::Available),
            ("bestel deze Kuyperkaart", ListingAvailability::Available),
            ("カートに入れる\u{3000}>", ListingAvailability::Available),
            ("SOLDOUT\u{3000}>", ListingAvailability::SoldOut),
            ("✉  Enquire by Email", ListingAvailability::Available),
            ("POA", ListingAvailability::Available),
            ("Price\non\nRequest", ListingAvailability::Available),
            ("prijs op aanvraag", ListingAvailability::Available),
            ("Ask for price", ListingAvailability::Available),
            ("Demander le prix", ListingAvailability::Available),
            ("Pièce réservée", ListingAvailability::Reserved),
            ("Objekt bereits verkauft", ListingAvailability::SoldOut),
            ("Unikat 1 Stück verfügbar", ListingAvailability::Available),
            ("3 Stück auf Lager", ListingAvailability::Available),
            ("Unikat 0 Stück verfügbar", ListingAvailability::OutOfStock),
            ("Añadir al carro", ListingAvailability::Available),
            ("Añadir", ListingAvailability::Available),
            ("PUT INTO SHOPCART", ListingAvailability::Available),
            ("Buch bestellen", ListingAvailability::Available),
            ("Buy now at the sale price", ListingAvailability::Available),
            ("Inquire or BuyNow", ListingAvailability::Available),
            ("Comprar o hacer una oferta", ListingAvailability::Available),
            ("Commander", ListingAvailability::Available),
            ("cart In den Warenkorb", ListingAvailability::Available),
            ("Order now!", ListingAvailability::Available),
            (" В корзину", ListingAvailability::Available),
            ("加入购物车", ListingAvailability::Available),
            ("Inquire", ListingAvailability::Available),
            ("✓ Verfügbar", ListingAvailability::Available),
            ("instock", ListingAvailability::InStock),
            (
                "Disponibilité :  Disponible en stock",
                ListingAvailability::InStock,
            ),
            (
                " Last items in stock",
                ListingAvailability::LimitedAvailability,
            ),
            ("Artikel nicht verfügbar!", ListingAvailability::Unavailable),
            ("Nicht mehr verfügbar", ListingAvailability::Unavailable),
            (
                "This item is no longer available.",
                ListingAvailability::Unavailable,
            ),
            ("En rupture de stock", ListingAvailability::OutOfStock),
            ("Inventory\nOut of Stock", ListingAvailability::OutOfStock),
            ("在庫\n在庫切れ", ListingAvailability::OutOfStock),
            ("[在庫数 在庫なし]", ListingAvailability::OutOfStock),
            (
                "Leider zu spät! Dieser Artikel ist bereits verkauft!",
                ListingAvailability::SoldOut,
            ),
            (
                "Verkauft - nicht mehr verfügbar",
                ListingAvailability::SoldOut,
            ),
            ("VENDUE / SOLD", ListingAvailability::SoldOut),
            ("vendu-sold", ListingAvailability::SoldOut),
            ("STATUT : vendu", ListingAvailability::SoldOut),
            ("Preis: Verkauft", ListingAvailability::SoldOut),
            ("Deze kaart is verkocht.", ListingAvailability::SoldOut),
            (
                "Trop tard, cet objet a été vendu récemment.",
                ListingAvailability::SoldOut,
            ),
            (
                "Leider verkauft! Kontaktieren Sie uns, um dieses Buch / diesen Artikel zu finden",
                ListingAvailability::SoldOut,
            ),
            (
                "VERKAUFT. Verbindlicher Suchauftrag möglich.",
                ListingAvailability::SoldOut,
            ),
            (
                "This item is already sold! However, you can send us a free search request.",
                ListingAvailability::SoldOut,
            ),
            (
                "SOLD; Now located in Milano, Italy",
                ListingAvailability::SoldOut,
            ),
            (
                "Sold for Please login to see price!.",
                ListingAvailability::SoldOut,
            ),
            (
                "Sold in 2020 for Please login to see price!.",
                ListingAvailability::SoldOut,
            ),
            (
                "SOLD Now located in Lugano, Switzerland",
                ListingAvailability::SoldOut,
            ),
            (
                "SOLD, Now located in Milano, Italy",
                ListingAvailability::SoldOut,
            ),
            ("Nur noch 1 vorrätig", ListingAvailability::Available),
            ("Plus que 1 en stock", ListingAvailability::Available),
            ("1 item in stock", ListingAvailability::Available),
            ("2 Artikel vorhanden", ListingAvailability::Available),
        ] {
            assert_eq!(quick_check_availability(raw), resolved(expected), "{raw}");
        }
    }

    #[test]
    fn should_not_assert_availability_for_store_only_labels() {
        assert_eq!(
            quick_check_availability("DISPONIBLE SÓLO EN TIENDA"),
            Ok(ListingAvailabilityQuickCheck::NoAssertion)
        );
    }

    #[test]
    fn should_not_resolve_qualified_purchase_actions_or_bare_captions() {
        for (raw, reason) in [
            (
                "Buy now £195 from March",
                AvailabilityUnsupportedReason::QualifiedQuantity,
            ),
            (
                "Disponibilité : En stock, livraison en 48h",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Availability:",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "[sold] 1970",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            ("1", AvailabilityUnsupportedReason::UnrecognizedLabel),
            // Contact and enquiry actions resolve only for dealers that label sold items apart.
            (
                "Anfrage stellen",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "お問い合わせ",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Interesse bekunden",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Reservieren",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "E-Mail us",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Contact us",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            ("Enquiry", AvailabilityUnsupportedReason::UnrecognizedLabel),
            (
                "→ Anfrage",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Consultar disponibilidad",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            // `Hold` alone is a reservation action as often as a reserved state.
            (
                "HOLD\u{3000}>",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            // A sold label followed by more prose is prose: only a dealer's whole sentence, as
            // the corpus shows it, is a label. The next sentence may qualify any state.
            (
                "Leider verkauft! Kontaktieren Sie uns, um diesen Artikel zu finden",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Verkauft. Kann nachbestellt werden",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold. Reserved",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "SOLD, now located in our showroom, available to order",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "SOLD, now located in 東京在庫あり",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "SOLD, now located in our showroom. Reserved",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "SOLD, now located in our showroom; for sale again soon",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Verkauft, aber nachbestellbar",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold? Ask us about similar pieces",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Available. Ships from March",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Reserved. Contact us for details",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "NICHT AUF LAGER. Vorbestellung möglich.",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Out of stock! Contact us to find this book / article for you.",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold.Contact us",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            // `Sold for` needs what it sold for; a year alone is history, not a status.
            (
                "Sold in 1970",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            ("Sold for", AvailabilityUnsupportedReason::UnrecognizedLabel),
            (
                "Sold for parts or repair",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold for display purposes only",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold for £1,200",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold out! Pre-order now",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Ausverkauft. Vorbestellung möglich",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold. Add to cart",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Verkauft! Jetzt kaufen",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Vendu. Disponible sur commande",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            // Enquiry labels whose dealers do not all mark sold items apart, and generic
            // requests for information.
            (
                "Make an inquiry",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Meer informatie aanvragen",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Request more information about this item",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Prijsaanvraag",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Soldier now located in Milano",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold now located",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Sold in 19x0 for £20",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Not sold for less than £20",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            // `Anfrage` is also the label of a dealer without sold evidence (`→ Anfrage`).
            ("Anfrage", AvailabilityUnsupportedReason::UnrecognizedLabel),
            (
                "Anfrage senden",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Contact Seller",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Information request",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "Nur noch 1 vorrätig ab März",
                AvailabilityUnsupportedReason::QualifiedQuantity,
            ),
            (
                "1 available for pre-ordering",
                AvailabilityUnsupportedReason::QualifiedQuantity,
            ),
            ("orden", AvailabilityUnsupportedReason::UnrecognizedLabel),
            (
                "Unikat 1 Stück verfügbar ab März",
                AvailabilityUnsupportedReason::QualifiedQuantity,
            ),
            (
                "nicht 1 Stück verfügbar",
                AvailabilityUnsupportedReason::QualifiedQuantity,
            ),
            (
                "bestel deze prent later",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            // Site navigation and form buttons are not purchase actions for the listing.
            (
                "Acheter un livre ancien",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            ("Valider", AvailabilityUnsupportedReason::UnrecognizedLabel),
            // Extraction artefacts and prices belong to the crawler schema.
            (
                "https://www.isis-books.nl/img/winkelwagen.png",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (".", AvailabilityUnsupportedReason::UnrecognizedLabel),
            ("2 800 €", AvailabilityUnsupportedReason::UnrecognizedLabel),
            (
                "Disponibilité : 1 d'articles en stock, dépêchez-vous de commander !",
                AvailabilityUnsupportedReason::UnrecognizedLabel,
            ),
            (
                "在庫: 1個 (入荷待ち)",
                AvailabilityUnsupportedReason::QualifiedQuantity,
            ),
        ] {
            assert_eq!(
                quick_check_availability(raw),
                Ok(ListingAvailabilityQuickCheck::Unsupported(reason)),
                "{raw}"
            );
        }
    }

    #[test]
    fn should_normalize_scraped_whitespace_case_and_separators() {
        assert_eq!(
            quick_check_availability("  PRE\u{a0}ORDER  "),
            resolved(ListingAvailability::PreOrder)
        );
        assert_eq!(
            quick_check_availability("OUT-OF_STOCK"),
            resolved(ListingAvailability::OutOfStock)
        );
        assert_eq!(
            quick_check_availability("İNDİSPONİBLE"),
            resolved(ListingAvailability::Unavailable)
        );
    }

    #[test]
    fn should_resolve_multilingual_quantity_evidence() {
        for raw in [
            "Only 2 remaining",
            "3 en stock",
            "quedan 4",
            "осталось 5",
            "6 在庫あり",
        ] {
            assert_eq!(
                quick_check_availability(raw),
                resolved(ListingAvailability::Available),
                "{raw}"
            );
        }
        for raw in ["0 available", "0 en stock", "0 в наличии", "0 在庫あり"] {
            assert_eq!(
                quick_check_availability(raw),
                resolved(ListingAvailability::OutOfStock),
                "{raw}"
            );
        }
    }

    #[test]
    fn should_not_guess_when_quantity_evidence_conflicts() {
        assert_eq!(
            quick_check_availability("0 available; only 2 remaining"),
            Ok(ListingAvailabilityQuickCheck::Unsupported(
                AvailabilityUnsupportedReason::ConflictingQuantity
            ))
        );
    }

    #[test]
    fn should_not_resolve_negated_future_or_contradicted_quantity_evidence() {
        for raw in [
            "not 2 available",
            "sold out; 2 available next month",
            "2 available next month",
            "no 2 left",
            "2 available from March",
            "nicht 3 verfügbar",
        ] {
            assert_eq!(
                quick_check_availability(raw),
                Ok(ListingAvailabilityQuickCheck::Unsupported(
                    AvailabilityUnsupportedReason::QualifiedQuantity
                )),
                "{raw}"
            );
        }
        for raw in ["2 available", "Only 2 left!", "Just 1 remaining."] {
            assert_eq!(
                quick_check_availability(raw),
                resolved(ListingAvailability::Available),
                "{raw}"
            );
        }
    }

    #[test]
    fn should_fail_closed_without_a_state_decision_when_regex_constants_are_invalid()
    -> Result<(), RegexError> {
        let available_regex_set = compile_regex_set(AVAILABLE_REGEX_PATTERNS)?;
        let invalid_out_of_stock_regex_set = compile_regex_set(&[r"["]);

        for value in ["sold out", "Only 2 remaining", "0 available"] {
            assert_eq!(
                quick_check_availability_with_regex_sets(
                    value,
                    Ok(&available_regex_set),
                    invalid_out_of_stock_regex_set.as_ref(),
                ),
                Err(AvailabilityNormalizationError::RegexSetCompilationFailed)
            );
        }

        Ok(())
    }

    #[test]
    fn should_fail_closed_for_blank_input_when_a_regex_set_is_invalid() -> Result<(), RegexError> {
        let available_regex_set = compile_regex_set(AVAILABLE_REGEX_PATTERNS)?;
        let out_of_stock_regex_set = compile_regex_set(OUT_OF_STOCK_REGEX_PATTERNS)?;
        let invalid_regex_set = compile_regex_set(&[r"["]);

        for value in ["", " \t\r\n"] {
            assert_eq!(
                quick_check_availability_with_regex_sets(
                    value,
                    invalid_regex_set.as_ref(),
                    Ok(&out_of_stock_regex_set),
                ),
                Err(AvailabilityNormalizationError::RegexSetCompilationFailed)
            );
            assert_eq!(
                quick_check_availability_with_regex_sets(
                    value,
                    Ok(&available_regex_set),
                    invalid_regex_set.as_ref(),
                ),
                Err(AvailabilityNormalizationError::RegexSetCompilationFailed)
            );
        }

        Ok(())
    }

    #[test]
    fn should_initialize_regex_sets_once_and_reuse_them_when_called_concurrently() {
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for _ in 0..64 {
                        assert_eq!(
                            quick_check_availability("Only 2 remaining"),
                            resolved(ListingAvailability::Available)
                        );
                        assert_eq!(
                            quick_check_availability("0 available"),
                            resolved(ListingAvailability::OutOfStock)
                        );
                    }
                });
            }
        });

        let initialization_count = REGEX_SET_INITIALIZATIONS.load(Ordering::SeqCst);
        assert_eq!(initialization_count, 2);
        assert!(std::ptr::eq(
            LazyLock::force(&AVAILABLE_REGEX_SET),
            LazyLock::force(&AVAILABLE_REGEX_SET)
        ));
        assert!(std::ptr::eq(
            LazyLock::force(&OUT_OF_STOCK_REGEX_SET),
            LazyLock::force(&OUT_OF_STOCK_REGEX_SET)
        ));
    }

    #[test]
    fn should_resolve_schema_org_availability() {
        assert_eq!(
            quick_check_availability("https://schema.org/OutOfStock"),
            resolved(ListingAvailability::OutOfStock)
        );
    }

    #[test]
    fn should_return_no_assertion_for_explicit_absence() {
        assert_eq!(
            quick_check_availability("listed"),
            Ok(ListingAvailabilityQuickCheck::NoAssertion)
        );
    }

    #[test]
    fn should_return_unsupported_for_unknown_or_prose_values() {
        for raw in ["limited availability soon", "This antique was sold in 1970"] {
            assert_eq!(
                quick_check_availability(raw),
                Ok(ListingAvailabilityQuickCheck::Unsupported(
                    AvailabilityUnsupportedReason::UnrecognizedLabel
                )),
                "{raw}"
            );
        }
    }

    #[test]
    fn should_reject_invalid_input() {
        let overlong = "x".repeat(MAX_AVAILABILITY_TEXT_BYTES + 1);
        assert!(matches!(
            quick_check_availability(overlong.as_str()),
            Err(AvailabilityNormalizationError::InputTooLong { .. })
        ));
        assert!(matches!(
            quick_check_availability("\0"),
            Err(AvailabilityNormalizationError::EmbeddedNul)
        ));
    }
}
