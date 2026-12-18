//! F4 — Virtual Layer Peeling (`rove-review::layers`).
//!
//! Partitions 100% of changed files into 5 mutually exclusive read-only virtual layers
//! without rewriting Git history:
//! 1. `AssetsAndMeta` — Unity assets, shaders, textures, `.meta` (with sibling platform-block check)
//! 2. `GeneratedAndRefactor` — auto-generated files & F3 pure-refactor files
//! 3. `Contracts` — enums, interfaces, public type/method signature changes
//! 4. `CoreLogic` — substantive runtime logic (sorted by heat, optional AI sublayers when > 10 files)
//! 5. `Tests` — unit/integration test files (with deterministic zero-test alert when CoreLogic changed)

use crate::ai_bridge::CoreSublayerSuggestion;
use crate::blast_radius::BlastRadiusIndex;
use crate::entity_diff::{is_pure_refactor_file, EntityChangeKind, EntityDiff, EntityKind};
use crate::git_reader::{
    is_path_excluded, list_tree_dir_files, workspace_repository, TargetSource,
};
use crate::heatmap::HeatIndex;
use crate::model::{io_other, ChangeKind, ChangedFile, ReviewTarget, TextKey};
use rove_base::{Cancellation, Error, Result, WorkspacePath};
use rove_workspace::{Workspace, WorkspaceConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// The 5 mutually exclusive virtual review layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerId {
    AssetsAndMeta,
    GeneratedAndRefactor,
    Contracts,
    CoreLogic,
    Tests,
}

impl LayerId {
    /// Canonical display order in the Review sidebar.
    pub const ALL: [Self; 5] = [
        Self::AssetsAndMeta,
        Self::GeneratedAndRefactor,
        Self::Contracts,
        Self::CoreLogic,
        Self::Tests,
    ];

    pub const fn codicon(self) -> &'static str {
        match self {
            Self::AssetsAndMeta => "file-media",
            Self::GeneratedAndRefactor => "gear",
            Self::Contracts => "symbol-enum",
            Self::CoreLogic => "code",
            Self::Tests => "beaker",
        }
    }
}

/// Deterministic anomaly alert attached to a virtual layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LayerAlertKind {
    /// Added `.meta` file is missing platform override blocks present in sibling `.meta` files.
    MetaPlatformBlockMissing,
    /// CoreLogic changed while Tests layer is empty, and existing test files reference modified types.
    ZeroTestCoverage,
}

/// Concise, hover-tooltip-ready alert attached to a layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerAlert {
    pub kind: LayerAlertKind,
    pub path: Option<String>,
    pub summary: String,
    /// English fallback for logs and serialized payloads; the UI shows [`Self::detail_text`].
    pub detail_tooltip: String,
    /// Registered string key + arguments for the localized tooltip.
    #[serde(default)]
    pub detail_text: TextKey,
    pub related_paths: Vec<String>,
}

/// Optional AI-proposed business sublayer inside `CoreLogic` (only when > 10 CoreLogic files).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreSublayer {
    pub id: String,
    pub title: String,
    pub files: Vec<String>,
}

/// A single virtual layer in the review snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualLayer {
    pub id: LayerId,
    pub files: Vec<String>,
    pub alerts: Vec<LayerAlert>,
    pub sublayers: Vec<CoreSublayer>,
}

impl VirtualLayer {
    /// Empty layers without alerts are hidden in the sidebar.
    pub fn is_visible(&self) -> bool {
        !self.files.is_empty() || !self.alerts.is_empty()
    }
}

/// Classifies every file in `files` into one of the 5 mutually exclusive virtual layers
/// (guaranteed 100% coverage, zero duplicates, zero drops) and runs deterministic alerts.
#[allow(clippy::too_many_arguments)]
pub fn classify_layers(
    root: &Path,
    repo_prefix: &Path,
    target: &ReviewTarget,
    files: &[ChangedFile],
    entity_diffs: &[EntityDiff],
    blast_index: &BlastRadiusIndex,
    workspace: Option<&dyn Workspace>,
    cancel: &Cancellation,
) -> Result<Vec<VirtualLayer>> {
    cancel.check()?;
    let diff_by_path: HashMap<&str, &EntityDiff> =
        entity_diffs.iter().map(|d| (d.path.as_str(), d)).collect();

    let mut buckets: BTreeMap<LayerId, Vec<String>> = BTreeMap::new();
    for id in LayerId::ALL {
        buckets.insert(id, Vec::new());
    }

    for file in files {
        cancel.check()?;
        let path = file.path.as_str();
        let layer = classify_single_file(file, diff_by_path.get(path).copied());
        buckets.entry(layer).or_default().push(path.to_owned());
    }

    let mut layers: Vec<VirtualLayer> = LayerId::ALL
        .into_iter()
        .map(|id| VirtualLayer {
            id,
            files: buckets.remove(&id).unwrap_or_default(),
            alerts: Vec::new(),
            sublayers: Vec::new(),
        })
        .collect();

    // Deterministic check 1: `.meta` sibling platform-block consistency on AssetsAndMeta.
    let meta_alerts = check_meta_sibling_baselines(root, repo_prefix, target, files, cancel)?;
    if !meta_alerts.is_empty() {
        if let Some(layer) = layers.iter_mut().find(|l| l.id == LayerId::AssetsAndMeta) {
            layer.alerts.extend(meta_alerts);
        }
    }

    // Deterministic check 2: Zero-test alert when CoreLogic changed and Tests layer is empty.
    let core_files: Vec<String> = layers
        .iter()
        .find(|l| l.id == LayerId::CoreLogic)
        .map(|l| l.files.clone())
        .unwrap_or_default();
    let tests_empty = layers
        .iter()
        .find(|l| l.id == LayerId::Tests)
        .is_none_or(|l| l.files.is_empty());

    if !core_files.is_empty() && tests_empty {
        let source = TargetSource::for_target(root, target);
        let existing_tests = find_related_existing_tests(
            root,
            &source,
            &core_files,
            &diff_by_path,
            blast_index,
            workspace,
            cancel,
        )?;
        if !existing_tests.is_empty() {
            let preview: Vec<&str> = existing_tests.iter().take(6).map(String::as_str).collect();
            let more = existing_tests.len().saturating_sub(preview.len());
            let count = existing_tests.len().to_string();
            let files = preview.join(", ");
            let detail_text = if more > 0 {
                TextKey::new(
                    "review.layer.alert.zeroTestMore",
                    &[
                        ("count", count),
                        ("files", files),
                        ("more", more.to_string()),
                    ],
                )
            } else {
                TextKey::new(
                    "review.layer.alert.zeroTest",
                    &[("count", count), ("files", files)],
                )
            };
            let detail = if more > 0 {
                format!(
                    "{} existing test file(s) reference modified core types (0 test changes): {}, +{} more",
                    existing_tests.len(),
                    preview.join(", "),
                    more
                )
            } else {
                format!(
                    "{} existing test file(s) reference modified core types (0 test changes): {}",
                    existing_tests.len(),
                    preview.join(", ")
                )
            };
            if let Some(layer) = layers.iter_mut().find(|l| l.id == LayerId::Tests) {
                layer.alerts.push(LayerAlert {
                    kind: LayerAlertKind::ZeroTestCoverage,
                    path: None,
                    summary: format!("0 test edits ({} related)", existing_tests.len()),
                    detail_tooltip: detail,
                    detail_text,
                    related_paths: existing_tests,
                });
            }
        }
    }

    Ok(layers)
}

/// Sorts `CoreLogic` files by descending peak heat score (ties broken lexicographically).
pub fn sort_core_layer_by_heat(layers: &mut [VirtualLayer], heat_index: &HeatIndex) {
    if let Some(core) = layers.iter_mut().find(|l| l.id == LayerId::CoreLogic) {
        core.files.sort_by(|a, b| {
            let ha = heat_index.file(a).map_or(0, |f| f.peak_score);
            let hb = heat_index.file(b).map_or(0, |f| f.peak_score);
            hb.cmp(&ha).then_with(|| a.cmp(b))
        });
    }
}

/// Strictly validates and applies AI-proposed `core_sublayers` when `CoreLogic` has > 10 files.
///
/// Validation invariant:
/// - `CoreLogic.files.len() > 10`
/// - Every `CoreLogic` file appears in **exact one** sublayer (no duplicates, no missing files,
///   no hallucinated paths).
///
/// Returns `true` if accepted, or `false` (leaving `sublayers` untouched) on any violation.
pub fn apply_core_sublayers(
    layers: &mut [VirtualLayer],
    suggestions: &[CoreSublayerSuggestion],
) -> bool {
    let Some(core) = layers.iter_mut().find(|l| l.id == LayerId::CoreLogic) else {
        return false;
    };
    if core.files.len() <= 10 || suggestions.len() < 2 {
        return false;
    }

    let expected: BTreeSet<&str> = core.files.iter().map(String::as_str).collect();
    let mut covered: BTreeSet<&str> = BTreeSet::new();
    let mut validated = Vec::with_capacity(suggestions.len());

    for (idx, sub) in suggestions.iter().enumerate() {
        let title = sub.title.trim();
        if title.is_empty() || sub.files.is_empty() {
            return false;
        }
        let mut files = Vec::with_capacity(sub.files.len());
        for f in &sub.files {
            if !expected.contains(f.as_str()) {
                return false;
            }
            if !covered.insert(f.as_str()) {
                return false;
            }
            files.push(f.clone());
        }
        let id = if sub.id.trim().is_empty() {
            format!("core-sublayer-{}", idx + 1)
        } else {
            sub.id.trim().to_owned()
        };
        validated.push(CoreSublayer {
            id,
            title: title.to_owned(),
            files,
        });
    }

    if covered.len() != expected.len() {
        return false;
    }

    core.sublayers = validated;
    true
}

/// Builds a quick `path -> LayerId` map from `layers`.
pub fn file_layer_map(layers: &[VirtualLayer]) -> HashMap<String, LayerId> {
    let mut map = HashMap::new();
    for layer in layers {
        for f in &layer.files {
            map.insert(f.clone(), layer.id);
        }
    }
    map
}

/// Deterministic 5-rule classification for one file.
fn classify_single_file(file: &ChangedFile, entity_diff: Option<&EntityDiff>) -> LayerId {
    let path = file.path.as_str();
    let text = file
        .new_text
        .as_deref()
        .or(file.old_text.as_deref())
        .unwrap_or_default();

    // Rule 1: Assets & Unity metadata.
    if is_asset_or_meta_path(path) {
        return LayerId::AssetsAndMeta;
    }

    // Rule 2: Tests (path conventions or C# test attributes).
    if is_test_path(path) || has_test_attribute(text, file.language.as_ref()) {
        return LayerId::Tests;
    }

    // Rule 3: Auto-generated files or F3 pure-refactor files.
    if is_generated_file(path, text) || entity_diff.is_some_and(is_pure_refactor_file) {
        return LayerId::GeneratedAndRefactor;
    }

    // Rule 4: Contracts (enums, interfaces, public type/method signature changes).
    if let Some(diff) = entity_diff {
        if is_contract_file(diff) {
            return LayerId::Contracts;
        }
    }

    // Rule 5: CoreLogic (default catch-all ensuring 100% coverage conservation).
    LayerId::CoreLogic
}

pub(crate) fn is_asset_or_meta_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    const ASSET_EXTS: &[&str] = &[
        ".meta",
        ".prefab",
        ".unity",
        ".asset",
        ".png",
        ".jpg",
        ".jpeg",
        ".tga",
        ".psd",
        ".bmp",
        ".gif",
        ".webp",
        ".svg",
        ".exr",
        ".hdr",
        ".tif",
        ".tiff",
        ".spriteatlas",
        ".spriteatlasv2",
        ".shader",
        ".cginc",
        ".hlsl",
        ".compute",
        ".mat",
        ".physicmaterial",
        ".physicsmaterial2d",
        ".fbx",
        ".obj",
        ".blend",
        ".mesh",
        ".anim",
        ".controller",
        ".overridecontroller",
        ".mask",
        ".wav",
        ".mp3",
        ".ogg",
        ".aiff",
        ".ttf",
        ".otf",
        ".fontsettings",
        ".rendertexture",
        ".cubemap",
        ".lighting",
        ".lightingdata",
        ".terrainlayer",
        ".guiskin",
        ".mixer",
        ".playable",
        ".signal",
        ".timeline",
        ".preset",
        ".bytes",
        ".bnk",
    ];
    ASSET_EXTS.iter().any(|ext| lower.ends_with(ext))
}

pub(crate) fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let segments: Vec<&str> = lower.split('/').collect();
    if segments.iter().any(|seg| {
        matches!(
            *seg,
            "tests" | "test" | "editmode" | "playmode" | "__tests__" | "specs"
        )
    }) {
        return true;
    }
    let file_name = segments.last().copied().unwrap_or_default();
    let stem = file_name.rsplit_once('.').map_or(file_name, |(s, _)| s);
    stem.ends_with("tests")
        || stem.ends_with("test")
        || stem.ends_with("_tests")
        || stem.ends_with("_test")
        || stem.ends_with(".test")
        || stem.ends_with(".spec")
}

pub(crate) fn has_test_attribute(text: &str, language: &str) -> bool {
    if language != "csharp" {
        return false;
    }
    text.contains("[Test]")
        || text.contains("[TestFixture]")
        || text.contains("[UnityTest]")
        || text.contains("[Fact]")
        || text.contains("[Theory]")
}

fn is_generated_file(path: &str, text: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower
        .split('/')
        .any(|seg| matches!(seg, "scriptauto" | "generated" | "autogen" | "obj"))
    {
        return true;
    }
    if lower.ends_with(".g.cs")
        || lower.ends_with(".generated.cs")
        || lower.ends_with(".designer.cs")
        || lower.ends_with(".pb.cs")
    {
        return true;
    }
    for line in text.lines().take(20) {
        let l = line.to_ascii_lowercase();
        if l.contains("<auto-generated")
            || l.contains("auto-generated")
            || l.contains("generated by")
            || l.contains("do not edit")
        {
            return true;
        }
    }
    false
}

fn is_contract_file(diff: &EntityDiff) -> bool {
    let changed: Vec<_> = diff
        .entities
        .iter()
        .filter(|e| {
            matches!(
                e.change,
                EntityChangeKind::Added | EntityChangeKind::Removed | EntityChangeKind::Modified
            )
        })
        .collect();
    if changed.is_empty() {
        return false;
    }

    // Any changed Enum or Interface directly classifies the file into Contracts.
    if changed
        .iter()
        .any(|e| matches!(e.kind, EntityKind::Enum | EntityKind::Interface))
    {
        return true;
    }

    // Any public/protected signature change (without purely private/body-only logic dominating)
    // classifies as Contracts.
    let has_public_sig_change = changed.iter().any(|e| {
        e.visibility.is_public_api()
            && e.signature_changed
            && matches!(
                e.kind,
                EntityKind::Class
                    | EntityKind::Struct
                    | EntityKind::Method
                    | EntityKind::Property
                    | EntityKind::Event
                    | EntityKind::Constructor
            )
    });
    if !has_public_sig_change {
        return false;
    }

    // If it's a brand-new class with real method bodies (e.g. a new service/controller),
    // treat as CoreLogic unless it has no method implementations (DTO/struct/contract).
    let all_added = changed.iter().all(|e| e.change == EntityChangeKind::Added);
    if all_added {
        let has_method_bodies = changed
            .iter()
            .any(|e| matches!(e.kind, EntityKind::Method) && e.added_control_flow_branches > 0);
        let has_any_methods = changed.iter().any(|e| matches!(e.kind, EntityKind::Method));
        if has_method_bodies || has_any_methods {
            return false;
        }
    }

    true
}

// ------------------------------------------------------------------ Deterministic `.meta` Baseline Check

fn check_meta_sibling_baselines(
    root: &Path,
    repo_prefix: &Path,
    target: &ReviewTarget,
    files: &[ChangedFile],
    cancel: &Cancellation,
) -> Result<Vec<LayerAlert>> {
    let mut alerts = Vec::new();
    let repo_for_commit = match target {
        ReviewTarget::Commit(_) => workspace_repository(root).ok().map(|(r, _)| r),
        ReviewTarget::WorkingTree => None,
    };

    for file in files {
        cancel.check()?;
        if file.kind != ChangeKind::Added {
            continue;
        }
        let path = file.path.as_str();
        let Some(asset_ext) = texture_meta_extension(path) else {
            continue;
        };
        let Some(new_text) = file.new_text.as_deref() else {
            continue;
        };

        let (parent_dir, file_name) = match path.rsplit_once('/') {
            Some((dir, name)) => (dir, name),
            None => ("", path),
        };

        let siblings = collect_sibling_meta_files(
            root,
            repo_prefix,
            target,
            repo_for_commit.as_ref(),
            parent_dir,
            file_name,
            asset_ext,
        );
        if siblings.is_empty() {
            continue;
        }

        let mut target_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut sibling_paths = Vec::new();
        for (sib_path, sib_text) in &siblings {
            let platforms = parse_meta_platform_targets(sib_text);
            if !platforms.is_empty() {
                sibling_paths.push(sib_path.clone());
                for p in platforms {
                    *target_counts.entry(p).or_default() += 1;
                }
            }
        }
        if target_counts.is_empty() {
            continue;
        }

        let min_votes = siblings.len().div_ceil(2);
        let expected_platforms: BTreeSet<String> = target_counts
            .into_iter()
            .filter(|(_, count)| *count >= min_votes)
            .map(|(name, _)| name)
            .collect();

        let actual_platforms = parse_meta_platform_targets(new_text);
        let missing: Vec<String> = expected_platforms
            .difference(&actual_platforms)
            .cloned()
            .collect();

        if !missing.is_empty() {
            alerts.push(LayerAlert {
                kind: LayerAlertKind::MetaPlatformBlockMissing,
                path: Some(path.to_owned()),
                summary: format!("Missing platform block: {}", missing.join(", ")),
                detail_tooltip: format!(
                    "`{path}` is missing platform override block(s) [{}] present in {} sibling `*{asset_ext}` file(s) in `{}`",
                    missing.join(", "),
                    sibling_paths.len(),
                    if parent_dir.is_empty() { "." } else { parent_dir }
                ),
                detail_text: TextKey::new(
                    "review.layer.alert.metaPlatform",
                    &[
                        ("path", path.to_owned()),
                        ("platforms", missing.join(", ")),
                        ("count", sibling_paths.len().to_string()),
                        ("ext", asset_ext.to_string()),
                        (
                            "dir",
                            if parent_dir.is_empty() { "." } else { parent_dir }.to_owned(),
                        ),
                    ],
                ),
                related_paths: sibling_paths,
            });
        }
    }

    Ok(alerts)
}

fn texture_meta_extension(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    [
        ".png.meta",
        ".jpg.meta",
        ".jpeg.meta",
        ".tga.meta",
        ".psd.meta",
        ".exr.meta",
        ".bmp.meta",
    ]
    .into_iter()
    .find(|ext| lower.ends_with(ext))
}

fn collect_sibling_meta_files(
    root: &Path,
    repo_prefix: &Path,
    target: &ReviewTarget,
    repo_for_commit: Option<&git2::Repository>,
    parent_dir: &str,
    self_name: &str,
    asset_ext: &str,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    match target {
        ReviewTarget::Commit(rev) => {
            if let Some(repo) = repo_for_commit {
                let rel_dir = if parent_dir.is_empty() {
                    repo_prefix.to_path_buf()
                } else {
                    repo_prefix.join(parent_dir)
                };
                if let Ok(entries) = list_tree_dir_files(repo, rev, &rel_dir) {
                    for (name, bytes) in entries {
                        if name == self_name || !name.to_ascii_lowercase().ends_with(asset_ext) {
                            continue;
                        }
                        if let Ok(text) = String::from_utf8(bytes) {
                            let full = if parent_dir.is_empty() {
                                name
                            } else {
                                format!("{parent_dir}/{name}")
                            };
                            out.push((full, text));
                        }
                    }
                }
            }
        }
        ReviewTarget::WorkingTree => {
            let dir_path = if parent_dir.is_empty() {
                root.to_path_buf()
            } else {
                root.join(parent_dir)
            };
            if let Ok(entries) = fs::read_dir(&dir_path) {
                for entry in entries.flatten() {
                    let name_os = entry.file_name();
                    let Some(name) = name_os.to_str() else {
                        continue;
                    };
                    if name == self_name || !name.to_ascii_lowercase().ends_with(asset_ext) {
                        continue;
                    }
                    if let Ok(text) = fs::read_to_string(entry.path()) {
                        let full = if parent_dir.is_empty() {
                            name.to_owned()
                        } else {
                            format!("{parent_dir}/{name}")
                        };
                        out.push((full, text));
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Extracts Unity `.meta` `platformSettings` `buildTarget` names (excluding `DefaultTexturePlatform`).
pub fn parse_meta_platform_targets(meta_text: &str) -> BTreeSet<String> {
    let mut targets = BTreeSet::new();
    let mut in_platform_settings = false;
    let mut section_indent = 0usize;

    for raw_line in meta_text.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start_matches(' ').len();
        if let Some(rest_raw) = trimmed.strip_prefix("platformSettings:") {
            let rest = rest_raw.trim();
            if rest == "[]" {
                in_platform_settings = false;
            } else {
                in_platform_settings = true;
                section_indent = indent;
            }
            continue;
        }
        if in_platform_settings {
            if indent <= section_indent && !trimmed.starts_with('-') {
                in_platform_settings = false;
                continue;
            }
            let body = trimmed.trim_start_matches('-').trim();
            if let Some(val) = body.strip_prefix("buildTarget:") {
                let target = val.trim().trim_matches('"').trim_matches('\'');
                if !target.is_empty()
                    && !target.eq_ignore_ascii_case("DefaultTexturePlatform")
                    && !target.eq_ignore_ascii_case("Default")
                {
                    targets.insert(target.to_owned());
                }
            }
        }
    }
    targets
}

// ------------------------------------------------------------------ Deterministic Zero-Test Check

fn find_related_existing_tests(
    root: &Path,
    source: &TargetSource,
    core_files: &[String],
    diff_by_path: &HashMap<&str, &EntityDiff>,
    blast_index: &BlastRadiusIndex,
    workspace: Option<&dyn Workspace>,
    cancel: &Cancellation,
) -> Result<Vec<String>> {
    let mut related: BTreeSet<String> = BTreeSet::new();

    // 1. Reuse exact/approximate untouched test matches from F5 BlastRadiusIndex.
    for path in core_files {
        if let Some(tests) = blast_index.untouched_tests_by_file.get(path) {
            for t in tests {
                related.insert(t.clone());
            }
        }
    }
    if !related.is_empty() {
        return Ok(related.into_iter().collect());
    }

    // 2. Fallback: collect modified type names in CoreLogic and scan untouched workspace test files
    // strictly filtered via `Workspace::rules` (never `.gitignore`).
    let mut type_names: BTreeSet<String> = BTreeSet::new();
    for path in core_files {
        if let Some(diff) = diff_by_path.get(path.as_str()) {
            for ent in &diff.entities {
                if ent.kind.is_type() && ent.name.len() >= 3 {
                    type_names.insert(ent.name.clone());
                }
                if let Some(container) = &ent.container {
                    if container.len() >= 3 {
                        type_names.insert(container.clone());
                    }
                }
            }
        }
        if let Some(stem) = path
            .rsplit('/')
            .next()
            .and_then(|f| f.rsplit_once('.').map(|(s, _)| s))
        {
            if stem.len() >= 3 {
                type_names.insert(stem.to_owned());
            }
        }
    }
    if type_names.is_empty() {
        return Ok(Vec::new());
    }

    let fallback_exclude = WorkspaceConfig::default().exclude;
    // Commit targets enumerate and read that commit's tree, never today's working disk.
    let test_candidates = match source.list_files() {
        Some(files) => files
            .into_iter()
            .filter(|p| {
                is_test_path(p.as_str()) && !is_path_excluded(p, workspace, &fallback_exclude)
            })
            .map(|p| p.as_str().to_owned())
            .collect(),
        None => collect_workspace_test_files(root, workspace, &fallback_exclude, cancel)?,
    };
    for rel_path in test_candidates {
        cancel.check()?;
        let Some(content) = source.read_to_string(&rel_path) else {
            continue;
        };
        if type_names.iter().any(|t| contains_whole_word(&content, t)) {
            related.insert(rel_path);
        }
    }

    Ok(related.into_iter().collect())
}

fn collect_workspace_test_files(
    root: &Path,
    workspace: Option<&dyn Workspace>,
    fallback_exclude: &rove_workspace::RuleSet,
    cancel: &Cancellation,
) -> Result<Vec<String>> {
    if let Some(ws) = workspace {
        if let Ok(entries) = ws.files(0..usize::MAX) {
            if entries.complete && !entries.items.is_empty() {
                let mut out = Vec::new();
                for entry in entries.items.iter() {
                    cancel.check()?;
                    if is_test_path(entry.path.as_str())
                        && !is_path_excluded(&entry.path, workspace, fallback_exclude)
                    {
                        out.push(entry.path.as_str().to_owned());
                    }
                }
                return Ok(out);
            }
        }
    }

    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        cancel.check()?;
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(rel) = p.strip_prefix(root) else {
                continue;
            };
            let Some(rel_str) = rel.to_str() else {
                continue;
            };
            let normalized = rel_str.replace('\\', "/");
            let Ok(ws_path) = WorkspacePath::new(&normalized) else {
                continue;
            };
            if is_path_excluded(&ws_path, workspace, fallback_exclude) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() && is_test_path(&normalized) {
                out.push(normalized);
            }
        }
    }
    Ok(out)
}

pub(crate) fn contains_whole_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let before_ok = abs == 0 || !is_ident_byte(bytes[abs - 1]);
        let after_idx = abs + needle.len();
        let after_ok = after_idx >= bytes.len() || !is_ident_byte(bytes[after_idx]);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

// ------------------------------------------------------------------ Persisted Progress Store

/// Persisted peeled layers & reviewed files for a specific `(base_oid, target_key)` range.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RangeReviewProgress {
    pub peeled_layers: BTreeSet<LayerId>,
    pub reviewed_files: BTreeSet<String>,
}

/// Persisted review progress file (`review-state.json`) for one workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewProgressState {
    pub version: u32,
    pub workspace_key: String,
    /// Keyed by `"{base_oid}::{target_key}"`.
    pub ranges: BTreeMap<String, RangeReviewProgress>,
}

impl ReviewProgressState {
    pub fn new(workspace_key: impl Into<String>) -> Self {
        Self {
            version: 1,
            workspace_key: workspace_key.into(),
            ranges: BTreeMap::new(),
        }
    }

    pub fn range_key(base_oid: &str, target_key: &str) -> String {
        format!("{base_oid}::{target_key}")
    }

    pub fn progress(&self, base_oid: &str, target_key: &str) -> RangeReviewProgress {
        self.progress_ref(base_oid, target_key)
            .cloned()
            .unwrap_or_default()
    }

    /// Borrowing variant of [`Self::progress`] for per-frame callers (no clone).
    pub fn progress_ref(&self, base_oid: &str, target_key: &str) -> Option<&RangeReviewProgress> {
        self.ranges.get(&Self::range_key(base_oid, target_key))
    }

    pub fn set_layer_peeled(
        &mut self,
        base_oid: &str,
        target_key: &str,
        layer: LayerId,
        peeled: bool,
    ) {
        let entry = self
            .ranges
            .entry(Self::range_key(base_oid, target_key))
            .or_default();
        if peeled {
            entry.peeled_layers.insert(layer);
        } else {
            entry.peeled_layers.remove(&layer);
        }
    }

    pub fn set_file_reviewed(
        &mut self,
        base_oid: &str,
        target_key: &str,
        path: impl Into<String>,
        reviewed: bool,
    ) {
        let entry = self
            .ranges
            .entry(Self::range_key(base_oid, target_key))
            .or_default();
        let path = path.into();
        if reviewed {
            entry.reviewed_files.insert(path);
        } else {
            entry.reviewed_files.remove(&path);
        }
    }

    /// Computes remaining unreviewed files across unpeeled layers (for the Activity Bar badge).
    pub fn remaining_unreviewed_count(
        &self,
        layers: &[VirtualLayer],
        base_oid: &str,
        target_key: &str,
    ) -> usize {
        let Some(prog) = self.progress_ref(base_oid, target_key) else {
            return layers.iter().map(|l| l.files.len()).sum();
        };
        layers
            .iter()
            .filter(|l| !prog.peeled_layers.contains(&l.id))
            .flat_map(|l| l.files.iter())
            .filter(|f| !prog.reviewed_files.contains(*f))
            .count()
    }
}

/// JSON file store for per-workspace review peeling & file-reviewed state.
#[derive(Clone, Debug)]
pub struct ReviewProgressStore {
    workspace_key: String,
    state_file: PathBuf,
}

impl ReviewProgressStore {
    /// Creates a store rooted at `<base_dir>/<workspace_key>/review-state.json` (ideal for tests).
    pub fn with_base_dir(base_dir: impl Into<PathBuf>, workspace_key: impl Into<String>) -> Self {
        let workspace_key = sanitize_workspace_key(&workspace_key.into());
        let state_file = base_dir
            .into()
            .join(&workspace_key)
            .join("review-state.json");
        Self {
            workspace_key,
            state_file,
        }
    }

    /// Creates a store pointing directly to a specific `review-state.json` file path.
    pub fn at_file(state_file: impl Into<PathBuf>, workspace_key: impl Into<String>) -> Self {
        Self {
            workspace_key: sanitize_workspace_key(&workspace_key.into()),
            state_file: state_file.into(),
        }
    }

    /// Default Rove location: `%APPDATA%\Rove\workspaceStorage\<workspace_key>\review-state.json`.
    pub fn default_for_workspace(workspace_root: &Path) -> Self {
        let key = workspace_key_for_path(workspace_root);
        let base_dir = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Rove")
            .join("workspaceStorage");
        Self::with_base_dir(base_dir, key)
    }

    pub fn workspace_key(&self) -> &str {
        &self.workspace_key
    }

    pub fn state_file_path(&self) -> &Path {
        &self.state_file
    }

    pub fn load(&self) -> Result<ReviewProgressState> {
        match fs::read_to_string(&self.state_file) {
            Ok(raw) => {
                let mut state: ReviewProgressState =
                    serde_json::from_str(&raw).map_err(|e| io_other(e.to_string()))?;
                if state.workspace_key.is_empty() {
                    state.workspace_key = self.workspace_key.clone();
                }
                Ok(state)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(ReviewProgressState::new(self.workspace_key.clone()))
            }
            Err(err) => Err(Error::from(err)),
        }
    }

    pub fn save(&self, state: &ReviewProgressState) -> Result<()> {
        if let Some(parent) = self.state_file.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = serde_json::to_string_pretty(state).map_err(|e| io_other(e.to_string()))?;
        let tmp_path = self.state_file.with_extension("json.tmp");
        fs::write(&tmp_path, encoded)?;
        // On Windows, rename fails if target exists; remove or replace cleanly.
        if self.state_file.exists() {
            let _ = fs::remove_file(&self.state_file);
        }
        fs::rename(&tmp_path, &self.state_file)?;
        Ok(())
    }

    pub fn set_layer_peeled(
        &self,
        base_oid: &str,
        target_key: &str,
        layer: LayerId,
        peeled: bool,
    ) -> Result<ReviewProgressState> {
        let mut state = self.load()?;
        state.set_layer_peeled(base_oid, target_key, layer, peeled);
        self.save(&state)?;
        Ok(state)
    }

    pub fn set_file_reviewed(
        &self,
        base_oid: &str,
        target_key: &str,
        path: impl Into<String>,
        reviewed: bool,
    ) -> Result<ReviewProgressState> {
        let mut state = self.load()?;
        state.set_file_reviewed(base_oid, target_key, path, reviewed);
        self.save(&state)?;
        Ok(state)
    }
}

/// Deterministic, path-safe workspace key derived from canonicalized workspace root.
pub fn workspace_key_for_path(root: &Path) -> String {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let text = canonical.to_string_lossy().to_ascii_lowercase();
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let slug = root
        .file_name()
        .and_then(|s| s.to_str())
        .map(sanitize_workspace_key)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "workspace".to_owned());
    format!("{slug}-{hash:016x}")
}

fn sanitize_workspace_key(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_owned()
    } else {
        cleaned
    }
}
