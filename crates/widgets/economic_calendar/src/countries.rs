use smol_str::SmolStr;

pub const MAX_COUNTRY_BITSET_BITS: usize = 256;
pub const STATIC_COUNTRY_COUNT: usize = 45;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CountryMeta {
    pub code: &'static str,
    pub code_lower: &'static str,
    pub currency: &'static str,
    pub currency_lower: &'static str,
    pub i18n_key: &'static str,
    pub aliases_lower: &'static str,
}

pub const COUNTRIES: [CountryMeta; STATIC_COUNTRY_COUNT] = [
    CountryMeta {
        code: "AE",
        code_lower: "ae",
        currency: "AED",
        currency_lower: "aed",
        i18n_key: "widget.economic_calendar.country_name.ae",
        aliases_lower: "united arab emirates uae dubai",
    },
    CountryMeta {
        code: "AR",
        code_lower: "ar",
        currency: "ARS",
        currency_lower: "ars",
        i18n_key: "widget.economic_calendar.country_name.ar",
        aliases_lower: "argentina",
    },
    CountryMeta {
        code: "AT",
        code_lower: "at",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.at",
        aliases_lower: "austria",
    },
    CountryMeta {
        code: "AU",
        code_lower: "au",
        currency: "AUD",
        currency_lower: "aud",
        i18n_key: "widget.economic_calendar.country_name.au",
        aliases_lower: "australia aussie rba",
    },
    CountryMeta {
        code: "BE",
        code_lower: "be",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.be",
        aliases_lower: "belgium",
    },
    CountryMeta {
        code: "BR",
        code_lower: "br",
        currency: "BRL",
        currency_lower: "brl",
        i18n_key: "widget.economic_calendar.country_name.br",
        aliases_lower: "brazil bcb",
    },
    CountryMeta {
        code: "CA",
        code_lower: "ca",
        currency: "CAD",
        currency_lower: "cad",
        i18n_key: "widget.economic_calendar.country_name.ca",
        aliases_lower: "canada boc loonie",
    },
    CountryMeta {
        code: "CH",
        code_lower: "ch",
        currency: "CHF",
        currency_lower: "chf",
        i18n_key: "widget.economic_calendar.country_name.ch",
        aliases_lower: "switzerland swiss snb",
    },
    CountryMeta {
        code: "CL",
        code_lower: "cl",
        currency: "CLP",
        currency_lower: "clp",
        i18n_key: "widget.economic_calendar.country_name.cl",
        aliases_lower: "chile",
    },
    CountryMeta {
        code: "CN",
        code_lower: "cn",
        currency: "CNY",
        currency_lower: "cny",
        i18n_key: "widget.economic_calendar.country_name.cn",
        aliases_lower: "china pboc cnh rmb",
    },
    CountryMeta {
        code: "CO",
        code_lower: "co",
        currency: "COP",
        currency_lower: "cop",
        i18n_key: "widget.economic_calendar.country_name.co",
        aliases_lower: "colombia",
    },
    CountryMeta {
        code: "CZ",
        code_lower: "cz",
        currency: "CZK",
        currency_lower: "czk",
        i18n_key: "widget.economic_calendar.country_name.cz",
        aliases_lower: "czech republic czechia cnb",
    },
    CountryMeta {
        code: "DE",
        code_lower: "de",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.de",
        aliases_lower: "germany german bundesbank ifo zew",
    },
    CountryMeta {
        code: "ES",
        code_lower: "es",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.es",
        aliases_lower: "spain spanish",
    },
    CountryMeta {
        code: "EU",
        code_lower: "eu",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.eu",
        aliases_lower: "eurozone euro area europe emu ecb",
    },
    CountryMeta {
        code: "FR",
        code_lower: "fr",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.fr",
        aliases_lower: "france french",
    },
    CountryMeta {
        code: "GB",
        code_lower: "gb",
        currency: "GBP",
        currency_lower: "gbp",
        i18n_key: "widget.economic_calendar.country_name.gb",
        aliases_lower: "united kingdom uk britain boe sterling",
    },
    CountryMeta {
        code: "HK",
        code_lower: "hk",
        currency: "HKD",
        currency_lower: "hkd",
        i18n_key: "widget.economic_calendar.country_name.hk",
        aliases_lower: "hong kong hkma",
    },
    CountryMeta {
        code: "HU",
        code_lower: "hu",
        currency: "HUF",
        currency_lower: "huf",
        i18n_key: "widget.economic_calendar.country_name.hu",
        aliases_lower: "hungary",
    },
    CountryMeta {
        code: "ID",
        code_lower: "id",
        currency: "IDR",
        currency_lower: "idr",
        i18n_key: "widget.economic_calendar.country_name.id",
        aliases_lower: "indonesia",
    },
    CountryMeta {
        code: "IE",
        code_lower: "ie",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.ie",
        aliases_lower: "ireland",
    },
    CountryMeta {
        code: "IL",
        code_lower: "il",
        currency: "ILS",
        currency_lower: "ils",
        i18n_key: "widget.economic_calendar.country_name.il",
        aliases_lower: "israel",
    },
    CountryMeta {
        code: "IN",
        code_lower: "in",
        currency: "INR",
        currency_lower: "inr",
        i18n_key: "widget.economic_calendar.country_name.in",
        aliases_lower: "india rbi",
    },
    CountryMeta {
        code: "IT",
        code_lower: "it",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.it",
        aliases_lower: "italy italian",
    },
    CountryMeta {
        code: "JP",
        code_lower: "jp",
        currency: "JPY",
        currency_lower: "jpy",
        i18n_key: "widget.economic_calendar.country_name.jp",
        aliases_lower: "japan boj yen tankan",
    },
    CountryMeta {
        code: "KR",
        code_lower: "kr",
        currency: "KRW",
        currency_lower: "krw",
        i18n_key: "widget.economic_calendar.country_name.kr",
        aliases_lower: "south korea korea bok",
    },
    CountryMeta {
        code: "MX",
        code_lower: "mx",
        currency: "MXN",
        currency_lower: "mxn",
        i18n_key: "widget.economic_calendar.country_name.mx",
        aliases_lower: "mexico banxico",
    },
    CountryMeta {
        code: "MY",
        code_lower: "my",
        currency: "MYR",
        currency_lower: "myr",
        i18n_key: "widget.economic_calendar.country_name.my",
        aliases_lower: "malaysia",
    },
    CountryMeta {
        code: "NL",
        code_lower: "nl",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.nl",
        aliases_lower: "netherlands dutch",
    },
    CountryMeta {
        code: "NO",
        code_lower: "no",
        currency: "NOK",
        currency_lower: "nok",
        i18n_key: "widget.economic_calendar.country_name.no",
        aliases_lower: "norway norges",
    },
    CountryMeta {
        code: "NZ",
        code_lower: "nz",
        currency: "NZD",
        currency_lower: "nzd",
        i18n_key: "widget.economic_calendar.country_name.nz",
        aliases_lower: "new zealand kiwi rbnz",
    },
    CountryMeta {
        code: "PE",
        code_lower: "pe",
        currency: "PEN",
        currency_lower: "pen",
        i18n_key: "widget.economic_calendar.country_name.pe",
        aliases_lower: "peru",
    },
    CountryMeta {
        code: "PH",
        code_lower: "ph",
        currency: "PHP",
        currency_lower: "php",
        i18n_key: "widget.economic_calendar.country_name.ph",
        aliases_lower: "philippines",
    },
    CountryMeta {
        code: "PL",
        code_lower: "pl",
        currency: "PLN",
        currency_lower: "pln",
        i18n_key: "widget.economic_calendar.country_name.pl",
        aliases_lower: "poland nbp",
    },
    CountryMeta {
        code: "PT",
        code_lower: "pt",
        currency: "EUR",
        currency_lower: "eur",
        i18n_key: "widget.economic_calendar.country_name.pt",
        aliases_lower: "portugal",
    },
    CountryMeta {
        code: "RU",
        code_lower: "ru",
        currency: "RUB",
        currency_lower: "rub",
        i18n_key: "widget.economic_calendar.country_name.ru",
        aliases_lower: "russia cbr",
    },
    CountryMeta {
        code: "SA",
        code_lower: "sa",
        currency: "SAR",
        currency_lower: "sar",
        i18n_key: "widget.economic_calendar.country_name.sa",
        aliases_lower: "saudi arabia sama",
    },
    CountryMeta {
        code: "SE",
        code_lower: "se",
        currency: "SEK",
        currency_lower: "sek",
        i18n_key: "widget.economic_calendar.country_name.se",
        aliases_lower: "sweden riksbank",
    },
    CountryMeta {
        code: "SG",
        code_lower: "sg",
        currency: "SGD",
        currency_lower: "sgd",
        i18n_key: "widget.economic_calendar.country_name.sg",
        aliases_lower: "singapore mas",
    },
    CountryMeta {
        code: "TH",
        code_lower: "th",
        currency: "THB",
        currency_lower: "thb",
        i18n_key: "widget.economic_calendar.country_name.th",
        aliases_lower: "thailand bot",
    },
    CountryMeta {
        code: "TR",
        code_lower: "tr",
        currency: "TRY",
        currency_lower: "try",
        i18n_key: "widget.economic_calendar.country_name.tr",
        aliases_lower: "turkey turkiye cbrt",
    },
    CountryMeta {
        code: "TW",
        code_lower: "tw",
        currency: "TWD",
        currency_lower: "twd",
        i18n_key: "widget.economic_calendar.country_name.tw",
        aliases_lower: "taiwan cbc",
    },
    CountryMeta {
        code: "UK",
        code_lower: "uk",
        currency: "GBP",
        currency_lower: "gbp",
        i18n_key: "widget.economic_calendar.country_name.uk",
        aliases_lower: "united kingdom gb britain boe sterling",
    },
    CountryMeta {
        code: "US",
        code_lower: "us",
        currency: "USD",
        currency_lower: "usd",
        i18n_key: "widget.economic_calendar.country_name.us",
        aliases_lower: "united states usa america fed fomc",
    },
    CountryMeta {
        code: "ZA",
        code_lower: "za",
        currency: "ZAR",
        currency_lower: "zar",
        i18n_key: "widget.economic_calendar.country_name.za",
        aliases_lower: "south africa sarb",
    },
];

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RegionPreset {
    MajorEconomies,
    G7,
    Americas,
    Europe,
    AsiaPacific,
    UsOnly,
}

impl RegionPreset {
    pub const ALL: [Self; 6] = [
        Self::MajorEconomies,
        Self::G7,
        Self::Americas,
        Self::Europe,
        Self::AsiaPacific,
        Self::UsOnly,
    ];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::MajorEconomies => "widget.economic_calendar.major_economies",
            Self::G7 => "widget.economic_calendar.g7",
            Self::Americas => "widget.economic_calendar.americas",
            Self::Europe => "widget.economic_calendar.europe",
            Self::AsiaPacific => "widget.economic_calendar.asia_pacific",
            Self::UsOnly => "widget.economic_calendar.us_only",
        }
    }

    pub const fn codes(self) -> &'static [&'static str] {
        match self {
            Self::MajorEconomies => &[
                "AU", "CA", "CH", "CN", "DE", "EU", "FR", "GB", "JP", "NZ", "UK", "US",
            ],
            Self::G7 => &["CA", "DE", "FR", "GB", "IT", "JP", "UK", "US"],
            Self::Americas => &["AR", "BR", "CA", "CL", "CO", "MX", "PE", "US"],
            Self::Europe => &[
                "AT", "BE", "CH", "CZ", "DE", "ES", "EU", "FR", "GB", "HU", "IE", "IT", "NL", "NO",
                "PL", "PT", "RU", "SE", "TR", "UK",
            ],
            Self::AsiaPacific => &[
                "AU", "CN", "HK", "ID", "IN", "JP", "KR", "MY", "NZ", "PH", "SG", "TH", "TW",
            ],
            Self::UsOnly => &["US"],
        }
    }
}

pub fn lookup_country_index_bytes(raw: &[u8]) -> Option<u16> {
    let trimmed = raw.trim_ascii();
    if trimmed.is_empty() || trimmed.len() > 8 || !trimmed.is_ascii() {
        return None;
    }
    let mut upper_buf = [0u8; 8];
    for (dst, &src) in upper_buf.iter_mut().zip(trimmed) {
        *dst = src.to_ascii_uppercase();
    }
    let needle = &upper_buf[..trimmed.len()];
    COUNTRIES
        .binary_search_by(|entry| entry.code.as_bytes().cmp(needle))
        .ok()
        .map(|idx| idx as u16)
}

pub fn lookup_country_index(code: &str) -> Option<u16> {
    lookup_country_index_bytes(code.trim().as_bytes())
}

pub fn lookup_country(code: &str) -> Option<&'static CountryMeta> {
    lookup_country_index(code).map(|idx| &COUNTRIES[usize::from(idx)])
}

pub fn country_i18n_key(code: &str) -> Option<&'static str> {
    lookup_country(code).map(|meta| meta.i18n_key)
}

pub fn default_currency_for_country(code: &str) -> Option<&'static str> {
    lookup_country(code).map(|meta| meta.currency)
}

pub fn country_matches_query_lower(meta: &CountryMeta, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    meta.code_lower.contains(query_lower)
        || meta.currency_lower.contains(query_lower)
        || meta.aliases_lower.contains(query_lower)
}

pub fn normalize_country_code(raw: &str) -> SmolStr {
    SmolStr::new(raw.trim().to_ascii_uppercase())
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CountryBitset([u64; 4]);

impl CountryBitset {
    pub const EMPTY: Self = Self([0; 4]);
    pub const ALL: Self = Self([u64::MAX; 4]);

    pub const fn set(&mut self, index: u16) {
        let idx = index as usize;
        if idx < MAX_COUNTRY_BITSET_BITS {
            self.0[idx >> 6] |= 1u64 << (idx & 63);
        }
    }

    pub const fn contains(self, index: u16) -> bool {
        let idx = index as usize;
        if idx < MAX_COUNTRY_BITSET_BITS {
            (self.0[idx >> 6] & (1u64 << (idx & 63))) != 0
        } else {
            false
        }
    }

    pub const fn is_empty(self) -> bool {
        self.0[0] == 0 && self.0[1] == 0 && self.0[2] == 0 && self.0[3] == 0
    }

    pub fn from_static_codes(codes: &[SmolStr]) -> Self {
        let mut set = Self::EMPTY;
        for code in codes {
            if let Some(idx) = lookup_country_index(code.as_str()) {
                set.set(idx);
            }
        }
        set
    }
}
