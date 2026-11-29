//! Reviewed Amazon Location `Region.Code` → top-level ISO 3166-2 mapping.
//!
//! AWS documents `Region.Code` as a provider abbreviation, not ISO 3166-2, so only codes
//! listed here derive a subdivision. Each pair was observed for postcodes or cities whose ISO
//! subdivision is known, in English and a local language (Geocode, default data,
//! eu-central-1, 2026-11-29), and each country maps one-to-one at the top level that
//! `docs/geography.md` fixes for it. Great Britain, Italy, Japan, Korea and Taiwan return no region code, so they
//! derive none. Never prefix an unlisted code with its country or guess from a localized name.

use geo::{CountryCode, SubdivisionCode};

const REGION_CODES: &[(CountryCode, &str, &str)] = &[
    (CountryCode::AUT, "BGLD.", "AT-1"),
    (CountryCode::AUT, "KTN.", "AT-2"),
    (CountryCode::AUT, "NÖ", "AT-3"),
    (CountryCode::AUT, "OÖ", "AT-4"),
    (CountryCode::AUT, "SBG.", "AT-5"),
    (CountryCode::AUT, "STMK.", "AT-6"),
    (CountryCode::AUT, "T", "AT-7"),
    (CountryCode::AUT, "VBG.", "AT-8"),
    (CountryCode::AUT, "W", "AT-9"),
    (CountryCode::BEL, "BRU", "BE-BRU"),
    (CountryCode::BEL, "VLG", "BE-VLG"),
    (CountryCode::BEL, "WAL", "BE-WAL"),
    (CountryCode::CAN, "AB", "CA-AB"),
    (CountryCode::CAN, "BC", "CA-BC"),
    (CountryCode::CAN, "MB", "CA-MB"),
    (CountryCode::CAN, "NB", "CA-NB"),
    (CountryCode::CAN, "NL", "CA-NL"),
    (CountryCode::CAN, "NS", "CA-NS"),
    (CountryCode::CAN, "NT", "CA-NT"),
    (CountryCode::CAN, "NU", "CA-NU"),
    (CountryCode::CAN, "ON", "CA-ON"),
    (CountryCode::CAN, "PE", "CA-PE"),
    (CountryCode::CAN, "QC", "CA-QC"),
    (CountryCode::CAN, "SK", "CA-SK"),
    (CountryCode::CAN, "YT", "CA-YT"),
    (CountryCode::CHE, "AG", "CH-AG"),
    (CountryCode::CHE, "AI", "CH-AI"),
    (CountryCode::CHE, "AR", "CH-AR"),
    (CountryCode::CHE, "BE", "CH-BE"),
    (CountryCode::CHE, "BL", "CH-BL"),
    (CountryCode::CHE, "BS", "CH-BS"),
    (CountryCode::CHE, "FR", "CH-FR"),
    (CountryCode::CHE, "GE", "CH-GE"),
    (CountryCode::CHE, "GL", "CH-GL"),
    (CountryCode::CHE, "GR", "CH-GR"),
    (CountryCode::CHE, "JU", "CH-JU"),
    (CountryCode::CHE, "LU", "CH-LU"),
    (CountryCode::CHE, "NE", "CH-NE"),
    (CountryCode::CHE, "NW", "CH-NW"),
    (CountryCode::CHE, "OW", "CH-OW"),
    (CountryCode::CHE, "SG", "CH-SG"),
    (CountryCode::CHE, "SH", "CH-SH"),
    (CountryCode::CHE, "SO", "CH-SO"),
    (CountryCode::CHE, "SZ", "CH-SZ"),
    (CountryCode::CHE, "TG", "CH-TG"),
    (CountryCode::CHE, "TI", "CH-TI"),
    (CountryCode::CHE, "UR", "CH-UR"),
    (CountryCode::CHE, "VD", "CH-VD"),
    (CountryCode::CHE, "VS", "CH-VS"),
    (CountryCode::CHE, "ZG", "CH-ZG"),
    (CountryCode::CHE, "ZH", "CH-ZH"),
    (CountryCode::DEU, "BB", "DE-BB"),
    (CountryCode::DEU, "BE", "DE-BE"),
    (CountryCode::DEU, "BW", "DE-BW"),
    (CountryCode::DEU, "BY", "DE-BY"),
    (CountryCode::DEU, "HB", "DE-HB"),
    (CountryCode::DEU, "HE", "DE-HE"),
    (CountryCode::DEU, "HH", "DE-HH"),
    (CountryCode::DEU, "MV", "DE-MV"),
    (CountryCode::DEU, "NI", "DE-NI"),
    (CountryCode::DEU, "NW", "DE-NW"),
    (CountryCode::DEU, "RP", "DE-RP"),
    (CountryCode::DEU, "SH", "DE-SH"),
    (CountryCode::DEU, "SL", "DE-SL"),
    (CountryCode::DEU, "SN", "DE-SN"),
    (CountryCode::DEU, "ST", "DE-ST"),
    (CountryCode::DEU, "TH", "DE-TH"),
    (CountryCode::ESP, "AN", "ES-AN"),
    (CountryCode::ESP, "AR", "ES-AR"),
    (CountryCode::ESP, "AS", "ES-AS"),
    (CountryCode::ESP, "CB", "ES-CB"),
    (CountryCode::ESP, "CE", "ES-CE"),
    (CountryCode::ESP, "CL", "ES-CL"),
    (CountryCode::ESP, "CM", "ES-CM"),
    (CountryCode::ESP, "CN", "ES-CN"),
    (CountryCode::ESP, "CT", "ES-CT"),
    (CountryCode::ESP, "EX", "ES-EX"),
    (CountryCode::ESP, "GA", "ES-GA"),
    (CountryCode::ESP, "IB", "ES-IB"),
    (CountryCode::ESP, "MC", "ES-MC"),
    (CountryCode::ESP, "MD", "ES-MD"),
    (CountryCode::ESP, "ML", "ES-ML"),
    (CountryCode::ESP, "NC", "ES-NC"),
    (CountryCode::ESP, "PV", "ES-PV"),
    (CountryCode::ESP, "RI", "ES-RI"),
    (CountryCode::ESP, "VC", "ES-VC"),
    (CountryCode::FRA, "ARA", "FR-ARA"),
    (CountryCode::FRA, "BFC", "FR-BFC"),
    (CountryCode::FRA, "BRE", "FR-BRE"),
    (CountryCode::FRA, "COR", "FR-20R"),
    (CountryCode::FRA, "CVL", "FR-CVL"),
    (CountryCode::FRA, "GES", "FR-GES"),
    (CountryCode::FRA, "HDF", "FR-HDF"),
    (CountryCode::FRA, "IDF", "FR-IDF"),
    (CountryCode::FRA, "NAQ", "FR-NAQ"),
    (CountryCode::FRA, "NOR", "FR-NOR"),
    (CountryCode::FRA, "OCC", "FR-OCC"),
    (CountryCode::FRA, "PAC", "FR-PAC"),
    (CountryCode::FRA, "PDL", "FR-PDL"),
    (CountryCode::NLD, "DR", "NL-DR"),
    (CountryCode::NLD, "FL", "NL-FL"),
    (CountryCode::NLD, "FR", "NL-FR"),
    (CountryCode::NLD, "GE", "NL-GE"),
    (CountryCode::NLD, "GR", "NL-GR"),
    (CountryCode::NLD, "LI", "NL-LI"),
    (CountryCode::NLD, "NB", "NL-NB"),
    (CountryCode::NLD, "NH", "NL-NH"),
    (CountryCode::NLD, "OV", "NL-OV"),
    (CountryCode::NLD, "UT", "NL-UT"),
    (CountryCode::NLD, "ZE", "NL-ZE"),
    (CountryCode::NLD, "ZH", "NL-ZH"),
    (CountryCode::USA, "AK", "US-AK"),
    (CountryCode::USA, "AL", "US-AL"),
    (CountryCode::USA, "AR", "US-AR"),
    (CountryCode::USA, "AZ", "US-AZ"),
    (CountryCode::USA, "CA", "US-CA"),
    (CountryCode::USA, "CO", "US-CO"),
    (CountryCode::USA, "CT", "US-CT"),
    (CountryCode::USA, "DC", "US-DC"),
    (CountryCode::USA, "DE", "US-DE"),
    (CountryCode::USA, "FL", "US-FL"),
    (CountryCode::USA, "GA", "US-GA"),
    (CountryCode::USA, "HI", "US-HI"),
    (CountryCode::USA, "IA", "US-IA"),
    (CountryCode::USA, "ID", "US-ID"),
    (CountryCode::USA, "IL", "US-IL"),
    (CountryCode::USA, "IN", "US-IN"),
    (CountryCode::USA, "KS", "US-KS"),
    (CountryCode::USA, "KY", "US-KY"),
    (CountryCode::USA, "LA", "US-LA"),
    (CountryCode::USA, "MA", "US-MA"),
    (CountryCode::USA, "MD", "US-MD"),
    (CountryCode::USA, "ME", "US-ME"),
    (CountryCode::USA, "MI", "US-MI"),
    (CountryCode::USA, "MN", "US-MN"),
    (CountryCode::USA, "MO", "US-MO"),
    (CountryCode::USA, "MS", "US-MS"),
    (CountryCode::USA, "MT", "US-MT"),
    (CountryCode::USA, "NC", "US-NC"),
    (CountryCode::USA, "ND", "US-ND"),
    (CountryCode::USA, "NE", "US-NE"),
    (CountryCode::USA, "NH", "US-NH"),
    (CountryCode::USA, "NJ", "US-NJ"),
    (CountryCode::USA, "NM", "US-NM"),
    (CountryCode::USA, "NV", "US-NV"),
    (CountryCode::USA, "NY", "US-NY"),
    (CountryCode::USA, "OH", "US-OH"),
    (CountryCode::USA, "OK", "US-OK"),
    (CountryCode::USA, "OR", "US-OR"),
    (CountryCode::USA, "PA", "US-PA"),
    (CountryCode::USA, "RI", "US-RI"),
    (CountryCode::USA, "SC", "US-SC"),
    (CountryCode::USA, "SD", "US-SD"),
    (CountryCode::USA, "TN", "US-TN"),
    (CountryCode::USA, "TX", "US-TX"),
    (CountryCode::USA, "UT", "US-UT"),
    (CountryCode::USA, "VA", "US-VA"),
    (CountryCode::USA, "VT", "US-VT"),
    (CountryCode::USA, "WA", "US-WA"),
    (CountryCode::USA, "WI", "US-WI"),
    (CountryCode::USA, "WV", "US-WV"),
    (CountryCode::USA, "WY", "US-WY"),
];

/// The ISO subdivision for a reviewed provider region code of the returned country.
pub(crate) fn subdivision(country: CountryCode, code: &str) -> Option<SubdivisionCode> {
    REGION_CODES
        .iter()
        .find(|(c, provider, _)| *c == country && *provider == code)
        .and_then(|(_, _, iso)| SubdivisionCode::new(iso).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn should_map_every_entry_to_a_distinct_subdivision_of_its_country() {
        let mut providers = HashSet::new();
        let mut subdivisions = HashSet::new();
        for (country, provider, iso) in REGION_CODES {
            let code = SubdivisionCode::new(iso).unwrap();
            assert_eq!(*country, code.country(), "{iso}");
            assert!(providers.insert((*country, *provider)), "{provider}");
            assert!(subdivisions.insert(*iso), "{iso}");
        }
    }

    #[test]
    fn should_map_only_reviewed_codes_of_the_returned_country() {
        let iso = |country, code| subdivision(country, code).map(SubdivisionCode::as_str);
        assert_eq!(Some("AT-3"), iso(CountryCode::AUT, "NÖ"));
        assert_eq!(Some("FR-20R"), iso(CountryCode::FRA, "COR"));
        assert_eq!(Some("CA-BC"), iso(CountryCode::CAN, "BC"));
        assert_eq!(None, iso(CountryCode::USA, "BY"));
        assert_eq!(None, iso(CountryCode::GBR, "ENG"));
        assert_eq!(None, iso(CountryCode::JPN, "13"));
        assert_eq!(None, iso(CountryCode::DEU, "by"));
    }
}
