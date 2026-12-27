use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
};

use thiserror::Error;

use crate::{audit, coverage, dxil, live_venue, perf_gate, spv};

#[derive(Clone, Debug, Default)]
pub struct VerifyOptions {
    pub fast: bool,
    pub baseline: Option<PathBuf>,
    pub full_perf: bool,
    pub base: Option<String>,
    pub skip_dxil: bool,
    pub skip_spv: bool,
    pub skip_live_venue: bool,
}

#[derive(Debug, Error)]
pub enum VerifyError {
    #[error("failed to execute `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("command `{command}` failed with status {status}")]
    CommandFailed { command: String, status: String },
    #[error(transparent)]
    Audit(#[from] audit::AuditError),
    #[error(transparent)]
    Coverage(#[from] coverage::CoverageError),
    #[error(transparent)]
    PerfGate(#[from] perf_gate::PerfGateError),
    #[error(transparent)]
    Dxil(#[from] dxil::DxilError),
    #[error(transparent)]
    Spv(#[from] spv::SpvError),
    #[error(transparent)]
    LiveVenue(#[from] live_venue::LiveVenueError),
}

pub fn run(root: &Path, options: &VerifyOptions) -> Result<(), VerifyError> {
    println!("==> [1/8] cargo +nightly fmt --all -- --check");
    run_cargo(root, &["+nightly", "fmt", "--all", "--", "--check"])?;

    println!("==> [2/8] cargo xtask audit");
    audit::run(root)?;

    println!("==> [3/8] cargo +nightly clippy --workspace --all-targets -- -D warnings");
    run_cargo(
        root,
        &[
            "+nightly",
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    )?;

    println!("==> [4/8] cargo test --workspace");
    if cfg!(target_os = "macos") {
        run_cargo(root, &["test", "--workspace", "--", "--test-threads=1"])?;
    } else {
        run_cargo(root, &["test", "--workspace"])?;
    }

    println!("==> [5/8] cargo xtask coverage");
    let cov_scope = if options.fast {
        coverage::CoverageScope::Changed {
            base: options.base.clone(),
        }
    } else {
        coverage::CoverageScope::All
    };
    coverage::run(root, cov_scope)?;

    println!("==> [6/8] cargo xtask perf-gate");
    let perf_opts = perf_gate::PerfGateOptions {
        profile: perf_gate::PerfGateProfile::PerfGate,
        changed: !options.full_perf,
        base: (!options.full_perf).then(|| options.base.clone()).flatten(),
        baseline: options.baseline.clone(),
        ..Default::default()
    };
    perf_gate::run(root, &perf_opts)?;

    #[cfg(target_os = "windows")]
    {
        let _ = options.skip_spv;
        if !options.skip_dxil {
            println!("==> [7/8] cargo xtask verify-dxil");
            dxil::run(root)?;
        } else {
            println!("==> [7/8] verify-dxil skipped (--skip-dxil)");
        }
    }

    #[cfg(target_os = "linux")]
    {
        let _ = options.skip_dxil;
        if !options.skip_spv {
            println!("==> [7/8] cargo xtask verify-spv");
            spv::run(root)?;
        } else {
            println!("==> [7/8] verify-spv skipped (--skip-spv)");
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (options.skip_dxil, options.skip_spv);
        println!("==> [7/8] verify-dxil / verify-spv skipped (non-Windows/non-Linux host)");
    }

    if !options.skip_live_venue {
        println!("==> [8/8] cargo xtask live-venue --changed");
        let live_opts = live_venue::LiveVenueOptions {
            scope: live_venue::LiveVenueScope::Changed {
                base: options.base.clone(),
            },
            retries: live_venue::DEFAULT_RETRIES,
            dry_run: false,
        };
        live_venue::run(root, &live_opts)?;
    } else {
        println!("==> [8/8] live-venue skipped (--skip-live-venue)");
    }

    println!("[PASS] verify completed all checks");
    Ok(())
}

fn run_cargo(root: &Path, args: &[&str]) -> Result<(), VerifyError> {
    let status = Command::new("cargo")
        .current_dir(root)
        .args(args)
        .status()
        .map_err(|source| VerifyError::Spawn {
            program: "cargo".to_owned(),
            source,
        })?;
    if !status.success() {
        return Err(VerifyError::CommandFailed {
            command: format!("cargo {}", args.join(" ")),
            status: status.to_string(),
        });
    }
    Ok(())
}
