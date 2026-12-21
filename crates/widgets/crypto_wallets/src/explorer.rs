use kytrix_model::domains::WalletChain;
use smol_str::{SmolStr, format_smolstr};

use crate::config::{EthExplorer, SolExplorer};

pub fn tx_explorer_label_key(
    eth_explorer: EthExplorer,
    sol_explorer: SolExplorer,
    chain: WalletChain,
) -> &'static str {
    match chain {
        WalletChain::Ethereum => match eth_explorer {
            EthExplorer::Etherscan | EthExplorer::DeBank => EthExplorer::Etherscan.label_key(),
            EthExplorer::Arkham => EthExplorer::Arkham.label_key(),
            EthExplorer::Blockscout => EthExplorer::Blockscout.label_key(),
        },
        WalletChain::Solana => match sol_explorer {
            SolExplorer::Solscan | SolExplorer::Birdeye | SolExplorer::Gmgn => {
                SolExplorer::Solscan.label_key()
            }
            SolExplorer::Arkham => SolExplorer::Arkham.label_key(),
        },
    }
}

pub fn token_explorer_label_key(
    eth_explorer: EthExplorer,
    sol_explorer: SolExplorer,
    chain: WalletChain,
) -> &'static str {
    match chain {
        WalletChain::Ethereum => eth_explorer.label_key(),
        WalletChain::Solana => sol_explorer.label_key(),
    }
}

pub fn tx_url(
    eth_explorer: EthExplorer,
    sol_explorer: SolExplorer,
    chain: WalletChain,
    tx_hash: &str,
) -> SmolStr {
    match chain {
        WalletChain::Ethereum => match eth_explorer {
            EthExplorer::Etherscan | EthExplorer::DeBank => {
                format_smolstr!("https://etherscan.io/tx/{tx_hash}")
            }
            EthExplorer::Arkham => format_smolstr!("https://intel.arkm.com/explorer/tx/{tx_hash}"),
            EthExplorer::Blockscout => format_smolstr!("https://eth.blockscout.com/tx/{tx_hash}"),
        },
        WalletChain::Solana => match sol_explorer {
            SolExplorer::Solscan | SolExplorer::Birdeye | SolExplorer::Gmgn => {
                format_smolstr!("https://solscan.io/tx/{tx_hash}")
            }
            SolExplorer::Arkham => format_smolstr!("https://intel.arkm.com/explorer/tx/{tx_hash}"),
        },
    }
}

pub fn address_url(
    eth_explorer: EthExplorer,
    sol_explorer: SolExplorer,
    chain: WalletChain,
    address: &str,
) -> SmolStr {
    match chain {
        WalletChain::Ethereum => match eth_explorer {
            EthExplorer::Etherscan => format_smolstr!("https://etherscan.io/address/{address}"),
            EthExplorer::Arkham => {
                format_smolstr!("https://intel.arkm.com/explorer/address/{address}")
            }
            EthExplorer::DeBank => format_smolstr!("https://debank.com/profile/{address}"),
            EthExplorer::Blockscout => {
                format_smolstr!("https://eth.blockscout.com/address/{address}")
            }
        },
        WalletChain::Solana => match sol_explorer {
            SolExplorer::Solscan => format_smolstr!("https://solscan.io/account/{address}"),
            SolExplorer::Arkham => {
                format_smolstr!("https://intel.arkm.com/explorer/address/{address}")
            }
            SolExplorer::Birdeye => {
                format_smolstr!("https://birdeye.so/profile/{address}?chain=solana")
            }
            SolExplorer::Gmgn => format_smolstr!("https://gmgn.ai/sol/address/{address}"),
        },
    }
}

pub fn token_url(
    eth_explorer: EthExplorer,
    sol_explorer: SolExplorer,
    chain: WalletChain,
    token_address: &str,
) -> SmolStr {
    match chain {
        WalletChain::Ethereum => match eth_explorer {
            EthExplorer::Etherscan => format_smolstr!("https://etherscan.io/token/{token_address}"),
            EthExplorer::Arkham => {
                format_smolstr!("https://intel.arkm.com/explorer/token/{token_address}")
            }
            EthExplorer::DeBank => format_smolstr!("https://debank.com/token/eth/{token_address}"),
            EthExplorer::Blockscout => {
                format_smolstr!("https://eth.blockscout.com/token/{token_address}")
            }
        },
        WalletChain::Solana => match sol_explorer {
            SolExplorer::Solscan => format_smolstr!("https://solscan.io/token/{token_address}"),
            SolExplorer::Arkham => {
                format_smolstr!("https://intel.arkm.com/explorer/token/{token_address}")
            }
            SolExplorer::Birdeye => {
                format_smolstr!("https://birdeye.so/token/{token_address}?chain=solana")
            }
            SolExplorer::Gmgn => format_smolstr!("https://gmgn.ai/sol/token/{token_address}"),
        },
    }
}

pub fn row_primary_url(
    eth_explorer: EthExplorer,
    sol_explorer: SolExplorer,
    chain: WalletChain,
    monitored_wallet: Option<&str>,
    tx_hash: &str,
) -> SmolStr {
    let prefers_profile = match chain {
        WalletChain::Ethereum => matches!(eth_explorer, EthExplorer::DeBank),
        WalletChain::Solana => matches!(sol_explorer, SolExplorer::Birdeye | SolExplorer::Gmgn),
    };
    if prefers_profile && let Some(wallet) = monitored_wallet.filter(|w| !w.is_empty()) {
        return address_url(eth_explorer, sol_explorer, chain, wallet);
    }
    if !tx_hash.is_empty() {
        return tx_url(eth_explorer, sol_explorer, chain, tx_hash);
    }
    if let Some(wallet) = monitored_wallet.filter(|w| !w.is_empty()) {
        return address_url(eth_explorer, sol_explorer, chain, wallet);
    }
    match chain {
        WalletChain::Ethereum => SmolStr::new_static("https://etherscan.io"),
        WalletChain::Solana => SmolStr::new_static("https://solscan.io"),
    }
}
