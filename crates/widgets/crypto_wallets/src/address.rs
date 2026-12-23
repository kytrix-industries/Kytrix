use std::fmt;

use ahash::AHashSet;
use data_core::address::{EvmAddress, SolanaAddress};
use kytrix_model::domains::WalletChain;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use smol_str::{SmolStr, format_smolstr};
use thiserror::Error;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WalletKey {
    pub chain: WalletChain,
    pub address: SmolStr,
}

impl WalletKey {
    pub fn new(chain: WalletChain, address: SmolStr) -> Self {
        Self { chain, address }
    }

    pub fn parse_auto(raw: &str) -> Result<Self, AddressParseError> {
        detect_and_canonicalize(raw)
    }

    pub fn parse_for_chain(chain: WalletChain, raw: &str) -> Result<Self, AddressParseError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(AddressParseError::Empty);
        }
        match chain {
            WalletChain::Ethereum => {
                if !trimmed.starts_with("0x") && !trimmed.starts_with("0X") {
                    return Err(AddressParseError::InvalidFormat);
                }
                let evm = EvmAddress::parse_case_insensitive(trimmed)
                    .map_err(|_| AddressParseError::InvalidFormat)?;
                Ok(Self {
                    chain: WalletChain::Ethereum,
                    address: evm.to_hex(),
                })
            }
            WalletChain::Solana => {
                let sol =
                    SolanaAddress::parse(trimmed).map_err(|_| AddressParseError::InvalidFormat)?;
                let canonical = sol.to_base58();
                if canonical.as_str() != trimmed {
                    return Err(AddressParseError::InvalidFormat);
                }
                Ok(Self {
                    chain: WalletChain::Solana,
                    address: canonical,
                })
            }
        }
    }

    pub fn parse_prefixed_or_auto(raw: &str) -> Result<Self, AddressParseError> {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix("eth:") {
            return Self::parse_for_chain(WalletChain::Ethereum, rest);
        }
        if let Some(rest) = trimmed.strip_prefix("sol:") {
            return Self::parse_for_chain(WalletChain::Solana, rest);
        }
        Self::parse_auto(trimmed)
    }

    pub fn encoded_key(&self) -> SmolStr {
        let prefix = match self.chain {
            WalletChain::Ethereum => "eth",
            WalletChain::Solana => "sol",
        };
        format_smolstr!("{prefix}:{}", self.address)
    }

    pub fn short_address(&self) -> SmolStr {
        format_short_address(self.address.as_str())
    }
}

impl fmt::Display for WalletKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let prefix = match self.chain {
            WalletChain::Ethereum => "eth",
            WalletChain::Solana => "sol",
        };
        write!(f, "{prefix}:{}", self.address)
    }
}

impl Serialize for WalletKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.encoded_key().as_str())
    }
}

impl<'de> Deserialize<'de> for WalletKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = SmolStr::deserialize(deserializer)?;
        Self::parse_prefixed_or_auto(raw.as_str())
            .map_err(|err| D::Error::custom(format_smolstr!("{err}")))
    }
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum AddressParseError {
    #[error("wallet address is empty")]
    Empty,
    #[error("wallet address format is invalid")]
    InvalidFormat,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchLineError {
    pub line: usize,
    pub raw: SmolStr,
    pub error: AddressParseError,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BatchParseResult {
    pub valid: Vec<WalletKey>,
    pub invalid_lines: Vec<BatchLineError>,
    pub duplicates_skipped: usize,
}

pub fn detect_and_canonicalize(raw: &str) -> Result<WalletKey, AddressParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AddressParseError::Empty);
    }
    if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
        let evm = EvmAddress::parse_case_insensitive(trimmed)
            .map_err(|_| AddressParseError::InvalidFormat)?;
        return Ok(WalletKey {
            chain: WalletChain::Ethereum,
            address: evm.to_hex(),
        });
    }
    let sol = SolanaAddress::parse(trimmed).map_err(|_| AddressParseError::InvalidFormat)?;
    let canonical = sol.to_base58();
    if canonical.as_str() != trimmed {
        return Err(AddressParseError::InvalidFormat);
    }
    Ok(WalletKey {
        chain: WalletChain::Solana,
        address: canonical,
    })
}

pub fn detect_chain_hint(raw: &str) -> Option<WalletChain> {
    let mut detected: Option<WalletChain> = None;
    for part in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let maybe_chain = if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
            if trimmed.len() != 42 {
                continue;
            }
            if detected == Some(WalletChain::Ethereum) {
                if EvmAddress::parse_case_insensitive(trimmed).is_ok() {
                    Some(WalletChain::Ethereum)
                } else {
                    None
                }
            } else {
                EvmAddress::parse_case_insensitive(trimmed)
                    .ok()
                    .map(|_| WalletChain::Ethereum)
            }
        } else {
            if !(32..=44).contains(&trimmed.len()) {
                continue;
            }
            SolanaAddress::parse(trimmed)
                .ok()
                .filter(|sol| sol.to_base58().as_str() == trimmed)
                .map(|_| WalletChain::Solana)
        };
        let Some(chain) = maybe_chain else {
            continue;
        };
        match detected {
            None => detected = Some(chain),
            Some(prev) if prev == chain => {}
            Some(_) => return None,
        }
    }
    detected
}

pub fn parse_batch_addresses(raw: &str) -> BatchParseResult {
    let mut result = BatchParseResult::default();
    let mut seen: AHashSet<WalletKey> = AHashSet::new();
    for (line_idx, line) in raw.lines().enumerate() {
        let line_no = line_idx + 1;
        for token in line.split(|c: char| c == ',' || c.is_whitespace()) {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            match detect_and_canonicalize(trimmed) {
                Ok(key) => {
                    if seen.insert(key.clone()) {
                        result.valid.push(key);
                    } else {
                        result.duplicates_skipped += 1;
                    }
                }
                Err(error) => {
                    result.invalid_lines.push(BatchLineError {
                        line: line_no,
                        raw: SmolStr::new(trimmed),
                        error,
                    });
                }
            }
        }
    }
    result
}

pub fn format_short_address(address: &str) -> SmolStr {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return SmolStr::new_static("--");
    }
    if trimmed.is_ascii() {
        let len = trimmed.len();
        if len <= 12 {
            return SmolStr::new(trimmed);
        }
        let prefix_len = if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
            6
        } else {
            4
        };
        let suffix_start = len.saturating_sub(4);
        return format_smolstr!("{}…{}", &trimmed[..prefix_len], &trimmed[suffix_start..]);
    }
    let count = trimmed.chars().count();
    if count <= 12 {
        return SmolStr::new(trimmed);
    }
    let head: String = trimmed.chars().take(4).collect();
    let tail: String = trimmed.chars().skip(count.saturating_sub(4)).collect();
    format_smolstr!("{head}…{tail}")
}
