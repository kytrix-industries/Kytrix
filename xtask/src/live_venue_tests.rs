use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use tempfile::TempDir;

use crate::{
    CliError,
    live_venue::{
        self, ALL_VENUES, DEFAULT_RETRIES, FullCargoMetadata, FullMetaDepKind, FullMetaNode,
        FullMetaNodeDep, FullMetaPackage, FullMetaResolve, LIVE_RUNNER_PACKAGE, LiveVenue,
        LiveVenueOptions, LiveVenueScope, LockDiffResult, LockPackageIdentity, RootCargoDiff,
        RootCargoDiffResult, VenueClosure, VenueDependencyGraph, WorkspaceDir,
        build_runner_command, compute_plan_for_changes, diff_cargo_lock, diff_root_cargo_toml,
        parse_cargo_lock, parse_root_cargo_toml, resolve_plan,
    },
    parse_live_venue_options,
};

fn str_set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn synthetic_venue_graph() -> VenueDependencyGraph {
    let workspace_dirs = vec![
        WorkspaceDir {
            package: "config".to_owned(),
            manifest_dir: "crates/foundation/config".to_owned(),
        },
        WorkspaceDir {
            package: "data_core".to_owned(),
            manifest_dir: "crates/data/data_core".to_owned(),
        },
        WorkspaceDir {
            package: "kytrix".to_owned(),
            manifest_dir: "crates/kytrix".to_owned(),
        },
        WorkspaceDir {
            package: "market_model".to_owned(),
            manifest_dir: "crates/data/market_model".to_owned(),
        },
        WorkspaceDir {
            package: "market_runtime".to_owned(),
            manifest_dir: "crates/data/market_runtime".to_owned(),
        },
        WorkspaceDir {
            package: "platform_keyring".to_owned(),
            manifest_dir: "crates/platform/keyring".to_owned(),
        },
        WorkspaceDir {
            package: "platform_proxy".to_owned(),
            manifest_dir: "crates/platform/proxy".to_owned(),
        },
        WorkspaceDir {
            package: "transport".to_owned(),
            manifest_dir: "crates/foundation/transport".to_owned(),
        },
        WorkspaceDir {
            package: "ui".to_owned(),
            manifest_dir: "crates/ui".to_owned(),
        },
        WorkspaceDir {
            package: "venue_binance".to_owned(),
            manifest_dir: "crates/data/venues/binance".to_owned(),
        },
        WorkspaceDir {
            package: "venue_hyperliquid".to_owned(),
            manifest_dir: "crates/data/venues/hyperliquid".to_owned(),
        },
        WorkspaceDir {
            package: "venue_kalshi".to_owned(),
            manifest_dir: "crates/data/venues/kalshi".to_owned(),
        },
        WorkspaceDir {
            package: "venue_longbridge".to_owned(),
            manifest_dir: "crates/data/venues/longbridge".to_owned(),
        },
        WorkspaceDir {
            package: "venue_okx".to_owned(),
            manifest_dir: "crates/data/venues/okx".to_owned(),
        },
        WorkspaceDir {
            package: "venue_polymarket".to_owned(),
            manifest_dir: "crates/data/venues/polymarket".to_owned(),
        },
        WorkspaceDir {
            package: "xtask".to_owned(),
            manifest_dir: "xtask".to_owned(),
        },
    ];

    let shared_internal = [
        "config",
        "data_core",
        "market_model",
        "market_runtime",
        "platform_keyring",
        "platform_proxy",
        "transport",
    ];
    let shared_external = [
        "aws-lc-rs",
        "flate2",
        "http",
        "hyper",
        "reqwest",
        "rust_decimal",
        "rustls",
        "serde",
        "serde_json",
        "tokio",
        "url",
        "yawc",
    ];

    let mut closures = BTreeMap::new();
    for venue in ALL_VENUES {
        let mut internal_deps = str_set(&shared_internal);
        internal_deps.insert(venue.package_name().to_owned());
        let mut external_deps = str_set(&shared_external);
        if venue == LiveVenue::Longbridge {
            external_deps.insert("prost".to_owned());
            external_deps.insert("longbridge-proto".to_owned());
        }
        closures.insert(
            venue,
            VenueClosure {
                internal_deps,
                external_deps,
            },
        );
    }

    VenueDependencyGraph {
        workspace_dirs,
        closures,
    }
}

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write file");
}

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn live_venue_enum_mappings_match_shared_contract() {
    let expected = [
        (LiveVenue::Binance, "binance", "venue_binance"),
        (LiveVenue::Okx, "okx", "venue_okx"),
        (LiveVenue::Hyperliquid, "hyperliquid", "venue_hyperliquid"),
        (LiveVenue::Polymarket, "polymarket", "venue_polymarket"),
        (LiveVenue::Kalshi, "kalshi", "venue_kalshi"),
        (LiveVenue::Longbridge, "longbridge", "venue_longbridge"),
    ];
    assert_eq!(ALL_VENUES.len(), expected.len());
    for (venue, cli_name, pkg_name) in expected {
        assert_eq!(LiveVenue::from_arg(cli_name), Some(venue));
        assert_eq!(venue.as_str(), cli_name);
        assert_eq!(venue.package_name(), pkg_name);
    }
    assert_eq!(LiveVenue::from_arg("unknown"), None);
    assert_eq!(LiveVenue::from_arg("BINANCE"), None);
}

#[test]
fn cli_parsing_defaults_to_changed_and_enforces_mutually_exclusive_scopes() {
    let empty = parse_live_venue_options(Vec::<String>::new().into_iter()).expect("empty args");
    assert_eq!(
        empty,
        LiveVenueOptions {
            scope: LiveVenueScope::Changed { base: None },
            retries: DEFAULT_RETRIES,
            dry_run: false,
        }
    );

    let changed_base = parse_live_venue_options(
        [
            "--changed",
            "--base",
            "origin/main",
            "--retries",
            "4",
            "--dry-run",
        ]
        .into_iter()
        .map(str::to_owned),
    )
    .expect("changed base");
    assert_eq!(
        changed_base,
        LiveVenueOptions {
            scope: LiveVenueScope::Changed {
                base: Some("origin/main".to_owned()),
            },
            retries: 4,
            dry_run: true,
        }
    );

    let implicit_changed_base = parse_live_venue_options(
        ["--base", "HEAD~1", "--dry-run"]
            .into_iter()
            .map(str::to_owned),
    )
    .expect("implicit changed base");
    assert_eq!(
        implicit_changed_base,
        LiveVenueOptions {
            scope: LiveVenueScope::Changed {
                base: Some("HEAD~1".to_owned()),
            },
            retries: DEFAULT_RETRIES,
            dry_run: true,
        }
    );

    let all = parse_live_venue_options(["--all", "--retries", "0"].into_iter().map(str::to_owned))
        .expect("all");
    assert_eq!(
        all,
        LiveVenueOptions {
            scope: LiveVenueScope::All,
            retries: 0,
            dry_run: false,
        }
    );

    let repeated_venues = parse_live_venue_options(
        [
            "--venue",
            "hyperliquid",
            "--venue",
            "binance,okx",
            "--venue",
            "binance",
        ]
        .into_iter()
        .map(str::to_owned),
    )
    .expect("repeated venues");
    assert_eq!(
        repeated_venues.scope,
        LiveVenueScope::Venues(vec![
            LiveVenue::Hyperliquid,
            LiveVenue::Binance,
            LiveVenue::Okx,
        ])
    );

    for bad_args in [
        vec!["--changed", "--all"],
        vec!["--changed", "--venue", "binance"],
        vec!["--all", "--venue", "binance"],
        vec!["--all", "--all"],
        vec!["--changed", "--changed"],
        vec!["--base", "main", "--base", "HEAD"],
        vec!["--retries", "1", "--retries", "2"],
        vec!["--venue", "kraken"],
        vec!["--venue", "binance,"],
        vec!["--retries", "abc"],
        vec!["--unknown"],
    ] {
        assert!(
            parse_live_venue_options(bad_args.iter().map(|s| (*s).to_owned())).is_err(),
            "expected error for {bad_args:?}"
        );
    }

    assert!(matches!(
        parse_live_venue_options(["--all", "--base", "main"].into_iter().map(str::to_owned)),
        Err(CliError::InvalidLiveVenueArgs(_))
    ));
    assert!(matches!(
        parse_live_venue_options(
            ["--venue", "binance", "--base", "main"]
                .into_iter()
                .map(str::to_owned)
        ),
        Err(CliError::InvalidLiveVenueArgs(_))
    ));
    assert!(matches!(
        parse_live_venue_options(["--venue"].into_iter().map(str::to_owned)),
        Err(CliError::MissingLiveVenueArg)
    ));
    assert!(matches!(
        parse_live_venue_options(["--base"].into_iter().map(str::to_owned)),
        Err(CliError::MissingLiveVenueArg)
    ));
    assert!(matches!(
        parse_live_venue_options(["--retries"].into_iter().map(str::to_owned)),
        Err(CliError::MissingLiveVenueArg)
    ));
}

#[test]
fn metadata_closure_includes_normal_and_build_deps_and_excludes_dev_deps() {
    let meta = FullCargoMetadata {
        workspace_members: vec![
            "ws#transport".to_owned(),
            "ws#venue_hyperliquid".to_owned(),
            "ws#ui".to_owned(),
        ],
        packages: vec![
            FullMetaPackage {
                id: "ws#transport".to_owned(),
                name: "transport".to_owned(),
                manifest_path: "/repo/crates/foundation/transport/Cargo.toml".to_owned(),
            },
            FullMetaPackage {
                id: "ws#venue_hyperliquid".to_owned(),
                name: "venue_hyperliquid".to_owned(),
                manifest_path: "/repo/crates/data/venues/hyperliquid/Cargo.toml".to_owned(),
            },
            FullMetaPackage {
                id: "ws#ui".to_owned(),
                name: "ui".to_owned(),
                manifest_path: "/repo/crates/ui/Cargo.toml".to_owned(),
            },
            FullMetaPackage {
                id: "ext#reqwest".to_owned(),
                name: "reqwest".to_owned(),
                manifest_path: "/cargo/reqwest/Cargo.toml".to_owned(),
            },
            FullMetaPackage {
                id: "ext#cc".to_owned(),
                name: "cc".to_owned(),
                manifest_path: "/cargo/cc/Cargo.toml".to_owned(),
            },
            FullMetaPackage {
                id: "ext#proptest".to_owned(),
                name: "proptest".to_owned(),
                manifest_path: "/cargo/proptest/Cargo.toml".to_owned(),
            },
            FullMetaPackage {
                id: "ext#parley".to_owned(),
                name: "parley".to_owned(),
                manifest_path: "/cargo/parley/Cargo.toml".to_owned(),
            },
        ],
        resolve: Some(FullMetaResolve {
            nodes: vec![
                FullMetaNode {
                    id: "ws#venue_hyperliquid".to_owned(),
                    deps: vec![
                        FullMetaNodeDep {
                            pkg: "ws#transport".to_owned(),
                            dep_kinds: vec![FullMetaDepKind { kind: None }],
                        },
                        FullMetaNodeDep {
                            pkg: "ext#proptest".to_owned(),
                            dep_kinds: vec![FullMetaDepKind {
                                kind: Some("dev".to_owned()),
                            }],
                        },
                    ],
                },
                FullMetaNode {
                    id: "ws#transport".to_owned(),
                    deps: vec![
                        FullMetaNodeDep {
                            pkg: "ext#reqwest".to_owned(),
                            dep_kinds: vec![
                                FullMetaDepKind {
                                    kind: Some("dev".to_owned()),
                                },
                                FullMetaDepKind { kind: None },
                            ],
                        },
                        FullMetaNodeDep {
                            pkg: "ext#cc".to_owned(),
                            dep_kinds: vec![FullMetaDepKind {
                                kind: Some("build".to_owned()),
                            }],
                        },
                    ],
                },
                FullMetaNode {
                    id: "ws#ui".to_owned(),
                    deps: vec![FullMetaNodeDep {
                        pkg: "ext#parley".to_owned(),
                        dep_kinds: vec![FullMetaDepKind { kind: None }],
                    }],
                },
            ],
        }),
    };

    let graph = VenueDependencyGraph::from_metadata(meta, Path::new("/repo"), "/repo", "/repo")
        .expect("build graph");
    let hl = &graph.closures[&LiveVenue::Hyperliquid];
    assert_eq!(
        hl.internal_deps,
        str_set(&["transport", "venue_hyperliquid"])
    );
    assert_eq!(hl.external_deps, str_set(&["reqwest", "cc"]));
    assert!(!hl.external_deps.contains("proptest"));
    assert!(!hl.external_deps.contains("parley"));
    assert!(graph.closures[&LiveVenue::Binance].internal_deps.is_empty());
}

#[test]
fn cargo_lock_parser_and_diff_detect_version_source_checksum_and_multi_version_changes() {
    let base_lock = concat!(
        "# generated\n",
        "version = 4\n\n",
        "[[package]]\n",
        "name = \"parley\"\n",
        "version = \"0.12.0\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"aaa\"\n",
        "dependencies = [\n",
        " \"swash\",\n",
        "]\n\n",
        "[[package]]\n",
        "name = \"serde_json\"\n",
        "version = \"1.0.154\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"bbb\"\n\n",
        "[[package]]\n",
        "name = \"hashbrown\"\n",
        "version = \"0.14.5\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"ccc\"\n\n",
        "[[package]]\n",
        "name = \"hashbrown\"\n",
        "version = \"0.17.1\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"ddd\"\n\n",
        "[[package]]\n",
        "name = \"removed_dep\"\n",
        "version = \"0.1.0\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"eee\"\n",
    );

    let parsed = parse_cargo_lock(base_lock);
    assert_eq!(parsed["hashbrown"].len(), 2);
    assert!(parsed["serde_json"].contains(&LockPackageIdentity {
        version: "1.0.154".to_owned(),
        source: Some("registry+https://github.com/rust-lang/crates.io-index".to_owned()),
        checksum: Some("bbb".to_owned()),
    }));

    let crlf_same = base_lock.replace('\n', "\r\n");
    assert!(diff_cargo_lock(base_lock, &crlf_same).is_empty());

    let cur_lock = concat!(
        "version = 4\n\n",
        "[[package]]\n",
        "name = \"parley\"\n",
        "version = \"0.13.0\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"aaa2\"\n\n",
        "[[package]]\n",
        "name = \"serde_json\"\n",
        "version = \"1.0.154\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"bbb_new_checksum\"\n\n",
        "[[package]]\n",
        "name = \"hashbrown\"\n",
        "version = \"0.14.5\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"ccc\"\n\n",
        "[[package]]\n",
        "name = \"hashbrown\"\n",
        "version = \"0.17.1\"\n",
        "source = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
        "checksum = \"ddd\"\n\n",
        "[[package]]\n",
        "name = \"added_dep\"\n",
        "version = \"2.0.0\"\n",
        "source = \"git+https://example.com/added_dep\"\n",
    );

    let changed = diff_cargo_lock(base_lock, cur_lock);
    assert_eq!(
        changed,
        str_set(&["parley", "serde_json", "removed_dep", "added_dep"])
    );
    assert!(!changed.contains("hashbrown"));
}

#[test]
fn root_cargo_toml_parser_and_diff_isolate_deps_profiles_patches_and_lints() {
    let base_toml = concat!(
        "[workspace]\n",
        "resolver = \"3\"\n",
        "members = [\"crates/ui\", \"crates/data/venues/binance\"]\n\n",
        "[workspace.dependencies]\n",
        "parley = { version = \"0.12.0\", features = [\n",
        "    \"complex-scripts\",\n",
        "] }\n",
        "serde_json = { version = \"1.0.154\", features = [\"raw_value\"] }\n",
        "my_alias = { package = \"longbridge-proto\", version = \"5.3.0\" }\n",
        "transport = { path = \"crates/foundation/transport\" }\n\n",
        "[workspace.lints.clippy]\n",
        "redundant_clone = \"deny\"\n\n",
        "[profile.dev.package.\"*\"]\n",
        "opt-level = 2\n\n",
        "[profile.release]\n",
        "lto = \"fat\"\n",
    );

    let summary = parse_root_cargo_toml(base_toml);
    assert!(summary.workspace_deps.contains_key("parley"));
    assert!(
        summary.workspace_deps["my_alias"]
            .package_names
            .contains("longbridge-proto")
    );
    assert!(summary.profiles.contains_key("profile.dev.package.*"));
    assert!(summary.profiles.contains_key("profile.release"));
    assert!(
        summary
            .workspace_lints
            .contains_key("workspace.lints.clippy")
    );

    let member_only_toml = base_toml.replace(
        "members = [\"crates/ui\", \"crates/data/venues/binance\"]",
        "members = [\"crates/ui\", \"crates/data/venues/binance\", \"crates/testing/venue_live_tests\"]",
    );
    let member_diff = diff_root_cargo_toml(base_toml, &member_only_toml);
    assert_eq!(member_diff, RootCargoDiff::default());

    let lint_only_toml =
        base_toml.replace("redundant_clone = \"deny\"", "redundant_clone = \"forbid\"");
    let lint_diff = diff_root_cargo_toml(base_toml, &lint_only_toml);
    assert!(!lint_diff.profiles_changed);
    assert!(!lint_diff.patches_changed);
    assert!(lint_diff.workspace_lints_changed);
    assert!(lint_diff.changed_workspace_deps.is_empty());

    let parley_bump_toml = base_toml.replace("version = \"0.12.0\"", "version = \"0.13.0\"");
    let parley_diff = diff_root_cargo_toml(base_toml, &parley_bump_toml);
    assert!(!parley_diff.profiles_changed);
    assert!(!parley_diff.patches_changed);
    assert_eq!(parley_diff.changed_workspace_deps, str_set(&["parley"]));

    let renamed_bump_toml = base_toml.replace("version = \"5.3.0\"", "version = \"5.4.0\"");
    let renamed_diff = diff_root_cargo_toml(base_toml, &renamed_bump_toml);
    assert_eq!(
        renamed_diff.changed_workspace_deps,
        str_set(&["my_alias", "longbridge-proto"])
    );

    let profile_change_toml = base_toml.replace("opt-level = 2", "opt-level = 3");
    let profile_diff = diff_root_cargo_toml(base_toml, &profile_change_toml);
    assert!(profile_diff.profiles_changed);
    assert!(!profile_diff.patches_changed);

    let patch_added_toml =
        format!("{base_toml}\n[patch.crates-io]\nreqwest = {{ path = \"../reqwest\" }}\n");
    let patch_diff = diff_root_cargo_toml(base_toml, &patch_added_toml);
    assert!(!patch_diff.profiles_changed);
    assert!(patch_diff.patches_changed);
}

#[test]
fn compute_plan_triggers_exact_venue_subset_across_all_change_categories() {
    let graph = synthetic_venue_graph();

    let ui_only = compute_plan_for_changes(
        &graph,
        &[
            PathBuf::from("crates/ui/src/theme.rs"),
            PathBuf::from("crates/kytrix/src/main.rs"),
            PathBuf::from("docs/testing/00-constitution.md"),
            PathBuf::from("xtask/src/live_venue.rs"),
        ],
        None,
        None,
    );
    assert!(ui_only.is_empty());

    let hl_only = compute_plan_for_changes(
        &graph,
        &[PathBuf::from(
            "crates\\data\\venues\\hyperliquid\\src\\wire.rs",
        )],
        None,
        None,
    );
    assert_eq!(hl_only.venues(), vec![LiveVenue::Hyperliquid]);
    assert_eq!(
        hl_only.triggers[&LiveVenue::Hyperliquid],
        vec!["internal dep venue_hyperliquid (crates/data/venues/hyperliquid/src/wire.rs)"]
    );

    let transport_change = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("crates/foundation/transport/src/http.rs")],
        None,
        None,
    );
    assert_eq!(transport_change.venues(), ALL_VENUES.to_vec());
    assert_eq!(
        transport_change.triggers[&LiveVenue::Binance],
        vec!["internal dep transport (crates/foundation/transport/src/http.rs)"]
    );

    let parley_lock = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.lock")],
        Some(&LockDiffResult::ChangedCrates(str_set(&["parley", "ash"]))),
        None,
    );
    assert!(parley_lock.is_empty());

    let serde_json_lock = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.lock")],
        Some(&LockDiffResult::ChangedCrates(str_set(&["serde_json"]))),
        None,
    );
    assert_eq!(serde_json_lock.venues(), ALL_VENUES.to_vec());
    assert_eq!(
        serde_json_lock.triggers[&LiveVenue::Okx],
        vec!["Cargo.lock external dep serde_json"]
    );

    let prost_lock = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.lock")],
        Some(&LockDiffResult::ChangedCrates(str_set(&["prost"]))),
        None,
    );
    assert_eq!(prost_lock.venues(), vec![LiveVenue::Longbridge]);

    let lock_fallback = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.lock")],
        Some(&LockDiffResult::BaselineUnavailable),
        None,
    );
    assert_eq!(lock_fallback.venues(), ALL_VENUES.to_vec());

    let harness_single = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("crates/testing/venue_live_tests/src/okx.rs")],
        None,
        None,
    );
    assert_eq!(harness_single.venues(), vec![LiveVenue::Okx]);
    assert_eq!(
        harness_single.triggers[&LiveVenue::Okx],
        vec!["live harness (crates/testing/venue_live_tests/src/okx.rs)"]
    );

    let harness_shared = compute_plan_for_changes(
        &graph,
        &[PathBuf::from(
            "crates/testing/venue_live_tests/src/runner.rs",
        )],
        None,
        None,
    );
    assert_eq!(harness_shared.venues(), ALL_VENUES.to_vec());

    for cfg_file in [".cargo/config.toml", "rust-toolchain.toml"] {
        let cfg_plan = compute_plan_for_changes(&graph, &[PathBuf::from(cfg_file)], None, None);
        assert_eq!(cfg_plan.venues(), ALL_VENUES.to_vec(), "for {cfg_file}");
    }

    let root_parley_only = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.toml")],
        None,
        Some(&RootCargoDiffResult::Diff(RootCargoDiff {
            profiles_changed: false,
            patches_changed: false,
            workspace_lints_changed: true,
            changed_workspace_deps: str_set(&["parley", "taffy"]),
        })),
    );
    assert!(root_parley_only.is_empty());

    let root_longbridge_dep = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.toml")],
        None,
        Some(&RootCargoDiffResult::Diff(RootCargoDiff {
            profiles_changed: false,
            patches_changed: false,
            workspace_lints_changed: false,
            changed_workspace_deps: str_set(&["longbridge-proto"]),
        })),
    );
    assert_eq!(root_longbridge_dep.venues(), vec![LiveVenue::Longbridge]);

    let root_transport_dep = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.toml")],
        None,
        Some(&RootCargoDiffResult::Diff(RootCargoDiff {
            profiles_changed: false,
            patches_changed: false,
            workspace_lints_changed: false,
            changed_workspace_deps: str_set(&["transport"]),
        })),
    );
    assert_eq!(root_transport_dep.venues(), ALL_VENUES.to_vec());

    let root_profile_change = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.toml")],
        None,
        Some(&RootCargoDiffResult::Diff(RootCargoDiff {
            profiles_changed: true,
            patches_changed: false,
            workspace_lints_changed: false,
            changed_workspace_deps: BTreeSet::new(),
        })),
    );
    assert_eq!(root_profile_change.venues(), ALL_VENUES.to_vec());

    let root_patch_change = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.toml")],
        None,
        Some(&RootCargoDiffResult::Diff(RootCargoDiff {
            profiles_changed: false,
            patches_changed: true,
            workspace_lints_changed: false,
            changed_workspace_deps: BTreeSet::new(),
        })),
    );
    assert_eq!(root_patch_change.venues(), ALL_VENUES.to_vec());

    let root_fallback = compute_plan_for_changes(
        &graph,
        &[PathBuf::from("Cargo.toml")],
        None,
        Some(&RootCargoDiffResult::BaselineUnavailable),
    );
    assert_eq!(root_fallback.venues(), ALL_VENUES.to_vec());
}

#[test]
fn build_runner_command_matches_exact_venue_live_tests_cli_contract() {
    let cmd = build_runner_command(
        Path::new("/repo"),
        &[LiveVenue::Binance, LiveVenue::Hyperliquid],
        3,
    );
    let args: Vec<&str> = cmd
        .get_args()
        .map(|a| a.to_str().expect("utf8 arg"))
        .collect();
    assert_eq!(cmd.get_program(), OsStr::new("cargo"));
    assert_eq!(
        args,
        vec![
            "run",
            "--package",
            LIVE_RUNNER_PACKAGE,
            "--",
            "--venues",
            "binance,hyperliquid",
            "--retries",
            "3",
        ]
    );
}

#[test]
fn end_to_end_git_workspace_change_detection_and_dry_run_skip_cleanly() {
    let dir = TempDir::new().expect("create tempdir");
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    write_file(
        dir.path(),
        "Cargo.toml",
        concat!(
            "[workspace]\n",
            "resolver = \"3\"\n",
            "members = [\n",
            "    \"crates/ui\",\n",
            "    \"crates/foundation/transport\",\n",
            "    \"crates/data/venues/hyperliquid\",\n",
            "    \"crates/data/venues/binance\",\n",
            "]\n\n",
            "[workspace.dependencies]\n",
            "transport = { path = \"crates/foundation/transport\" }\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(dir.path(), "crates/ui/src/lib.rs", "pub fn ui() {}\n");
    write_file(
        dir.path(),
        "crates/foundation/transport/Cargo.toml",
        "[package]\nname = \"transport\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/transport/src/lib.rs",
        "pub fn send() {}\n",
    );
    write_file(
        dir.path(),
        "crates/data/venues/hyperliquid/Cargo.toml",
        "[package]\nname = \"venue_hyperliquid\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ntransport = { workspace = true }\n",
    );
    write_file(
        dir.path(),
        "crates/data/venues/hyperliquid/src/lib.rs",
        "pub fn hl() {}\n",
    );
    write_file(
        dir.path(),
        "crates/data/venues/binance/Cargo.toml",
        "[package]\nname = \"venue_binance\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ntransport = { workspace = true }\n",
    );
    write_file(
        dir.path(),
        "crates/data/venues/binance/src/lib.rs",
        "pub fn bn() {}\n",
    );

    let lock_out = Command::new("cargo")
        .current_dir(dir.path())
        .args(["generate-lockfile"])
        .output()
        .expect("generate lockfile");
    assert!(
        lock_out.status.success(),
        "cargo generate-lockfile failed: {}",
        String::from_utf8_lossy(&lock_out.stderr)
    );

    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "initial"]);

    let clean_plan =
        live_venue::run(dir.path(), &LiveVenueOptions::default()).expect("clean tree skips");
    assert!(clean_plan.is_empty());

    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "pub fn ui() -> u32 { 1 }\n",
    );
    let ui_plan = live_venue::run(dir.path(), &LiveVenueOptions::default()).expect("ui only skips");
    assert!(ui_plan.is_empty());

    write_file(
        dir.path(),
        "crates/data/venues/hyperliquid/src/lib.rs",
        "pub fn hl() -> u32 { 2 }\n",
    );
    let hl_dry = live_venue::run(
        dir.path(),
        &LiveVenueOptions {
            scope: LiveVenueScope::Changed { base: None },
            retries: DEFAULT_RETRIES,
            dry_run: true,
        },
    )
    .expect("hl dry run");
    assert_eq!(hl_dry.venues(), vec![LiveVenue::Hyperliquid]);

    write_file(
        dir.path(),
        "crates/foundation/transport/src/lib.rs",
        "pub fn send() -> u32 { 3 }\n",
    );
    let transport_plan = resolve_plan(
        dir.path(),
        &LiveVenueOptions {
            scope: LiveVenueScope::Changed {
                base: Some("HEAD".to_owned()),
            },
            retries: DEFAULT_RETRIES,
            dry_run: true,
        },
    )
    .expect("transport plan");
    assert_eq!(
        transport_plan.venues(),
        vec![LiveVenue::Binance, LiveVenue::Hyperliquid]
    );

    let existing_root = fs::read_to_string(dir.path().join("Cargo.toml")).expect("read Cargo.toml");
    write_file(
        dir.path(),
        "Cargo.toml",
        &format!("{existing_root}\n[profile.release]\nlto = \"thin\"\n"),
    );
    let profile_plan = resolve_plan(
        dir.path(),
        &LiveVenueOptions {
            scope: LiveVenueScope::Changed { base: None },
            retries: DEFAULT_RETRIES,
            dry_run: true,
        },
    )
    .expect("profile plan");
    assert_eq!(profile_plan.venues(), ALL_VENUES.to_vec());

    let explicit_all = live_venue::run(
        dir.path(),
        &LiveVenueOptions {
            scope: LiveVenueScope::All,
            retries: 1,
            dry_run: true,
        },
    )
    .expect("all dry run");
    assert_eq!(explicit_all.venues(), ALL_VENUES.to_vec());

    let explicit_one = live_venue::run(
        dir.path(),
        &LiveVenueOptions {
            scope: LiveVenueScope::Venues(vec![LiveVenue::Polymarket]),
            retries: 1,
            dry_run: true,
        },
    )
    .expect("single venue dry run");
    assert_eq!(explicit_one.venues(), vec![LiveVenue::Polymarket]);
}

#[test]
fn real_workspace_venue_dependency_closures_match_expected_boundaries() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().expect("workspace root");
    let graph = VenueDependencyGraph::load(root).expect("load real workspace closures");

    for venue in ALL_VENUES {
        let closure = &graph.closures[&venue];
        assert!(closure.internal_deps.contains(venue.package_name()));
        for expected_internal in [
            "transport",
            "platform_proxy",
            "platform_keyring",
            "config",
            "data_core",
            "market_model",
            "market_runtime",
        ] {
            assert!(
                closure.internal_deps.contains(expected_internal),
                "{} missing internal dep {}",
                venue.as_str(),
                expected_internal
            );
        }
        for unexpected_internal in ["ui", "widget", "kytrix", "xtask"] {
            assert!(
                !closure.internal_deps.contains(unexpected_internal),
                "{} unexpectedly depends on {}",
                venue.as_str(),
                unexpected_internal
            );
        }
        for expected_external in ["reqwest", "serde_json", "tokio", "rustls", "yawc"] {
            assert!(
                closure.external_deps.contains(expected_external),
                "{} missing external dep {}",
                venue.as_str(),
                expected_external
            );
        }
        for unexpected_external in ["parley", "ash", "taffy", "resvg", "symphonia"] {
            assert!(
                !closure.external_deps.contains(unexpected_external),
                "{} unexpectedly depends on external {}",
                venue.as_str(),
                unexpected_external
            );
        }
        let has_longbridge_proto = closure.external_deps.contains("longbridge-proto");
        assert_eq!(has_longbridge_proto, venue == LiveVenue::Longbridge);
    }
}
