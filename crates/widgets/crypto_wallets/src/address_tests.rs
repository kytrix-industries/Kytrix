use kytrix_model::domains::WalletChain;

use crate::address::{
    AddressParseError, WalletKey, detect_and_canonicalize, detect_chain_hint, format_short_address,
    parse_batch_addresses,
};

#[test]
fn detects_evm_case_insensitive_and_lowercases_hex() {
    let raw = "  0XAbCdEf0123456789AbCdEf0123456789AbCdEf01  ";
    let key = detect_and_canonicalize(raw).expect("valid evm");
    assert_eq!(key.chain, WalletChain::Ethereum);
    assert_eq!(
        key.address.as_str(),
        "0xabcdef0123456789abcdef0123456789abcdef01"
    );
}

#[test]
fn detects_canonical_solana_base58_and_rejects_non_canonical() {
    let sol = "11111111111111111111111111111111";
    let key = detect_and_canonicalize(sol).expect("valid sol");
    assert_eq!(key.chain, WalletChain::Solana);
    assert_eq!(key.address.as_str(), sol);

    let err = detect_and_canonicalize("0OIl").expect_err("invalid base58");
    assert_eq!(err, AddressParseError::InvalidFormat);
    let empty_err = detect_and_canonicalize("   ").expect_err("empty");
    assert_eq!(empty_err, AddressParseError::Empty);
}

#[test]
fn parse_batch_addresses_dedups_and_reports_per_line_errors() {
    let input = "0xAbCdEf0123456789AbCdEf0123456789AbCdEf01\n\
                 bad_addr_line_2\n\
                 11111111111111111111111111111111, 0xabcdef0123456789abcdef0123456789abcdef01\n\
                 So11111111111111111111111111111111111111112, bad_line_4";
    let res = parse_batch_addresses(input);
    assert_eq!(res.valid.len(), 3);
    assert_eq!(res.duplicates_skipped, 1);
    assert_eq!(res.valid[0].chain, WalletChain::Ethereum);
    assert_eq!(res.valid[1].chain, WalletChain::Solana);
    assert_eq!(res.valid[2].chain, WalletChain::Solana);
    assert_eq!(res.invalid_lines.len(), 2);
    assert_eq!(res.invalid_lines[0].line, 2);
    assert_eq!(res.invalid_lines[1].line, 4);
}

#[test]
fn wallet_key_serde_round_trip() {
    let eth = WalletKey::parse_auto("0x000000000000000000000000000000000000dead").unwrap();
    let json = serde_json::to_string(&eth).unwrap();
    assert_eq!(json, "\"eth:0x000000000000000000000000000000000000dead\"");
    let decoded: WalletKey = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, eth);

    let sol = WalletKey::parse_auto("So11111111111111111111111111111111111111112").unwrap();
    let sol_json = serde_json::to_string(&sol).unwrap();
    assert_eq!(
        sol_json,
        "\"sol:So11111111111111111111111111111111111111112\""
    );
    let decoded_sol: WalletKey = serde_json::from_str(&sol_json).unwrap();
    assert_eq!(decoded_sol, sol);
}

#[test]
fn format_short_address_and_chain_hint() {
    assert_eq!(format_short_address("").as_str(), "--");
    assert_eq!(
        format_short_address("0x1234567890abcdef1234567890abcdef1234abcd").as_str(),
        "0x1234…abcd"
    );
    assert_eq!(
        format_short_address("So11111111111111111111111111111111111111112").as_str(),
        "So11…1112"
    );
    assert_eq!(
        detect_chain_hint("0x1111111111111111111111111111111111111111"),
        Some(WalletChain::Ethereum)
    );
    assert_eq!(
        detect_chain_hint("11111111111111111111111111111111"),
        Some(WalletChain::Solana)
    );
    assert_eq!(
        detect_chain_hint(
            "0x1111111111111111111111111111111111111111\n11111111111111111111111111111111"
        ),
        None
    );
}
