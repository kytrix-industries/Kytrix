mod binance;
mod hyperliquid;
mod kalshi;
mod longbridge;
mod okx;
mod polymarket;
mod runner;
#[cfg(test)]
mod runner_tests;

use std::process::ExitCode;

fn main() -> ExitCode {
    runner::run_main()
}
