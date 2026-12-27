use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use smol_str::SmolStr;
use thiserror::Error;

use crate::error::LocalizedError;

const _: () = assert!(std::mem::size_of::<EvmAddress>() == 20);
const _: () = assert!(std::mem::size_of::<SolanaAddress>() == 32);
const _: () = assert!(std::mem::size_of::<EvmTxHash>() == 32);
const _: () = assert!(std::mem::size_of::<WalletAddress>() == 33);
const _: () = assert!(std::mem::size_of::<Option<WalletAddress>>() == 33);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum AddressError {
    #[error("invalid ethereum address")]
    InvalidEvmAddress,
    #[error("invalid solana address")]
    InvalidSolanaAddress,
    #[error("invalid ethereum transaction hash")]
    InvalidEvmTxHash,
}

impl LocalizedError for AddressError {
    fn i18n_key(&self) -> &'static str {
        match self {
            Self::InvalidEvmAddress => "error.address.invalid_evm",
            Self::InvalidSolanaAddress => "error.address.invalid_solana",
            Self::InvalidEvmTxHash => "error.address.invalid_evm_tx_hash",
        }
    }
}

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EvmAddress([u8; 20]);

impl EvmAddress {
    pub fn parse(raw: &str) -> Result<Self, AddressError> {
        let Some(hex_str) = raw.strip_prefix("0x") else {
            return Err(AddressError::InvalidEvmAddress);
        };
        if hex_str.len() != 40 || hex_str.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err(AddressError::InvalidEvmAddress);
        }
        let mut out = [0u8; 20];
        const_hex::decode_to_slice(hex_str, &mut out)
            .map_err(|_| AddressError::InvalidEvmAddress)?;
        Ok(Self(out))
    }

    pub fn parse_case_insensitive(raw: &str) -> Result<Self, AddressError> {
        let trimmed = raw.trim_ascii();
        let Some(hex_str) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        else {
            return Err(AddressError::InvalidEvmAddress);
        };
        let mut out = [0u8; 20];
        const_hex::decode_to_slice(hex_str, &mut out)
            .map_err(|_| AddressError::InvalidEvmAddress)?;
        Ok(Self(out))
    }

    pub const fn from_bytes(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 20] {
        &self.0
    }

    pub fn encode_hex_buf(&self) -> [u8; 42] {
        let mut buf = [0u8; 42];
        buf[0] = b'0';
        buf[1] = b'x';
        let _ = const_hex::encode_to_slice(self.0, &mut buf[2..]);
        buf
    }

    pub fn to_hex(&self) -> SmolStr {
        let buf = self.encode_hex_buf();
        let s = std::str::from_utf8(&buf).unwrap_or("");
        SmolStr::new(s)
    }
}

impl fmt::Debug for EvmAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let buf = self.encode_hex_buf();
        f.write_str(std::str::from_utf8(&buf).unwrap_or(""))
    }
}

impl fmt::Display for EvmAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let buf = self.encode_hex_buf();
        f.write_str(std::str::from_utf8(&buf).unwrap_or(""))
    }
}

impl Serialize for EvmAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let buf = self.encode_hex_buf();
        serializer.serialize_str(std::str::from_utf8(&buf).unwrap_or(""))
    }
}

struct EvmAddressVisitor;

impl de::Visitor<'_> for EvmAddressVisitor {
    type Value = EvmAddress;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a canonical lowercase 0x-prefixed 20-byte hex ethereum address")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        EvmAddress::parse(v).map_err(E::custom)
    }
}

impl<'de> Deserialize<'de> for EvmAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(EvmAddressVisitor)
    }
}

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SolanaAddress([u8; 32]);

impl SolanaAddress {
    pub fn parse(raw: &str) -> Result<Self, AddressError> {
        if !(32..=44).contains(&raw.len()) {
            return Err(AddressError::InvalidSolanaAddress);
        }
        let mut out = [0u8; 32];
        let written = bs58::decode(raw)
            .onto(&mut out)
            .map_err(|_| AddressError::InvalidSolanaAddress)?;
        if written != 32 {
            return Err(AddressError::InvalidSolanaAddress);
        }
        Ok(Self(out))
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn encode_base58_buf(&self) -> ([u8; 44], usize) {
        let mut buf = [0u8; 44];
        let len = bs58::encode(self.0).onto(&mut buf[..]).unwrap_or(0);
        (buf, len)
    }

    pub fn to_base58(&self) -> SmolStr {
        let (buf, len) = self.encode_base58_buf();
        let s = std::str::from_utf8(&buf[..len]).unwrap_or("");
        SmolStr::new(s)
    }
}

impl fmt::Debug for SolanaAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (buf, len) = self.encode_base58_buf();
        f.write_str(std::str::from_utf8(&buf[..len]).unwrap_or(""))
    }
}

impl fmt::Display for SolanaAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (buf, len) = self.encode_base58_buf();
        f.write_str(std::str::from_utf8(&buf[..len]).unwrap_or(""))
    }
}

impl Serialize for SolanaAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (buf, len) = self.encode_base58_buf();
        serializer.serialize_str(std::str::from_utf8(&buf[..len]).unwrap_or(""))
    }
}

struct SolanaAddressVisitor;

impl de::Visitor<'_> for SolanaAddressVisitor {
    type Value = SolanaAddress;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a canonical base58-encoded 32-byte solana address")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        SolanaAddress::parse(v).map_err(E::custom)
    }
}

impl<'de> Deserialize<'de> for SolanaAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(SolanaAddressVisitor)
    }
}

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EvmTxHash([u8; 32]);

impl EvmTxHash {
    pub const ZERO: Self = Self([0u8; 32]);

    pub fn parse(raw: &str) -> Result<Self, AddressError> {
        let Some(hex_str) = raw.strip_prefix("0x") else {
            return Err(AddressError::InvalidEvmTxHash);
        };
        if hex_str.len() != 64 || hex_str.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err(AddressError::InvalidEvmTxHash);
        }
        let mut out = [0u8; 32];
        const_hex::decode_to_slice(hex_str, &mut out)
            .map_err(|_| AddressError::InvalidEvmTxHash)?;
        Ok(Self(out))
    }

    pub fn parse_case_insensitive(raw: &str) -> Result<Self, AddressError> {
        let trimmed = raw.trim_ascii();
        let Some(hex_str) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        else {
            return Err(AddressError::InvalidEvmTxHash);
        };
        let mut out = [0u8; 32];
        const_hex::decode_to_slice(hex_str, &mut out)
            .map_err(|_| AddressError::InvalidEvmTxHash)?;
        Ok(Self(out))
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn encode_hex_buf(&self) -> [u8; 66] {
        let mut buf = [0u8; 66];
        buf[0] = b'0';
        buf[1] = b'x';
        let _ = const_hex::encode_to_slice(self.0, &mut buf[2..]);
        buf
    }

    pub fn to_hex(&self) -> SmolStr {
        let buf = self.encode_hex_buf();
        SmolStr::new(std::str::from_utf8(&buf).unwrap_or(""))
    }
}

impl fmt::Debug for EvmTxHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let buf = self.encode_hex_buf();
        f.write_str(std::str::from_utf8(&buf).unwrap_or(""))
    }
}

impl fmt::Display for EvmTxHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let buf = self.encode_hex_buf();
        f.write_str(std::str::from_utf8(&buf).unwrap_or(""))
    }
}

impl Serialize for EvmTxHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let buf = self.encode_hex_buf();
        serializer.serialize_str(std::str::from_utf8(&buf).unwrap_or(""))
    }
}

struct EvmTxHashVisitor;

impl de::Visitor<'_> for EvmTxHashVisitor {
    type Value = EvmTxHash;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a canonical lowercase 0x-prefixed 32-byte hex transaction hash")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        EvmTxHash::parse(v).map_err(E::custom)
    }
}

impl<'de> Deserialize<'de> for EvmTxHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(EvmTxHashVisitor)
    }
}

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum WalletAddress {
    Evm(EvmAddress),
    Solana(SolanaAddress),
}

impl WalletAddress {
    pub fn parse_evm(raw: &str) -> Result<Self, AddressError> {
        EvmAddress::parse(raw).map(Self::Evm)
    }

    pub fn parse_evm_case_insensitive(raw: &str) -> Result<Self, AddressError> {
        EvmAddress::parse_case_insensitive(raw).map(Self::Evm)
    }

    pub fn parse_solana(raw: &str) -> Result<Self, AddressError> {
        SolanaAddress::parse(raw).map(Self::Solana)
    }

    pub const fn as_evm(self) -> Option<EvmAddress> {
        match self {
            Self::Evm(addr) => Some(addr),
            Self::Solana(_) => None,
        }
    }

    pub const fn as_solana(self) -> Option<SolanaAddress> {
        match self {
            Self::Solana(addr) => Some(addr),
            Self::Evm(_) => None,
        }
    }

    pub fn to_smol_str(&self) -> SmolStr {
        match self {
            Self::Evm(addr) => addr.to_hex(),
            Self::Solana(addr) => addr.to_base58(),
        }
    }
}

impl fmt::Debug for WalletAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Evm(addr) => fmt::Debug::fmt(addr, f),
            Self::Solana(addr) => fmt::Debug::fmt(addr, f),
        }
    }
}

impl fmt::Display for WalletAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Evm(addr) => fmt::Display::fmt(addr, f),
            Self::Solana(addr) => fmt::Display::fmt(addr, f),
        }
    }
}

impl Serialize for WalletAddress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Evm(addr) => addr.serialize(serializer),
            Self::Solana(addr) => addr.serialize(serializer),
        }
    }
}

struct WalletAddressVisitor;

impl de::Visitor<'_> for WalletAddressVisitor {
    type Value = WalletAddress;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a canonical ethereum or solana wallet address")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
        if v.starts_with("0x") {
            WalletAddress::parse_evm(v).map_err(E::custom)
        } else {
            WalletAddress::parse_solana(v).map_err(E::custom)
        }
    }
}

impl<'de> Deserialize<'de> for WalletAddress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(WalletAddressVisitor)
    }
}
