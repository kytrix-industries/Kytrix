use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use thiserror::Error;

use crate::workspace::{
    self, WorkspaceError, normalize_abs_path, normalize_rel_path, relative_dir,
};

pub const DEFAULT_RETRIES: u32 = 2;
pub const LIVE_RUNNER_PACKAGE: &str = "venue_live_tests";
pub const LIVE_RUNNER_DIR: &str = "crates/testing/venue_live_tests";
pub const ALL_VENUES: [LiveVenue; 6] = [
    LiveVenue::Binance,
    LiveVenue::Okx,
    LiveVenue::Hyperliquid,
    LiveVenue::Polymarket,
    LiveVenue::Kalshi,
    LiveVenue::Longbridge,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum LiveVenue {
    Binance,
    Okx,
    Hyperliquid,
    Polymarket,
    Kalshi,
    Longbridge,
}

impl LiveVenue {
    pub fn from_arg(value: &str) -> Option<Self> {
        match value {
            "binance" => Some(Self::Binance),
            "okx" => Some(Self::Okx),
            "hyperliquid" => Some(Self::Hyperliquid),
            "polymarket" => Some(Self::Polymarket),
            "kalshi" => Some(Self::Kalshi),
            "longbridge" => Some(Self::Longbridge),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Binance => "binance",
            Self::Okx => "okx",
            Self::Hyperliquid => "hyperliquid",
            Self::Polymarket => "polymarket",
            Self::Kalshi => "kalshi",
            Self::Longbridge => "longbridge",
        }
    }

    pub fn package_name(self) -> &'static str {
        match self {
            Self::Binance => "venue_binance",
            Self::Okx => "venue_okx",
            Self::Hyperliquid => "venue_hyperliquid",
            Self::Polymarket => "venue_polymarket",
            Self::Kalshi => "venue_kalshi",
            Self::Longbridge => "venue_longbridge",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LiveVenueScope {
    Changed { base: Option<String> },
    All,
    Venues(Vec<LiveVenue>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiveVenueOptions {
    pub scope: LiveVenueScope,
    pub retries: u32,
    pub dry_run: bool,
}

impl Default for LiveVenueOptions {
    fn default() -> Self {
        Self {
            scope: LiveVenueScope::Changed { base: None },
            retries: DEFAULT_RETRIES,
            dry_run: false,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LiveVenuePlan {
    pub triggers: BTreeMap<LiveVenue, Vec<String>>,
}

impl LiveVenuePlan {
    pub fn is_empty(&self) -> bool {
        self.triggers.is_empty()
    }

    pub fn venues(&self) -> Vec<LiveVenue> {
        self.triggers.keys().copied().collect()
    }

    pub(crate) fn add_reason(&mut self, venue: LiveVenue, reason: String) {
        let list = self.triggers.entry(venue).or_default();
        if !list.contains(&reason) {
            list.push(reason);
        }
    }

    pub(crate) fn add_all(&mut self, reason: &str) {
        for venue in ALL_VENUES {
            self.add_reason(venue, reason.to_owned());
        }
    }
}

#[derive(Debug, Error)]
pub enum LiveVenueError {
    #[error("failed to execute `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("command `{command}` failed with status {status}")]
    CommandFailed { command: String, status: String },
    #[error("command `{command}` failed with status {status}:\n{stderr}")]
    MetadataFailed {
        command: String,
        status: String,
        stderr: String,
    },
    #[error("failed to parse cargo metadata JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("cargo metadata output missing dependency resolve graph")]
    MissingResolveGraph,
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(transparent)]
    Workspace(#[from] WorkspaceError),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct VenueClosure {
    pub internal_deps: BTreeSet<String>,
    pub external_deps: BTreeSet<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorkspaceDir {
    pub package: String,
    pub manifest_dir: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct VenueDependencyGraph {
    pub workspace_dirs: Vec<WorkspaceDir>,
    pub closures: BTreeMap<LiveVenue, VenueClosure>,
}

impl VenueDependencyGraph {
    pub(crate) fn load(root: &Path) -> Result<Self, LiveVenueError> {
        let abs_root = std::path::absolute(root).map_err(|source| LiveVenueError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let norm_root = normalize_abs_path(&abs_root);
        let canon_root = fs::canonicalize(&abs_root)
            .map(|p| normalize_abs_path(&p))
            .unwrap_or_else(|_| norm_root.clone());

        let out = Command::new("cargo")
            .current_dir(&abs_root)
            .args(["metadata", "--format-version", "1"])
            .output()
            .map_err(|source| LiveVenueError::Spawn {
                program: "cargo".to_owned(),
                source,
            })?;

        if !out.status.success() {
            return Err(LiveVenueError::MetadataFailed {
                command: "cargo metadata --format-version 1".to_owned(),
                status: out.status.to_string(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }

        let meta: FullCargoMetadata = serde_json::from_slice(&out.stdout)?;
        Self::from_metadata(meta, &abs_root, &norm_root, &canon_root)
    }

    pub(crate) fn from_metadata(
        meta: FullCargoMetadata,
        abs_root: &Path,
        norm_root: &str,
        canon_root: &str,
    ) -> Result<Self, LiveVenueError> {
        let resolve = meta.resolve.ok_or(LiveVenueError::MissingResolveGraph)?;
        let member_ids: HashSet<&str> = meta.workspace_members.iter().map(String::as_str).collect();
        let pkg_by_id: HashMap<&str, &FullMetaPackage> = meta
            .packages
            .iter()
            .map(|pkg| (pkg.id.as_str(), pkg))
            .collect();
        let node_by_id: HashMap<&str, &FullMetaNode> = resolve
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node))
            .collect();

        let mut workspace_dirs = Vec::new();
        let mut venue_root_ids: HashMap<LiveVenue, &str> = HashMap::new();

        for pkg in &meta.packages {
            if !member_ids.contains(pkg.id.as_str()) {
                continue;
            }
            let manifest_path = PathBuf::from(&pkg.manifest_path);
            let abs_dir = manifest_path
                .parent()
                .map_or_else(|| abs_root.to_path_buf(), Path::to_path_buf);
            let manifest_dir = relative_dir(&abs_dir, norm_root, canon_root);
            workspace_dirs.push(WorkspaceDir {
                package: pkg.name.clone(),
                manifest_dir,
            });
            for venue in ALL_VENUES {
                if pkg.name == venue.package_name() {
                    venue_root_ids.insert(venue, pkg.id.as_str());
                }
            }
        }

        workspace_dirs.sort_by(|a, b| a.package.cmp(&b.package));

        let mut closures = BTreeMap::new();
        for venue in ALL_VENUES {
            let mut closure = VenueClosure::default();
            if let Some(&root_id) = venue_root_ids.get(&venue) {
                let mut visited = HashSet::new();
                let mut queue = VecDeque::new();
                visited.insert(root_id);
                queue.push_back(root_id);

                while let Some(cur_id) = queue.pop_front() {
                    if let Some(pkg) = pkg_by_id.get(cur_id) {
                        if member_ids.contains(cur_id) {
                            closure.internal_deps.insert(pkg.name.clone());
                        } else {
                            closure.external_deps.insert(pkg.name.clone());
                        }
                    }
                    if let Some(node) = node_by_id.get(cur_id) {
                        for dep in &node.deps {
                            if is_normal_or_build_dep(&dep.dep_kinds)
                                && visited.insert(dep.pkg.as_str())
                            {
                                queue.push_back(dep.pkg.as_str());
                            }
                        }
                    }
                }
            }
            closures.insert(venue, closure);
        }

        Ok(Self {
            workspace_dirs,
            closures,
        })
    }

    pub(crate) fn match_package_for_path(&self, rel: &str) -> Option<&str> {
        let mut best: Option<(&str, usize)> = None;
        for entry in &self.workspace_dirs {
            if entry.manifest_dir.is_empty() {
                continue;
            }
            let matches = rel == entry.manifest_dir
                || rel
                    .strip_prefix(&entry.manifest_dir)
                    .is_some_and(|rest| rest.starts_with('/'));
            if matches {
                let len = entry.manifest_dir.len();
                if best.is_none_or(|(_, best_len)| len > best_len) {
                    best = Some((entry.package.as_str(), len));
                }
            }
        }
        best.map(|(pkg, _)| pkg)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct LockPackageIdentity {
    pub version: String,
    pub source: Option<String>,
    pub checksum: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LockDiffResult {
    ChangedCrates(BTreeSet<String>),
    BaselineUnavailable,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct WorkspaceDepEntry {
    pub fields: BTreeMap<String, String>,
    pub package_names: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct RootCargoSummary {
    pub workspace_deps: BTreeMap<String, WorkspaceDepEntry>,
    pub profiles: BTreeMap<String, BTreeMap<String, String>>,
    pub patches: BTreeMap<String, BTreeMap<String, String>>,
    pub workspace_lints: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct RootCargoDiff {
    pub profiles_changed: bool,
    pub patches_changed: bool,
    pub workspace_lints_changed: bool,
    pub changed_workspace_deps: BTreeSet<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RootCargoDiffResult {
    Diff(RootCargoDiff),
    BaselineUnavailable,
}

pub fn run(root: &Path, options: &LiveVenueOptions) -> Result<LiveVenuePlan, LiveVenueError> {
    let plan = resolve_plan(root, options)?;

    if plan.is_empty() {
        println!("[SKIP] live-venue: no venue code or underlying venue dependencies changed");
        return Ok(plan);
    }

    let venues = plan.venues();
    let venue_list: Vec<&str> = venues.iter().map(|v| v.as_str()).collect();
    if options.dry_run {
        println!(
            "[DRY-RUN] live-venue would run {} venue(s): {} (retries={})",
            venues.len(),
            venue_list.join(", "),
            options.retries
        );
        print_trigger_reasons(&plan);
        return Ok(plan);
    }

    println!(
        "==> live-venue: running {} venue(s): {} (retries={})",
        venues.len(),
        venue_list.join(", "),
        options.retries
    );
    print_trigger_reasons(&plan);

    let mut cmd = build_runner_command(root, &venues, options.retries);
    let status = cmd.status().map_err(|source| LiveVenueError::Spawn {
        program: "cargo".to_owned(),
        source,
    })?;

    if !status.success() {
        let csv = venue_list.join(",");
        return Err(LiveVenueError::CommandFailed {
            command: format!(
                "cargo run --package {LIVE_RUNNER_PACKAGE} -- --venues {csv} --retries {}",
                options.retries
            ),
            status: status.to_string(),
        });
    }

    Ok(plan)
}

pub fn resolve_plan(
    root: &Path,
    options: &LiveVenueOptions,
) -> Result<LiveVenuePlan, LiveVenueError> {
    match &options.scope {
        LiveVenueScope::All => {
            let mut plan = LiveVenuePlan::default();
            plan.add_all("explicit --all");
            Ok(plan)
        }
        LiveVenueScope::Venues(venues) => {
            let mut plan = LiveVenuePlan::default();
            for &venue in venues {
                plan.add_reason(venue, format!("explicit --venue {}", venue.as_str()));
            }
            Ok(plan)
        }
        LiveVenueScope::Changed { base } => {
            let changed = workspace::changed_files(root, base.as_deref())?;
            if changed.is_empty() {
                return Ok(LiveVenuePlan::default());
            }

            let graph = VenueDependencyGraph::load(root)?;
            let baseline_ref = base.as_deref().unwrap_or("HEAD");
            let has_lock = changed
                .iter()
                .any(|p| normalize_rel_path(p) == "Cargo.lock");
            let has_root_toml = changed
                .iter()
                .any(|p| normalize_rel_path(p) == "Cargo.toml");

            let lock_diff = if has_lock {
                Some(compute_git_lock_diff(root, baseline_ref))
            } else {
                None
            };
            let root_toml_diff = if has_root_toml {
                Some(compute_git_root_toml_diff(root, baseline_ref))
            } else {
                None
            };

            Ok(compute_plan_for_changes(
                &graph,
                &changed,
                lock_diff.as_ref(),
                root_toml_diff.as_ref(),
            ))
        }
    }
}

pub(crate) fn build_runner_command(root: &Path, venues: &[LiveVenue], retries: u32) -> Command {
    let csv: String = venues
        .iter()
        .map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root).args([
        "run",
        "--package",
        LIVE_RUNNER_PACKAGE,
        "--",
        "--venues",
        &csv,
        "--retries",
        &retries.to_string(),
    ]);
    cmd
}

pub(crate) fn compute_plan_for_changes(
    graph: &VenueDependencyGraph,
    changed: &[PathBuf],
    lock_diff: Option<&LockDiffResult>,
    root_toml_diff: Option<&RootCargoDiffResult>,
) -> LiveVenuePlan {
    let mut plan = LiveVenuePlan::default();

    for path in changed {
        let rel = normalize_rel_path(path);
        if rel.is_empty() {
            continue;
        }

        if rel == ".cargo/config.toml" || rel == "rust-toolchain.toml" {
            plan.add_all(&format!("toolchain/cargo config ({rel})"));
            continue;
        }

        if rel == LIVE_RUNNER_DIR || rel.starts_with("crates/testing/venue_live_tests/") {
            if let Some(venue) = match_live_runner_venue_file(&rel) {
                plan.add_reason(venue, format!("live harness ({rel})"));
            } else {
                plan.add_all(&format!("live harness ({rel})"));
            }
            continue;
        }

        if rel == "Cargo.lock" {
            match lock_diff {
                Some(LockDiffResult::ChangedCrates(changed_crates)) => {
                    for crate_name in changed_crates {
                        for venue in ALL_VENUES {
                            if graph
                                .closures
                                .get(&venue)
                                .is_some_and(|c| c.external_deps.contains(crate_name))
                            {
                                plan.add_reason(
                                    venue,
                                    format!("Cargo.lock external dep {crate_name}"),
                                );
                            }
                        }
                    }
                }
                Some(LockDiffResult::BaselineUnavailable) | None => {
                    plan.add_all("Cargo.lock (baseline unavailable)");
                }
            }
            continue;
        }

        if rel == "Cargo.toml" {
            match root_toml_diff {
                Some(RootCargoDiffResult::Diff(diff)) => {
                    if diff.profiles_changed {
                        plan.add_all("Cargo.toml [profile.*]");
                    }
                    if diff.patches_changed {
                        plan.add_all("Cargo.toml [patch.*]");
                    }
                    for dep_key in &diff.changed_workspace_deps {
                        for venue in ALL_VENUES {
                            let affected = graph.closures.get(&venue).is_some_and(|c| {
                                c.external_deps.contains(dep_key)
                                    || c.internal_deps.contains(dep_key)
                            });
                            if affected {
                                plan.add_reason(
                                    venue,
                                    format!("Cargo.toml workspace.dependencies.{dep_key}"),
                                );
                            }
                        }
                    }
                }
                Some(RootCargoDiffResult::BaselineUnavailable) | None => {
                    plan.add_all("Cargo.toml (baseline unavailable)");
                }
            }
            continue;
        }

        if let Some(pkg) = graph.match_package_for_path(&rel) {
            for venue in ALL_VENUES {
                if graph
                    .closures
                    .get(&venue)
                    .is_some_and(|c| c.internal_deps.contains(pkg))
                {
                    plan.add_reason(venue, format!("internal dep {pkg} ({rel})"));
                }
            }
        }
    }

    plan
}

fn match_live_runner_venue_file(rel: &str) -> Option<LiveVenue> {
    let rest = rel.strip_prefix("crates/testing/venue_live_tests/src/")?;
    let stem = rest.strip_suffix(".rs")?;
    if stem.contains('/') {
        return None;
    }
    LiveVenue::from_arg(stem)
}

fn compute_git_lock_diff(root: &Path, baseline_ref: &str) -> LockDiffResult {
    let Some(base_content) = git_show_file(root, baseline_ref, "Cargo.lock") else {
        return LockDiffResult::BaselineUnavailable;
    };
    let Ok(cur_content) = fs::read_to_string(root.join("Cargo.lock")) else {
        return LockDiffResult::BaselineUnavailable;
    };
    LockDiffResult::ChangedCrates(diff_cargo_lock(&base_content, &cur_content))
}

fn compute_git_root_toml_diff(root: &Path, baseline_ref: &str) -> RootCargoDiffResult {
    let Some(base_content) = git_show_file(root, baseline_ref, "Cargo.toml") else {
        return RootCargoDiffResult::BaselineUnavailable;
    };
    let Ok(cur_content) = fs::read_to_string(root.join("Cargo.toml")) else {
        return RootCargoDiffResult::BaselineUnavailable;
    };
    RootCargoDiffResult::Diff(diff_root_cargo_toml(&base_content, &cur_content))
}

fn git_show_file(root: &Path, git_ref: &str, rel_path: &str) -> Option<String> {
    let spec = format!("{git_ref}:{rel_path}");
    let out = Command::new("git")
        .current_dir(root)
        .args(["show", &spec])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

fn print_trigger_reasons(plan: &LiveVenuePlan) {
    for (venue, reasons) in &plan.triggers {
        println!("  - {}: {}", venue.as_str(), reasons.join("; "));
    }
}

pub(crate) fn parse_cargo_lock(content: &str) -> BTreeMap<String, BTreeSet<LockPackageIdentity>> {
    let mut packages: BTreeMap<String, BTreeSet<LockPackageIdentity>> = BTreeMap::new();
    let mut in_package = false;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut cur_name: Option<String> = None;
    let mut cur_version: Option<String> = None;
    let mut cur_source: Option<String> = None;
    let mut cur_checksum: Option<String> = None;

    let flush = |packages: &mut BTreeMap<String, BTreeSet<LockPackageIdentity>>,
                 name: &mut Option<String>,
                 version: &mut Option<String>,
                 source: &mut Option<String>,
                 checksum: &mut Option<String>| {
        if let (Some(pkg_name), Some(pkg_ver)) = (name.take(), version.take()) {
            packages
                .entry(pkg_name)
                .or_default()
                .insert(LockPackageIdentity {
                    version: pkg_ver,
                    source: source.take(),
                    checksum: checksum.take(),
                });
        } else {
            *name = None;
            *version = None;
            *source = None;
            *checksum = None;
        }
    };

    for raw_line in content.lines() {
        let code = strip_toml_comment(raw_line).trim();
        if code.is_empty() {
            continue;
        }
        if brace_depth == 0 && bracket_depth == 0 && code.starts_with('[') && code.ends_with(']') {
            if in_package {
                flush(
                    &mut packages,
                    &mut cur_name,
                    &mut cur_version,
                    &mut cur_source,
                    &mut cur_checksum,
                );
            }
            let compact: String = code.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            in_package = compact == "[[package]]";
            continue;
        }
        if in_package
            && brace_depth == 0
            && bracket_depth == 0
            && let Some((keys, after_eq)) = parse_toml_kv(code)
            && keys.len() == 1
            && let Some(lit) = parse_toml_string(after_eq)
        {
            match keys[0].as_str() {
                "name" => cur_name = Some(lit),
                "version" => cur_version = Some(lit),
                "source" => cur_source = Some(lit),
                "checksum" => cur_checksum = Some(lit),
                _ => {}
            }
        }
        update_toml_depths(code, &mut brace_depth, &mut bracket_depth);
    }

    if in_package {
        flush(
            &mut packages,
            &mut cur_name,
            &mut cur_version,
            &mut cur_source,
            &mut cur_checksum,
        );
    }

    packages
}

pub(crate) fn diff_cargo_lock(base_content: &str, current_content: &str) -> BTreeSet<String> {
    let base_map = parse_cargo_lock(base_content);
    let cur_map = parse_cargo_lock(current_content);
    let mut changed = BTreeSet::new();

    for name in base_map.keys().chain(cur_map.keys()) {
        if base_map.get(name) != cur_map.get(name) {
            changed.insert(name.clone());
        }
    }

    changed
}

enum RootSection {
    WorkspaceDeps,
    WorkspaceDepSub(String),
    Profile(String),
    Patch(String),
    WorkspaceLints(String),
    Other,
}

struct PendingAssignment {
    key_path: Vec<String>,
    raw_value: String,
}

pub(crate) fn parse_root_cargo_toml(content: &str) -> RootCargoSummary {
    let mut summary = RootCargoSummary::default();
    let mut section = RootSection::Other;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut pending: Option<PendingAssignment> = None;

    for raw_line in content.lines() {
        let code = strip_toml_comment(raw_line).trim();
        if code.is_empty() {
            continue;
        }

        if brace_depth == 0
            && bracket_depth == 0
            && let Some(header_inner) = parse_table_header(code)
        {
            if let Some(assign) = pending.take() {
                commit_root_assignment(&mut summary, &section, assign);
            }
            section = classify_root_section(header_inner);
            continue;
        }

        if brace_depth == 0 && bracket_depth == 0 {
            if let Some((key_path, after_eq)) = parse_toml_kv(code) {
                if let Some(assign) = pending.take() {
                    commit_root_assignment(&mut summary, &section, assign);
                }
                let val_part = after_eq.trim();
                pending = Some(PendingAssignment {
                    key_path,
                    raw_value: val_part.to_owned(),
                });
                update_toml_depths(val_part, &mut brace_depth, &mut bracket_depth);
                if brace_depth == 0
                    && bracket_depth == 0
                    && let Some(assign) = pending.take()
                {
                    commit_root_assignment(&mut summary, &section, assign);
                }
            }
        } else {
            if let Some(assign) = &mut pending {
                assign.raw_value.push(' ');
                assign.raw_value.push_str(code);
            }
            update_toml_depths(code, &mut brace_depth, &mut bracket_depth);
            if brace_depth == 0
                && bracket_depth == 0
                && let Some(assign) = pending.take()
            {
                commit_root_assignment(&mut summary, &section, assign);
            }
        }
    }

    if let Some(assign) = pending.take() {
        commit_root_assignment(&mut summary, &section, assign);
    }

    summary
}

pub(crate) fn diff_root_cargo_toml(base_content: &str, current_content: &str) -> RootCargoDiff {
    let base = parse_root_cargo_toml(base_content);
    let cur = parse_root_cargo_toml(current_content);
    let mut changed_workspace_deps = BTreeSet::new();

    for key in base.workspace_deps.keys().chain(cur.workspace_deps.keys()) {
        let base_entry = base.workspace_deps.get(key);
        let cur_entry = cur.workspace_deps.get(key);
        if base_entry != cur_entry {
            changed_workspace_deps.insert(key.clone());
            if let Some(entry) = base_entry {
                changed_workspace_deps.extend(entry.package_names.iter().cloned());
            }
            if let Some(entry) = cur_entry {
                changed_workspace_deps.extend(entry.package_names.iter().cloned());
            }
        }
    }

    RootCargoDiff {
        profiles_changed: base.profiles != cur.profiles,
        patches_changed: base.patches != cur.patches,
        workspace_lints_changed: base.workspace_lints != cur.workspace_lints,
        changed_workspace_deps,
    }
}

fn classify_root_section(header_inner: &str) -> RootSection {
    let Some(parts) = split_toml_key_path(header_inner) else {
        return RootSection::Other;
    };
    if parts.is_empty() {
        return RootSection::Other;
    }
    match parts[0].as_str() {
        "workspace" => {
            if parts.len() == 2 && parts[1] == "dependencies" {
                RootSection::WorkspaceDeps
            } else if parts.len() >= 3 && parts[1] == "dependencies" {
                RootSection::WorkspaceDepSub(parts[2].clone())
            } else if parts.len() >= 2 && parts[1] == "lints" {
                RootSection::WorkspaceLints(parts.join("."))
            } else {
                RootSection::Other
            }
        }
        "profile" => RootSection::Profile(parts.join(".")),
        "patch" => RootSection::Patch(parts.join(".")),
        _ => RootSection::Other,
    }
}

fn commit_root_assignment(
    summary: &mut RootCargoSummary,
    section: &RootSection,
    assign: PendingAssignment,
) {
    let norm_val = normalize_toml_value(&assign.raw_value);
    match section {
        RootSection::WorkspaceDeps => {
            if let Some(dep_key) = assign.key_path.first() {
                let field_key = if assign.key_path.len() == 1 {
                    String::new()
                } else {
                    assign.key_path[1..].join(".")
                };
                let entry = summary.workspace_deps.entry(dep_key.clone()).or_default();
                if field_key.is_empty() {
                    if let Some(pkg) = extract_inline_package_name(&norm_val) {
                        entry.package_names.insert(pkg);
                    }
                } else if field_key == "package"
                    && let Some(pkg) = parse_toml_string(&norm_val)
                {
                    entry.package_names.insert(pkg);
                }
                entry.fields.insert(field_key, norm_val);
            }
        }
        RootSection::WorkspaceDepSub(dep_key) => {
            let field_key = assign.key_path.join(".");
            let entry = summary.workspace_deps.entry(dep_key.clone()).or_default();
            if field_key == "package"
                && let Some(pkg) = parse_toml_string(&norm_val)
            {
                entry.package_names.insert(pkg);
            }
            entry.fields.insert(field_key, norm_val);
        }
        RootSection::Profile(table) => {
            summary
                .profiles
                .entry(table.clone())
                .or_default()
                .insert(assign.key_path.join("."), norm_val);
        }
        RootSection::Patch(table) => {
            summary
                .patches
                .entry(table.clone())
                .or_default()
                .insert(assign.key_path.join("."), norm_val);
        }
        RootSection::WorkspaceLints(table) => {
            summary
                .workspace_lints
                .entry(table.clone())
                .or_default()
                .insert(assign.key_path.join("."), norm_val);
        }
        RootSection::Other => {}
    }
}

fn is_normal_or_build_dep(dep_kinds: &[FullMetaDepKind]) -> bool {
    dep_kinds.is_empty() || dep_kinds.iter().any(|dk| dk.kind.as_deref() != Some("dev"))
}

fn strip_toml_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' {
            return &line[..i];
        }
    }
    line
}

fn update_toml_depths(code: &str, brace_depth: &mut usize, bracket_depth: &mut usize) {
    let bytes = code.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for &b in bytes {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'{' => *brace_depth += 1,
                b'}' => *brace_depth = brace_depth.saturating_sub(1),
                b'[' => *bracket_depth += 1,
                b']' => *bracket_depth = bracket_depth.saturating_sub(1),
                _ => {}
            }
        }
    }
}

fn parse_table_header(code: &str) -> Option<&str> {
    let mut inner = code.strip_prefix('[')?.strip_suffix(']')?.trim();
    if let Some(arr) = inner.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        inner = arr.trim();
    }
    Some(inner)
}

fn parse_toml_key_segment(input: &str) -> Option<(String, &str)> {
    let s = input.trim_start();
    let first = *s.as_bytes().first()?;
    if first == b'"' {
        let mut idx = 1usize;
        let mut escaped = false;
        let mut out = String::new();
        let bytes = s.as_bytes();
        while idx < bytes.len() {
            let b = bytes[idx];
            if escaped {
                out.push(b as char);
                escaped = false;
                idx += 1;
            } else if b == b'\\' {
                escaped = true;
                idx += 1;
            } else if b == b'"' {
                return Some((out, &s[idx + 1..]));
            } else {
                let ch = s[idx..].chars().next()?;
                out.push(ch);
                idx += ch.len_utf8();
            }
        }
        return None;
    }
    if first == b'\'' {
        let end = s[1..].find('\'')? + 1;
        return Some((s[1..end].to_owned(), &s[end + 1..]));
    }
    let end = s
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    Some((s[..end].to_owned(), &s[end..]))
}

fn split_toml_key_path(mut input: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    loop {
        let (seg, rest) = parse_toml_key_segment(input)?;
        parts.push(seg);
        let rest = rest.trim_start();
        if rest.is_empty() {
            return Some(parts);
        }
        input = rest.strip_prefix('.')?;
    }
}

fn parse_toml_kv(code: &str) -> Option<(Vec<String>, &str)> {
    let mut s = code;
    let mut keys = Vec::new();
    loop {
        let (seg, rest) = parse_toml_key_segment(s)?;
        keys.push(seg);
        let rest = rest.trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            return Some((keys, after_eq));
        }
        s = rest.strip_prefix('.')?;
    }
}

fn parse_toml_string(val: &str) -> Option<String> {
    let trimmed = val.trim_start();
    let bytes = trimmed.as_bytes();
    let first = *bytes.first()?;
    if first == b'"' {
        let mut idx = 1usize;
        let mut escaped = false;
        let mut out = String::new();
        while idx < bytes.len() {
            let b = bytes[idx];
            if escaped {
                match b {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    other => out.push(other as char),
                }
                escaped = false;
                idx += 1;
            } else if b == b'\\' {
                escaped = true;
                idx += 1;
            } else if b == b'"' {
                return Some(out);
            } else {
                let ch = trimmed[idx..].chars().next()?;
                out.push(ch);
                idx += ch.len_utf8();
            }
        }
        None
    } else if first == b'\'' {
        let end = trimmed[1..].find('\'')?;
        Some(trimmed[1..1 + end].to_owned())
    } else {
        None
    }
}

fn normalize_toml_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut pending_space = false;

    for ch in raw.trim().chars() {
        if in_double {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            out.push(ch);
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if ch.is_ascii_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        if ch == '"' {
            in_double = true;
        } else if ch == '\'' {
            in_single = true;
        }
        out.push(ch);
    }

    out
}

fn extract_inline_package_name(val: &str) -> Option<String> {
    let inner = val.trim().strip_prefix('{')?.strip_suffix('}')?;
    let bytes = inner.as_bytes();
    let mut idx = 0usize;
    let mut expect_key = true;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    while idx < bytes.len() {
        let b = bytes[idx];
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            idx += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            idx += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            idx += 1;
            continue;
        }
        if expect_key
            && brace_depth == 0
            && bracket_depth == 0
            && let Some((key, rest)) = parse_toml_key_segment(&inner[idx..])
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
        {
            if key == "package" {
                return parse_toml_string(after_eq);
            }
            expect_key = false;
            idx = inner.len() - after_eq.len();
            continue;
        }
        expect_key = false;
        match b {
            b'"' => in_double = true,
            b'\'' => in_single = true,
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if brace_depth == 0 && bracket_depth == 0 => expect_key = true,
            _ => {}
        }
        idx += 1;
    }

    None
}

#[derive(Deserialize)]
pub(crate) struct FullCargoMetadata {
    pub packages: Vec<FullMetaPackage>,
    #[serde(default)]
    pub workspace_members: Vec<String>,
    pub resolve: Option<FullMetaResolve>,
}

#[derive(Deserialize)]
pub(crate) struct FullMetaPackage {
    pub id: String,
    pub name: String,
    pub manifest_path: String,
}

#[derive(Deserialize)]
pub(crate) struct FullMetaResolve {
    pub nodes: Vec<FullMetaNode>,
}

#[derive(Deserialize)]
pub(crate) struct FullMetaNode {
    pub id: String,
    #[serde(default)]
    pub deps: Vec<FullMetaNodeDep>,
}

#[derive(Deserialize)]
pub(crate) struct FullMetaNodeDep {
    pub pkg: String,
    #[serde(default)]
    pub dep_kinds: Vec<FullMetaDepKind>,
}

#[derive(Deserialize)]
pub(crate) struct FullMetaDepKind {
    pub kind: Option<String>,
}
