//! End-to-end integration tests for all 6 Rove Review Workbench engines (`crates/rove-review`).

use git2::{Oid, Repository, Signature};
use rove_ai::{AiConfig, AiService, MockAiProvider, ProbeReport};
use rove_base::{
    Cancellation, Error, Events, Line, NoEvents, Position, Resource, Result, Span, TextRange,
    Utf8Column, Version, WorkspacePath,
};
use rove_lang_cs::query::{
    CsQueries, EmptyCsQueries, Hover, NavigationKind, Precision, QueryPoint, QueryResult,
    SemanticToken, Target, WorkspaceSymbol,
};
use rove_review::ai_bridge::{
    AiFeatureFlags, BlastPrioritySuggestion, CanvasSelectionSuggestion, CoreSublayerSuggestion,
    HeatAdjustment, NoopAiEnricher, ReviewAiContext, ReviewAiEnhancement, ReviewAiEnricher,
    RoveAiEnricher,
};
use rove_review::blast_radius::{BlastRelation, BlastRing, BlastRiskTag};
use rove_review::canvas::{pull_detour_card, CanvasEdgeKind};
use rove_review::entity_diff::{
    analyze_file, is_pure_refactor_file, EntityChangeKind, RefactorKind,
};
use rove_review::git_reader::{
    detect_base_commit, list_branch_commits, read_changes, workspace_repository,
};
use rove_review::heatmap::{apply_ai_adjustments, HeatFilter, HeatLevel, PURE_REFACTOR_HEAT_CAP};
use rove_review::layers::{apply_core_sublayers, LayerAlertKind, LayerId, ReviewProgressStore};
use rove_review::model::{
    BlastPayload, CanvasPayload, ChangeKind, GitRev, LineSpan, PrecisionTag, ReviewRange,
    ReviewTarget, SequencePayload, SourceAnchor,
};
use rove_review::sequence::{SequenceDelta, SequenceSource, TracePair};
use rove_review::{ReviewEngine, ReviewOptions};
use rove_syntax::Symbol;
use rove_workspace::{Entries, Entry, EntryKind, FileEvents, FileRules, RuleSet, Workspace};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;

// ------------------------------------------------------------------ Test Fixtures & Fakes

struct TestRepo {
    dir: TempDir,
    repo: Repository,
}

impl TestRepo {
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let repo = Repository::init(dir.path()).expect("git init");
        // Ensure default branch is `main` regardless of host git config.
        let mut cfg = repo.config().expect("git config");
        cfg.set_str("user.name", "Rove Test").unwrap();
        cfg.set_str("user.email", "test@rove.local").unwrap();
        Self { dir, repo }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.dir.path().join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
    }

    fn commit_all(&self, message: &str) -> Oid {
        let mut index = self.repo.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = self.repo.find_tree(tree_id).unwrap();
        let sig = Signature::now("Rove Test", "test@rove.local").unwrap();
        let parent = self.repo.head().ok().and_then(|h| h.peel_to_commit().ok());
        let parents: Vec<&git2::Commit<'_>> = parent.iter().collect();
        let oid = self
            .repo
            .commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)
            .unwrap();
        // Ensure `refs/heads/main` exists on first commit.
        if self
            .repo
            .find_branch("main", git2::BranchType::Local)
            .is_err()
        {
            let commit = self.repo.find_commit(oid).unwrap();
            self.repo.branch("main", &commit, true).unwrap();
            self.repo.set_head("refs/heads/main").unwrap();
        }
        oid
    }

    fn checkout_new_branch(&self, name: &str) {
        let head = self.repo.head().unwrap().peel_to_commit().unwrap();
        self.repo.branch(name, &head, true).unwrap();
        self.repo.set_head(&format!("refs/heads/{name}")).unwrap();
    }
}

/// Minimal `Workspace` fake supporting custom `files.exclude` rules (never `.gitignore`).
struct FakeWorkspace {
    exclude: RuleSet,
    files: Vec<Entry>,
}

impl FakeWorkspace {
    fn from_patterns(patterns: &[&str], root: &Path) -> Self {
        let map: BTreeMap<String, rove_base::Value> = patterns
            .iter()
            .map(|p| ((*p).to_owned(), rove_base::Value::Bool(true)))
            .collect();
        let exclude = RuleSet::from_value(&rove_base::Value::Object(Arc::new(map))).unwrap();
        let mut files = Vec::new();
        collect_files(root, root, &exclude, &mut files);
        Self { exclude, files }
    }
}

fn collect_files(root: &Path, dir: &Path, exclude: &RuleSet, out: &mut Vec<Entry>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        let Ok(rel) = p.strip_prefix(root) else {
            continue;
        };
        let Some(rel_s) = rel.to_str() else { continue };
        let norm = rel_s.replace('\\', "/");
        if norm == ".git" || norm.starts_with(".git/") || exclude.is_excluded(&norm) {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            collect_files(root, &p, exclude, out);
        } else if ft.is_file() {
            if let Ok(wp) = WorkspacePath::new(&norm) {
                out.push(Entry {
                    path: wp,
                    kind: EntryKind::File,
                });
            }
        }
    }
}

impl Workspace for FakeWorkspace {
    fn revision(&self) -> Version {
        Version(1)
    }

    fn files(&self, range: std::ops::Range<usize>) -> Result<Entries> {
        let end = range.end.min(self.files.len());
        let start = range.start.min(end);
        Ok(Entries {
            items: Arc::from(self.files[start..end].to_vec()),
            complete: true,
        })
    }

    fn children(
        &self,
        _: Option<&WorkspacePath>,
        range: std::ops::Range<usize>,
    ) -> Result<Entries> {
        self.files(range)
    }

    fn rules(&self, path: &WorkspacePath) -> Result<FileRules> {
        let excluded = path.as_str() == ".git"
            || path.as_str().starts_with(".git/")
            || self.exclude.is_excluded(path.as_str());
        Ok(FileRules {
            excluded,
            read_only: Arc::from([]),
        })
    }

    fn changes(&self) -> &dyn Events<FileEvents> {
        &NoEvents
    }
}

/// Deterministic fake `CsQueries` returning exact navigation targets by `(path, line, kind)`.
struct FakeCsQueries {
    precision: Precision,
    /// Keyed by `(workspace_path, kind_discriminant)` -> targets.
    targets: HashMap<(String, &'static str), Vec<Target>>,
    definition_target: Option<Target>,
}

impl FakeCsQueries {
    fn new(precision: Precision) -> Self {
        Self {
            precision,
            targets: HashMap::new(),
            definition_target: None,
        }
    }

    fn add_target(&mut self, from_path: &str, kind: NavigationKind, to_path: &str, line: u64) {
        let pos = Position {
            line: Line(line),
            column: Utf8Column(4),
        };
        let range = Span::new(pos, pos).unwrap();
        let target = Target {
            resource: Resource::Workspace(WorkspacePath::new(to_path).unwrap()),
            range: range.clone(),
            selection: range,
        };
        self.targets
            .entry((from_path.to_owned(), nav_key(kind)))
            .or_default()
            .push(target);
    }

    fn with_definition(mut self, to_path: &str, line: u64) -> Self {
        let pos = Position {
            line: Line(line),
            column: Utf8Column(0),
        };
        let range = Span::new(pos, pos).unwrap();
        self.definition_target = Some(Target {
            resource: Resource::Workspace(WorkspacePath::new(to_path).unwrap()),
            range: range.clone(),
            selection: range,
        });
        self
    }
}

fn nav_key(kind: NavigationKind) -> &'static str {
    match kind {
        NavigationKind::Definition => "def",
        NavigationKind::TypeDefinition => "typedef",
        NavigationKind::References => "refs",
        NavigationKind::Implementations => "impl",
        NavigationKind::DerivedTypes => "derived",
        NavigationKind::BaseTypes => "base",
        NavigationKind::Overrides => "overrides",
    }
}

impl CsQueries for FakeCsQueries {
    fn navigate(
        &self,
        kind: NavigationKind,
        point: &QueryPoint,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[Target]>>> {
        cancel.check()?;
        if matches!(kind, NavigationKind::Definition) {
            if let Some(t) = &self.definition_target {
                return Ok(QueryResult {
                    value: Arc::from([t.clone()]),
                    precision: self.precision,
                    reason: None,
                    version: Some(point.version),
                    index_generation: 1,
                });
            }
        }
        let path = match &point.resource {
            Resource::Workspace(ws) => ws.as_str().to_owned(),
            _ => String::new(),
        };
        let hits = self
            .targets
            .get(&(path, nav_key(kind)))
            .cloned()
            .unwrap_or_default();
        Ok(QueryResult {
            value: hits.into(),
            precision: self.precision,
            reason: None,
            version: Some(point.version),
            index_generation: 1,
        })
    }

    fn hover(&self, _: &QueryPoint, cancel: &Cancellation) -> Result<QueryResult<Option<Hover>>> {
        cancel.check()?;
        Err(Error::NotReady)
    }

    fn file_symbols(
        &self,
        _: &Resource,
        _: Version,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[Symbol]>>> {
        cancel.check()?;
        Err(Error::NotReady)
    }

    fn workspace_symbols(
        &self,
        _: &str,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[WorkspaceSymbol]>>> {
        cancel.check()?;
        Err(Error::NotReady)
    }

    fn semantic_tokens(
        &self,
        _: &Resource,
        _: Version,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[SemanticToken]>>> {
        cancel.check()?;
        Err(Error::NotReady)
    }

    fn inactive_regions(
        &self,
        _: &Resource,
        _: Version,
        cancel: &Cancellation,
    ) -> Result<QueryResult<Arc<[TextRange]>>> {
        cancel.check()?;
        Err(Error::NotReady)
    }
}

// ------------------------------------------------------------------ 1. Git Reader & Rules

#[test]
fn git_reader_respects_workspace_rules_never_gitignore_and_reads_commit_blobs() {
    let tr = TestRepo::new();
    tr.write(".gitignore", "*.ignored_cs\n");
    tr.write(
        "Assets/Core.cs",
        "public class Core { public int V = 1; }\n",
    );
    tr.write("Assets/Excluded/Skip.cs", "public class Skip {}\n");
    let base_oid = tr.commit_all("initial main");

    tr.checkout_new_branch("feat/test");
    tr.write(
        "Assets/Core.cs",
        "public class Core { public int V = 2; }\n",
    );
    tr.write(
        "Assets/Excluded/Skip.cs",
        "public class Skip { int x = 1; }\n",
    );
    let head_oid = tr.commit_all("branch commit");

    // Mutate working tree AFTER commit (must NOT bleed into `ReviewTarget::Commit(head_oid)`!)
    tr.write(
        "Assets/Core.cs",
        "public class Core { public int V = 999; }\n",
    );
    // Add an untracked file matching `.gitignore` — MUST still be visible because Rove ignores `.gitignore`!
    tr.write("Assets/Visible.ignored_cs", "public class Visible {}\n");

    let (repo, prefix) = workspace_repository(tr.root()).unwrap();
    assert!(prefix.as_os_str().is_empty());

    let detected = detect_base_commit(&repo, None).unwrap();
    assert_eq!(detected.as_str(), base_oid.to_string());

    let commits = list_branch_commits(&repo, Some(&detected), 10).unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].oid, head_oid.to_string());

    let ws = FakeWorkspace::from_patterns(&["**/Excluded/**"], tr.root());
    let cancel = Cancellation::default();

    // Commit target: strictly reads Git blobs (V = 2, NOT working disk V = 999) and excludes Excluded/**.
    let commit_range = ReviewRange {
        base: GitRev(base_oid.to_string()),
        target: ReviewTarget::Commit(head_oid.to_string()),
    };
    let commit_changes = read_changes(tr.root(), &commit_range, Some(&ws), true, &cancel).unwrap();
    assert_eq!(commit_changes.files.len(), 1);
    assert_eq!(commit_changes.files[0].path.as_str(), "Assets/Core.cs");
    assert!(commit_changes.files[0]
        .new_text
        .as_deref()
        .unwrap()
        .contains("V = 2"));
    assert!(!commit_changes.files[0]
        .new_text
        .as_deref()
        .unwrap()
        .contains("999"));

    // WorkingTree target: sees V = 999 AND `Assets/Visible.ignored_cs` (proving `.gitignore` not read),
    // while still excluding `Assets/Excluded/Skip.cs` via `Workspace::rules`.
    let wt_range = ReviewRange {
        base: GitRev(base_oid.to_string()),
        target: ReviewTarget::WorkingTree,
    };
    let wt_changes = read_changes(tr.root(), &wt_range, Some(&ws), true, &cancel).unwrap();
    let paths: BTreeSet<&str> = wt_changes.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains("Assets/Core.cs"));
    assert!(
        paths.contains("Assets/Visible.ignored_cs"),
        "must not read .gitignore"
    );
    assert!(
        !paths.contains("Assets/Excluded/Skip.cs"),
        "must respect Workspace::rules"
    );
    assert!(wt_changes
        .files
        .iter()
        .find(|f| f.path.as_str() == "Assets/Core.cs")
        .unwrap()
        .new_text
        .as_deref()
        .unwrap()
        .contains("V = 999"));
}

// ------------------------------------------------------------------ 2. F3 Entity & Refactoring Diff

#[test]
fn f3_folds_move_and_rename_while_exposing_one_line_logic_change() {
    let tr = TestRepo::new();
    let before_cs = r#"using System;
namespace Game.Research
{
    public class ResearchPanel
    {
        private int m_Tree;

        public void BuildTreeNodes()
        {
            var count = m_Tree + 1;
            Render(count);
        }

        public int ComputeScore(int bonus)
        {
            return m_Tree + bonus;
        }

        private void Render(int n)
        {
            Console.WriteLine(n);
        }
    }
}
"#;

    // Move BuildTreeNodes below Render, rename m_Tree -> m_ResearchTree everywhere,
    // and insert ONE real logic branch (`if (bonus < 0) return 0;`) in ComputeScore!
    let after_cs = r#"using System;
namespace Game.Research
{
    public class ResearchPanel
    {
        private int m_ResearchTree;

        public int ComputeScore(int bonus)
        {
            if (bonus < 0) return 0;
            return m_ResearchTree + bonus;
        }

        private void Render(int n)
        {
            Console.WriteLine(n);
        }

        public void BuildTreeNodes()
        {
            var count = m_ResearchTree + 1;
            Render(count);
        }
    }
}
"#;

    let format_before = "using System;\nusing System.Text;\npublic class Util {\n    public int Add(int a, int b) { return a + b; }\n}\n";
    let format_after = "using System.Text;\nusing System;\n// Added comment only\npublic class Util {\n    public int Add(int a, int b)\n    {\n        return a + b;\n    }\n}\n";

    tr.write("Assets/Scripts/ResearchPanel.cs", before_cs);
    tr.write("Assets/Scripts/Util.cs", format_before);
    let base = tr.commit_all("base");
    tr.checkout_new_branch("feat/f3");
    tr.write("Assets/Scripts/ResearchPanel.cs", after_cs);
    tr.write("Assets/Scripts/Util.cs", format_after);
    let head = tr.commit_all("refactor + 1 logic line");

    let cancel = Cancellation::default();
    let changes = read_changes(
        tr.root(),
        &ReviewRange {
            base: GitRev(base.to_string()),
            target: ReviewTarget::Commit(head.to_string()),
        },
        None,
        false,
        &cancel,
    )
    .unwrap();

    // 1. Format-only + using reorder file is classified as pure refactor.
    let util_file = changes
        .files
        .iter()
        .find(|f| f.path.as_str() == "Assets/Scripts/Util.cs")
        .unwrap();
    let util_diff = analyze_file(util_file, &cancel).unwrap();
    assert!(util_diff.is_file_format_only);
    assert!(is_pure_refactor_file(&util_diff));
    assert!(util_diff
        .folds
        .iter()
        .any(|f| f.kind == RefactorKind::FormatOnly));

    // 2. ResearchPanel: field rename + moved method folded; ComputeScore logic change exposed!
    let panel_file = changes
        .files
        .iter()
        .find(|f| f.path.as_str() == "Assets/Scripts/ResearchPanel.cs")
        .unwrap();
    let panel_diff = analyze_file(panel_file, &cancel).unwrap();

    assert!(
        !is_pure_refactor_file(&panel_diff),
        "1-line logic edit must prevent pure-refactor classification"
    );

    let moved_fold = panel_diff
        .folds
        .iter()
        .find(|f| f.kind == RefactorKind::Moved && f.summary.contains("BuildTreeNodes()"))
        .expect("BuildTreeNodes() move fold");
    assert!(moved_fold.summary.contains('→'));
    assert!(moved_fold.old_lines.is_some());

    let rename_fold = panel_diff
        .folds
        .iter()
        .find(|f| {
            f.kind == RefactorKind::Renamed
                && f.old_ident.as_deref() == Some("m_Tree")
                && f.new_ident.as_deref() == Some("m_ResearchTree")
        })
        .expect("m_Tree -> m_ResearchTree rename fold");
    assert!(rename_fold.summary.contains("m_Tree → m_ResearchTree ×"));
    assert!(rename_fold.rename_occurrences >= 2);

    let compute_ent = panel_diff
        .entities
        .iter()
        .find(|e| e.name == "ComputeScore")
        .expect("ComputeScore entity");
    assert_eq!(compute_ent.change, EntityChangeKind::Modified);
    assert!(compute_ent.added_control_flow_branches >= 2);

    // Ensure no refactor fold covers the `if (bonus < 0) return 0;` line!
    let logic_line = after_cs
        .lines()
        .position(|l| l.contains("if (bonus < 0) return 0;"))
        .unwrap() as u32;
    assert!(
        !panel_diff
            .folds
            .iter()
            .any(|f| f.new_lines.contains(logic_line)),
        "real logic line must never be hidden by a refactor fold"
    );
    assert!(panel_diff
        .logic_change_hunks
        .iter()
        .any(|h| h.contains(logic_line)));
}

#[test]
fn f3_conservative_rejects_non_bijective_rename() {
    let tr = TestRepo::new();
    tr.write(
        "Assets/Calc.cs",
        "public class Calc {\n    int a; int b;\n    public int Sum() { return a + b; }\n}\n",
    );
    let base = tr.commit_all("base");
    tr.checkout_new_branch("feat/non-bijective");
    // Collapses both `a` and `b` into `x` -> NOT bijective (changes semantics!).
    tr.write(
        "Assets/Calc.cs",
        "public class Calc {\n    int x; int b;\n    public int Sum() { return x + x; }\n}\n",
    );
    let head = tr.commit_all("collapse vars");

    let cancel = Cancellation::default();
    let changes = read_changes(
        tr.root(),
        &ReviewRange {
            base: GitRev(base.to_string()),
            target: ReviewTarget::Commit(head.to_string()),
        },
        None,
        false,
        &cancel,
    )
    .unwrap();
    let diff = analyze_file(&changes.files[0], &cancel).unwrap();
    assert!(!is_pure_refactor_file(&diff));
    let sum = diff.entities.iter().find(|e| e.name == "Sum").unwrap();
    assert_eq!(sum.change, EntityChangeKind::Modified);
}

// ------------------------------------------------------------------ 3. F4 Layers + Meta + Persistence

#[test]
fn f4_100_percent_conservation_meta_baseline_zero_test_and_progress_persistence() {
    let tr = TestRepo::new();

    // Existing sibling textures with Android + iPhone platform blocks.
    let good_meta = r#"fileFormatVersion: 2
TextureImporter:
  platformSettings:
  - serializedVersion: 3
    buildTarget: DefaultTexturePlatform
    maxTextureSize: 2048
  - serializedVersion: 3
    buildTarget: Android
    overridden: 1
  - serializedVersion: 3
    buildTarget: iPhone
    overridden: 1
"#;
    let missing_platform_meta = r#"fileFormatVersion: 2
TextureImporter:
  platformSettings:
  - serializedVersion: 3
    buildTarget: DefaultTexturePlatform
    maxTextureSize: 2048
"#;

    tr.write("Assets/UI/icon_a.png.meta", good_meta);
    tr.write("Assets/UI/icon_b.png.meta", good_meta);
    tr.write(
        "Assets/Scripts/ResearchTab.cs",
        "public enum ResearchTab { Tech, Economy }\n",
    );
    tr.write(
        "Assets/Scripts/ResearchController.cs",
        "public class ResearchController {\n    public int Calc(int x) { return x + 1; }\n}\n",
    );
    tr.write(
        "Assets/Scripts/FormatOnly.cs",
        "public class FormatOnly { public int X() { return 1; } }\n",
    );
    // Untouched existing test referencing ResearchController.
    tr.write(
        "Assets/Tests/ResearchControllerTests.cs",
        "public class ResearchControllerTests {\n    [Test] public void Runs() { var c = new ResearchController(); c.Calc(1); }\n}\n",
    );
    let base = tr.commit_all("base");

    tr.checkout_new_branch("feat/f4");
    tr.write("Assets/UI/icon_new.png.meta", missing_platform_meta);
    tr.write(
        "Assets/ScriptAuto/GeneratedConfig.cs",
        "// <auto-generated />\npublic class GeneratedConfig { public int V = 1; }\n",
    );
    tr.write(
        "Assets/Scripts/FormatOnly.cs",
        "public class FormatOnly {\n    // whitespace only\n    public int X() { return 1; }\n}\n",
    );
    tr.write(
        "Assets/Scripts/ResearchTab.cs",
        "public enum ResearchTab { Tech, Economy, Mythic }\n",
    );
    tr.write(
        "Assets/Scripts/ResearchController.cs",
        "public class ResearchController {\n    public int Calc(int x) {\n        if (x < 0) return 0;\n        return x + 1;\n    }\n}\n",
    );
    let head = tr.commit_all("mixed branch");

    let range = ReviewRange {
        base: GitRev(base.to_string()),
        target: ReviewTarget::Commit(head.to_string()),
    };
    let cancel = Cancellation::default();
    let snapshot = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        Some(&EmptyCsQueries),
        None,
        &ReviewOptions::default(),
        &NoopAiEnricher,
        &cancel,
    )
    .unwrap();

    // 100% coverage conservation & mutual exclusion.
    let mut seen_in_layers = BTreeSet::new();
    let mut total_in_layers = 0usize;
    for layer in snapshot.layers.iter() {
        for f in &layer.files {
            assert!(
                seen_in_layers.insert(f.clone()),
                "duplicate file {f} across layers"
            );
            total_in_layers += 1;
        }
    }
    let expected_files: BTreeSet<String> = snapshot
        .files
        .iter()
        .map(|f| f.path.as_str().to_owned())
        .collect();
    assert_eq!(total_in_layers, snapshot.files.len());
    assert_eq!(seen_in_layers, expected_files);

    let layer_of = |id: LayerId| snapshot.layers.iter().find(|l| l.id == id).unwrap();
    assert!(layer_of(LayerId::AssetsAndMeta)
        .files
        .contains(&"Assets/UI/icon_new.png.meta".to_owned()));
    assert!(layer_of(LayerId::GeneratedAndRefactor)
        .files
        .contains(&"Assets/ScriptAuto/GeneratedConfig.cs".to_owned()));
    assert!(layer_of(LayerId::GeneratedAndRefactor)
        .files
        .contains(&"Assets/Scripts/FormatOnly.cs".to_owned()));
    assert!(layer_of(LayerId::Contracts)
        .files
        .contains(&"Assets/Scripts/ResearchTab.cs".to_owned()));
    assert!(layer_of(LayerId::CoreLogic)
        .files
        .contains(&"Assets/Scripts/ResearchController.cs".to_owned()));
    assert!(layer_of(LayerId::Tests).files.is_empty());

    // Deterministic `.meta` platform block missing alert.
    let meta_alert = layer_of(LayerId::AssetsAndMeta)
        .alerts
        .iter()
        .find(|a| a.kind == LayerAlertKind::MetaPlatformBlockMissing)
        .expect("missing Android/iPhone meta alert");
    assert!(meta_alert.detail_tooltip.contains("Android"));
    assert!(meta_alert.detail_tooltip.contains("iPhone"));
    assert_eq!(
        meta_alert.detail_text.key,
        "review.layer.alert.metaPlatform"
    );
    let arg = |t: &rove_review::TextKey, k: &str| {
        t.args
            .iter()
            .find(|(name, _)| name == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    assert!(arg(&meta_alert.detail_text, "platforms").contains("Android"));
    assert!(arg(&meta_alert.detail_text, "platforms").contains("iPhone"));

    // Deterministic zero-test alert referencing untouched `ResearchControllerTests.cs`.
    let test_alert = layer_of(LayerId::Tests)
        .alerts
        .iter()
        .find(|a| a.kind == LayerAlertKind::ZeroTestCoverage)
        .expect("zero-test coverage alert");
    assert!(test_alert
        .related_paths
        .iter()
        .any(|p| p == "Assets/Tests/ResearchControllerTests.cs"));
    assert_eq!(test_alert.detail_text.key, "review.layer.alert.zeroTest");
    assert!(arg(&test_alert.detail_text, "files").contains("ResearchControllerTests.cs"));

    // ReviewProgressStore persistence roundtrip with injectable directory.
    let store_dir = TempDir::new().unwrap();
    let store = ReviewProgressStore::with_base_dir(store_dir.path(), "test-ws");
    assert_eq!(
        store.load().unwrap().remaining_unreviewed_count(
            &snapshot.layers,
            &snapshot.resolved_base_oid,
            &snapshot.resolved_target_key,
        ),
        5
    );
    store
        .set_layer_peeled(
            &snapshot.resolved_base_oid,
            &snapshot.resolved_target_key,
            LayerId::AssetsAndMeta,
            true,
        )
        .unwrap();
    store
        .set_layer_peeled(
            &snapshot.resolved_base_oid,
            &snapshot.resolved_target_key,
            LayerId::GeneratedAndRefactor,
            true,
        )
        .unwrap();
    store
        .set_file_reviewed(
            &snapshot.resolved_base_oid,
            &snapshot.resolved_target_key,
            "Assets/Scripts/ResearchTab.cs",
            true,
        )
        .unwrap();

    // Reload via fresh store instance and verify persistence.
    let reloaded = ReviewProgressStore::with_base_dir(store_dir.path(), "test-ws")
        .load()
        .unwrap();
    let prog = reloaded.progress(&snapshot.resolved_base_oid, &snapshot.resolved_target_key);
    assert!(prog.peeled_layers.contains(&LayerId::AssetsAndMeta));
    assert!(prog.peeled_layers.contains(&LayerId::GeneratedAndRefactor));
    assert!(prog
        .reviewed_files
        .contains("Assets/Scripts/ResearchTab.cs"));
    assert_eq!(
        reloaded.remaining_unreviewed_count(
            &snapshot.layers,
            &snapshot.resolved_base_oid,
            &snapshot.resolved_target_key,
        ),
        1
    );
}

#[test]
fn f4_core_sublayers_strict_validation() {
    let core_files: Vec<String> = (1..=12)
        .map(|i| format!("Assets/Core/File{i}.cs"))
        .collect();
    let mut layers = vec![rove_review::VirtualLayer {
        id: LayerId::CoreLogic,
        files: core_files.clone(),
        alerts: Vec::new(),
        sublayers: Vec::new(),
    }];

    // Invalid: missing File12 -> rejected.
    let incomplete = vec![
        CoreSublayerSuggestion {
            id: "a".into(),
            title: "Combat".into(),
            files: core_files[0..6].to_vec(),
        },
        CoreSublayerSuggestion {
            id: "b".into(),
            title: "UI".into(),
            files: core_files[6..11].to_vec(),
        },
    ];
    assert!(!apply_core_sublayers(&mut layers, &incomplete));
    assert!(layers[0].sublayers.is_empty());

    // Invalid: duplicate file -> rejected.
    let mut dup_b = core_files[5..12].to_vec();
    dup_b.push(core_files[0].clone());
    let duplicate = vec![
        CoreSublayerSuggestion {
            id: "a".into(),
            title: "Combat".into(),
            files: core_files[0..6].to_vec(),
        },
        CoreSublayerSuggestion {
            id: "b".into(),
            title: "UI".into(),
            files: dup_b,
        },
    ];
    assert!(!apply_core_sublayers(&mut layers, &duplicate));

    // Invalid: hallucinated path -> rejected.
    let hallucinated = vec![
        CoreSublayerSuggestion {
            id: "a".into(),
            title: "Combat".into(),
            files: core_files[0..6].to_vec(),
        },
        CoreSublayerSuggestion {
            id: "b".into(),
            title: "UI".into(),
            files: core_files[6..11]
                .iter()
                .cloned()
                .chain(std::iter::once("Assets/Fake/Hallucinated.cs".into()))
                .collect(),
        },
    ];
    assert!(!apply_core_sublayers(&mut layers, &hallucinated));

    // Valid exact 100% partition -> accepted!
    let valid = vec![
        CoreSublayerSuggestion {
            id: "combat".into(),
            title: "Combat Flow".into(),
            files: core_files[0..6].to_vec(),
        },
        CoreSublayerSuggestion {
            id: "ui".into(),
            title: "UI Binding".into(),
            files: core_files[6..12].to_vec(),
        },
    ];
    assert!(apply_core_sublayers(&mut layers, &valid));
    assert_eq!(layers[0].sublayers.len(), 2);
}

// ------------------------------------------------------------------ 4. F2 Heatmap + F5 Blast Radius

#[test]
fn f2_heatmap_and_f5_blast_radius_with_fake_cs_queries_and_fallback() {
    let tr = TestRepo::new();

    tr.write(
        "Assets/Scripts/ResearchTab.cs",
        "public enum ResearchTab\n{\n    Tech,\n    Economy\n}\n",
    );
    tr.write(
        "Assets/Scripts/BasePanel.cs",
        r#"using System;
public class BasePanel
{
    public event Action OnUpdated;

    public virtual void Open(int id)
    {
        OnUpdated?.Invoke();
    }
}
"#,
    );
    // Untouched derived class
    tr.write(
        "Assets/Scripts/DerivedPanel.cs",
        "public class DerivedPanel : BasePanel\n{\n    public override void Open(int id) { base.Open(id); }\n}\n",
    );
    // Untouched high-risk enum consumer: switch missing new Mythic case + Count != 1 + return null
    tr.write(
        "Assets/Scripts/LegacySwitchConsumer.cs",
        r#"public class LegacySwitchConsumer
{
    public string Resolve(ResearchTab tab, int Count)
    {
        if (Count != 1) return null;
        switch (tab)
        {
            case ResearchTab.Tech: return "tech";
            case ResearchTab.Economy: return "eco";
        }
        return null;
    }
}
"#,
    );
    // Untouched existing test
    tr.write(
        "Assets/Tests/ResearchTabTests.cs",
        r#"public class ResearchTabTests
{
    [Test]
    public void CoversResearchTab()
    {
        var t = ResearchTab.Tech;
    }
}
"#,
    );
    // Pure refactor file (should be capped <= 15)
    tr.write(
        "Assets/Scripts/WhitespaceOnly.cs",
        "public class WhitespaceOnly { public int A() { return 1; } }\n",
    );

    let base = tr.commit_all("base");
    tr.checkout_new_branch("feat/f2-f5");

    // Add enum member `Mythic`, add branch + remove event invoke on BasePanel!
    tr.write(
        "Assets/Scripts/ResearchTab.cs",
        "public enum ResearchTab\n{\n    Tech,\n    Economy,\n    Mythic\n}\n",
    );
    tr.write(
        "Assets/Scripts/BasePanel.cs",
        r#"using System;
public class BasePanel
{
    public event Action OnUpdated;

    public virtual void Open(int id)
    {
        if (id < 0) return;
        if (id > 10)
        {
            OnUpdated?.Invoke();
        }
    }
}
"#,
    );
    tr.write(
        "Assets/Scripts/WhitespaceOnly.cs",
        "// comment only\npublic class WhitespaceOnly {\n    public int A() { return 1; }\n}\n",
    );
    // Also reference ResearchTab in a changed file (Ring 1)
    tr.write(
        "Assets/Scripts/TabPresenter.cs",
        "public class TabPresenter\n{\n    public ResearchTab Current => ResearchTab.Mythic;\n}\n",
    );
    let head = tr.commit_all("branch changes");

    // Build fake exact CsQueries
    let mut fake_cs = FakeCsQueries::new(Precision::Exact);
    fake_cs.add_target(
        "Assets/Scripts/ResearchTab.cs",
        NavigationKind::References,
        "Assets/Scripts/TabPresenter.cs",
        2,
    );
    fake_cs.add_target(
        "Assets/Scripts/ResearchTab.cs",
        NavigationKind::References,
        "Assets/Scripts/LegacySwitchConsumer.cs",
        5,
    );
    fake_cs.add_target(
        "Assets/Scripts/ResearchTab.cs",
        NavigationKind::References,
        "Assets/Tests/ResearchTabTests.cs",
        5,
    );
    fake_cs.add_target(
        "Assets/Scripts/BasePanel.cs",
        NavigationKind::DerivedTypes,
        "Assets/Scripts/DerivedPanel.cs",
        0,
    );

    let range = ReviewRange {
        base: GitRev(base.to_string()),
        target: ReviewTarget::Commit(head.to_string()),
    };
    let cancel = Cancellation::default();
    let snap = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        Some(&fake_cs),
        None,
        &ReviewOptions::default(),
        &NoopAiEnricher,
        &cancel,
    )
    .unwrap();

    // F5 Blast-Radius verification (Exact precision + Ring 0/1/2 + risk tags)
    let tab_graph = snap
        .blast_index
        .graphs
        .iter()
        .find(|g| g.symbol_name.contains("ResearchTab"))
        .expect("ResearchTab blast graph");
    assert_eq!(tab_graph.precision, PrecisionTag::Exact);
    assert!(tab_graph
        .inner_nodes
        .iter()
        .any(|n| n.ring == BlastRing::Inner && n.path == "Assets/Scripts/TabPresenter.cs"));

    let legacy = tab_graph
        .outer_nodes
        .iter()
        .find(|n| n.path == "Assets/Scripts/LegacySwitchConsumer.cs")
        .expect("untouched Ring 2 consumer");
    assert_eq!(legacy.ring, BlastRing::Outer);
    assert!(legacy
        .risk_tags
        .contains(&BlastRiskTag::SwitchMissingEnumCase));
    assert!(legacy.risk_tags.contains(&BlastRiskTag::HardPrecondition));
    assert!(legacy.risk_tags.contains(&BlastRiskTag::NullReturnGuard));
    // Highest-risk consumer ranked first!
    assert_eq!(tab_graph.outer_nodes[0].path, legacy.path);

    let test_node = tab_graph
        .outer_nodes
        .iter()
        .find(|n| n.path == "Assets/Tests/ResearchTabTests.cs")
        .expect("untouched test Ring 2 node");
    assert!(test_node.is_test_file);
    assert!(test_node.risk_tags.contains(&BlastRiskTag::UntouchedTest));

    // F2 Heatmap verification: BasePanel (public base +30, branch +25, guarded event +20, zero-test +10) -> High!
    let base_heat = snap
        .heat_index
        .file("Assets/Scripts/BasePanel.cs")
        .expect("BasePanel heat");
    assert_eq!(base_heat.peak_level, HeatLevel::High);
    assert!(base_heat.peak_score >= 80);
    // O(log k) binary search lookup
    let hit = base_heat.heat_at_line(7).expect("line 7 has heat");
    assert_eq!(hit.level, HeatLevel::High);
    assert!(base_heat.heat_at_line(0).is_none());
    assert!(HeatFilter::HighOnly.matches(hit.level));
    assert!(!HeatFilter::HighOnly.matches(HeatLevel::Mid));
    assert_eq!(HeatFilter::All.cycle(), HeatFilter::MidAndHigh);

    // Pure refactor file capped <= 15
    let ws_heat = snap
        .heat_index
        .file("Assets/Scripts/WhitespaceOnly.cs")
        .expect("WhitespaceOnly heat");
    assert!(ws_heat.peak_score <= PURE_REFACTOR_HEAT_CAP);
    assert_eq!(ws_heat.peak_level, HeatLevel::Low);

    // AI adjustment validation: reject invalid path / out-of-bounds line, accept valid overlap, preserve cap!
    let mut heat_copy = (*snap.heat_index).clone();
    let accepted = apply_ai_adjustments(
        &mut heat_copy,
        &snap.files,
        &[
            HeatAdjustment {
                path: "Assets/NoSuchFile.cs".into(),
                lines: LineSpan::new(0, 2),
                delta: 30,
                reason: "hallucinated".into(),
            },
            HeatAdjustment {
                path: "Assets/Scripts/BasePanel.cs".into(),
                lines: LineSpan::new(0, 999),
                delta: 30,
                reason: "out of bounds".into(),
            },
            HeatAdjustment {
                path: "Assets/Scripts/WhitespaceOnly.cs".into(),
                lines: LineSpan::new(0, 2),
                delta: 40,
                reason: "must stay capped".into(),
            },
        ],
    );
    assert_eq!(accepted, 1);
    assert!(
        heat_copy
            .file("Assets/Scripts/WhitespaceOnly.cs")
            .unwrap()
            .peak_score
            <= PURE_REFACTOR_HEAT_CAP
    );

    // Fallback test when CsQueries returns NotReady (EmptyCsQueries) + outer node cap!
    let capped_opts = ReviewOptions {
        max_outer_nodes: 1,
        ..ReviewOptions::default()
    };
    let fallback_snap = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        Some(&EmptyCsQueries),
        None,
        &capped_opts,
        &NoopAiEnricher,
        &cancel,
    )
    .unwrap();
    let fb_tab = fallback_snap
        .blast_index
        .graphs
        .iter()
        .find(|g| g.symbol_name.contains("ResearchTab"))
        .expect("fallback ResearchTab graph");
    assert_eq!(fb_tab.precision, PrecisionTag::Approximate);
    assert!(fb_tab.approximation_reason.is_some());
    assert_eq!(fb_tab.outer_nodes.len(), 1);
    assert!(fb_tab.total_outer_count >= 2);
    assert_eq!(fb_tab.overflow_outer_count, fb_tab.total_outer_count - 1);

    // Verify BlastPayload JSON serialization roundtrip.
    let payload: BlastPayload = snap.blast_payload(Some(&tab_graph.symbol_id));
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: BlastPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.selected_symbol_id, payload.selected_symbol_id);
}

// ------------------------------------------------------------------ 5. F1 Spatial Canvas + Detour Pull

#[test]
fn f1_spatial_canvas_cap_clusters_edges_focus_slice_and_detour_pull() {
    let tr = TestRepo::new();

    // Base untouched helper file for detour pull
    tr.write(
        "Assets/Shared/UntouchedHelper.cs",
        "namespace Game.Shared {\n    public class UntouchedHelper {\n        public int Compute(int x) { return x * 2; }\n    }\n}\n",
    );
    tr.write(
        "Assets/Core/BaseService.cs",
        "namespace Game.Core {\n    public class BaseService { public virtual void Run() {} }\n}\n",
    );
    let base = tr.commit_all("base");
    tr.checkout_new_branch("feat/f1-canvas");

    // Modify BaseService and create 10 derived/calling classes across 2 namespaces -> >6 entities
    tr.write(
        "Assets/Core/BaseService.cs",
        "namespace Game.Core {\n    public class BaseService {\n        public virtual void Run() { if (true) return; }\n    }\n}\n",
    );
    tr.write(
        "Assets/Core/AlphaService.cs",
        "namespace Game.Core {\n    public class AlphaService : BaseService {\n        public override void Run() { HelperCall(); }\n        public void HelperCall() { if (true) return; }\n    }\n}\n",
    );
    for i in 1..=8 {
        tr.write(
            &format!("Assets/Extra/ExtraModule{i}.cs"),
            &format!(
                "namespace Game.Extra{i} {{\n    public class Worker{i} {{\n        public void Execute{i}() {{ var x = {i}; }}\n    }}\n}}\n"
            ),
        );
    }
    let head = tr.commit_all("many changed entities");

    let opts = ReviewOptions {
        max_expanded_cards: 5,
        ..ReviewOptions::default()
    };
    let cancel = Cancellation::default();
    let snap = ReviewEngine::analyze(
        tr.root(),
        &ReviewRange {
            base: GitRev(base.to_string()),
            target: ReviewTarget::Commit(head.to_string()),
        },
        None,
        Some(&EmptyCsQueries),
        None,
        &opts,
        &NoopAiEnricher,
        &cancel,
    )
    .unwrap();

    let graph = &snap.canvas_graph;
    assert_eq!(graph.cards.len(), 5, "must respect max_expanded_cards");
    assert!(
        !graph.clusters.is_empty(),
        "overflow entities must be grouped into clusters"
    );
    let clustered_count: usize = graph.clusters.iter().map(|c| c.entity_count).sum();
    assert_eq!(
        graph.cards.len() + clustered_count,
        graph.total_changed_entities
    );

    // Verify zero rectangle overlap among all expanded cards.
    for (i, a) in graph.cards.iter().enumerate() {
        for b in graph.cards.iter().skip(i + 1) {
            let x_overlap = a.x < b.x + b.width && a.x + a.width > b.x;
            let y_overlap = a.y < b.y + b.height && a.y + a.height > b.y;
            assert!(
                !(x_overlap && y_overlap),
                "cards `{}` and `{}` overlap in Layered DAG layout",
                a.id,
                b.id
            );
        }
    }

    // Focus slicing (1-hop) keeps center + direct neighbors and collapses remaining cards.
    let center_id = &graph.cards[0].id;
    let focused = graph.focus_slice(center_id, 1);
    assert!(focused.cards.iter().any(|c| &c.id == center_id));
    assert!(focused.cards.len() <= graph.cards.len());

    // Pull untouched repo file as detour card (both via FakeCsQueries definition and direct anchor).
    let fake_cs =
        FakeCsQueries::new(Precision::Exact).with_definition("Assets/Shared/UntouchedHelper.cs", 2);
    let detour = pull_detour_card(
        tr.root(),
        &rove_review::TargetSource::working_tree(tr.root()),
        &SourceAnchor::new("Assets/Core/AlphaService.cs", 2, 10),
        Some(center_id),
        CanvasEdgeKind::Calls,
        Some(&fake_cs),
        graph,
        10,
        &cancel,
    )
    .unwrap();
    assert!(detour.card.is_detour);
    assert_eq!(detour.card.anchor.path, "Assets/Shared/UntouchedHelper.cs");
    assert_eq!(detour.precision, PrecisionTag::Exact);
    assert!(detour
        .card
        .excerpt
        .iter()
        .any(|l| l.text.contains("Compute")));
    assert_eq!(detour.edge.as_ref().unwrap().from, *center_id);
    assert_eq!(detour.edge.as_ref().unwrap().kind, CanvasEdgeKind::Calls);

    // CanvasPayload JSON roundtrip.
    let payload: CanvasPayload = snap.canvas_payload(Some(center_id), Some(1));
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: CanvasPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded.cards.len(), payload.cards.len());
    assert_eq!(decoded.focus_node_id.as_deref(), Some(center_id.as_str()));
}

// ------------------------------------------------------------------ 6. F6 Sequence Diff (Recorded + Static)

#[test]
fn f6_recorded_trace_lcs_diff_and_static_inference_fallback() {
    let tr = TestRepo::new();
    let before_panel = r#"public class PanelController : BasePanel
{
    private EventBus m_Bus;
    public void OnOpen()
    {
        base.OnOpen();
        m_Bus.Subscribe();
        RefreshView();
    }
    private void RefreshView() {}
}
"#;
    let after_panel = r#"public class PanelController : BasePanel
{
    private EventBus m_Bus;
    public void OnOpen()
    {
        if (m_Bus == null) return;
        m_Bus.Subscribe();
        NotifyPanelReady();
        RefreshView();
    }
    private void NotifyPanelReady() {}
    private void RefreshView() {}
}
"#;

    tr.write("Assets/Scripts/PanelController.cs", before_panel);
    let base = tr.commit_all("base");
    tr.checkout_new_branch("feat/f6");
    tr.write("Assets/Scripts/PanelController.cs", after_panel);
    let head = tr.commit_all("short-circuit base.OnOpen and add NotifyPanelReady");

    let range = ReviewRange {
        base: GitRev(base.to_string()),
        target: ReviewTarget::Commit(head.to_string()),
    };
    let cancel = Cancellation::default();

    // Channel B: Static inference fallback (no trace files)
    let static_snap = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        Some(&EmptyCsQueries),
        None,
        &ReviewOptions::default(),
        &NoopAiEnricher,
        &cancel,
    )
    .unwrap();
    assert!(matches!(
        static_snap.sequence_diff.source,
        SequenceSource::StaticInferred {
            precision: PrecisionTag::Syntax
        }
    ));
    assert!(static_snap
        .sequence_diff
        .edges
        .iter()
        .any(|e| { e.kind == SequenceDelta::RemovedOrShortCircuited && e.label == "OnOpen()" }));
    assert!(static_snap
        .sequence_diff
        .edges
        .iter()
        .any(|e| e.kind == SequenceDelta::Added && e.label == "NotifyPanelReady()"));
    assert!(static_snap
        .sequence_diff
        .edges
        .iter()
        .any(|e| e.kind == SequenceDelta::Unchanged && e.label == "RefreshView()"));

    // Channel A: Recorded `.rove-trace.json` before & after LCS diff
    let trace_dir = TempDir::new().unwrap();
    let before_trace = trace_dir.path().join("before.rove-trace.json");
    let after_trace = trace_dir.path().join("after.rove-trace.json");
    fs::write(
        &before_trace,
        r#"{
  "version": 1,
  "label": "OpenResearchPanel",
  "actors": [
    { "id": "ctrl", "name": "PanelController" },
    { "id": "base", "name": "BasePanel" },
    { "id": "bus", "name": "EventBus" }
  ],
  "calls": [
    { "seq": 1, "caller": "ctrl", "callee": "base", "method": "OnOpen", "file": "Assets/Scripts/PanelController.cs", "line": 5, "argsSummary": "" },
    { "seq": 2, "caller": "ctrl", "callee": "bus", "method": "Subscribe", "file": "Assets/Scripts/PanelController.cs", "line": 6, "argsSummary": "id=42" },
    { "seq": 3, "caller": "ctrl", "callee": "ctrl", "method": "RefreshView", "file": "Assets/Scripts/PanelController.cs", "line": 7 }
  ]
}"#,
    )
    .unwrap();
    fs::write(
        &after_trace,
        r#"{
  "version": 1,
  "label": "OpenResearchPanel",
  "actors": [
    { "id": "ctrl", "name": "PanelController" },
    { "id": "bus", "name": "EventBus" }
  ],
  "calls": [
    { "seq": 1, "caller": "ctrl", "callee": "bus", "method": "Subscribe", "file": "Assets/Scripts/PanelController.cs", "line": 6, "argsSummary": "id=42" },
    { "seq": 2, "caller": "ctrl", "callee": "ctrl", "method": "NotifyPanelReady", "file": "Assets/Scripts/PanelController.cs", "line": 7, "argsSummary": "ready=true" },
    { "seq": 3, "caller": "ctrl", "callee": "ctrl", "method": "RefreshView", "file": "Assets/Scripts/PanelController.cs", "line": 8 }
  ]
}"#,
    )
    .unwrap();

    let pair = TracePair {
        before_path: before_trace.clone(),
        after_path: after_trace.clone(),
    };
    let recorded_snap = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        Some(&EmptyCsQueries),
        Some(&pair),
        &ReviewOptions::default(),
        &NoopAiEnricher,
        &cancel,
    )
    .unwrap();

    assert_eq!(
        recorded_snap.sequence_diff.source,
        SequenceSource::RecordedTrace {
            before_path: before_trace,
            after_path: after_trace,
        }
    );
    assert_eq!(recorded_snap.sequence_diff.unchanged_count, 2);
    assert_eq!(recorded_snap.sequence_diff.added_count, 1);
    assert_eq!(recorded_snap.sequence_diff.removed_count, 1);

    let removed_edge = recorded_snap
        .sequence_diff
        .edges
        .iter()
        .find(|e| e.kind == SequenceDelta::RemovedOrShortCircuited)
        .unwrap();
    assert_eq!(removed_edge.label, "OnOpen()");
    assert_eq!(
        removed_edge.location.as_ref().unwrap().path,
        "Assets/Scripts/PanelController.cs"
    );

    // SequencePayload JSON roundtrip.
    let payload: SequencePayload = recorded_snap.sequence_payload();
    let json = serde_json::to_string(&payload).unwrap();
    let decoded: SequencePayload = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, payload);
}

// ------------------------------------------------------------------ 7. Large-Branch Degradation, AI Bridge & Cancellation

struct MockAiEnricher {
    fail: bool,
}

impl ReviewAiEnricher for MockAiEnricher {
    fn enrich(
        &self,
        ctx: &ReviewAiContext,
        _features: AiFeatureFlags,
        cancel: &Cancellation,
    ) -> Result<ReviewAiEnhancement> {
        cancel.check()?;
        if self.fail {
            return Err(Error::NotReady);
        }
        let first_ent = ctx.candidate_entities.first();
        let heat_adjustments = first_ent
            .map(|e| {
                vec![
                    HeatAdjustment {
                        path: e.path.clone(),
                        lines: e.lines,
                        delta: 20,
                        reason: "critical state mutation".into(),
                    },
                    HeatAdjustment {
                        path: "Assets/Hallucinated.cs".into(),
                        lines: LineSpan::new(0, 1),
                        delta: 40,
                        reason: "ignored".into(),
                    },
                ]
            })
            .unwrap_or_default();
        let canvas_selection = first_ent.map(|e| CanvasSelectionSuggestion {
            selected_card_ids: vec![e.id.clone(), "nonexistent::id".into()],
            cluster_names: BTreeMap::new(),
        });
        let blast_priorities = ctx
            .blast_candidates
            .first()
            .map(|b| {
                vec![BlastPrioritySuggestion {
                    symbol_id: b.symbol_id.clone(),
                    path: b.path.clone(),
                    line: b.line,
                    priority_boost: 15,
                    reason: "AI flagged edge case".into(),
                }]
            })
            .unwrap_or_default();
        Ok(ReviewAiEnhancement {
            heat_adjustments,
            canvas_selection,
            core_sublayers: Vec::new(),
            blast_priorities,
        })
    }
}

#[test]
fn engine_large_branch_degradation_ai_enrichment_and_cancellation() {
    let tr = TestRepo::new();
    tr.write("Assets/A.cs", "public class A { public void M() {} }\n");
    let base = tr.commit_all("base");
    tr.checkout_new_branch("feat/large");
    for i in 0..6 {
        tr.write(
            &format!("Assets/File{i}.cs"),
            &format!("public class File{i} {{ public int Run() {{ return {i}; }} }}\n"),
        );
    }
    let head = tr.commit_all("6 files");

    let range = ReviewRange {
        base: GitRev(base.to_string()),
        target: ReviewTarget::Commit(head.to_string()),
    };

    // 1. Pre-cancelled token immediately yields Error::Cancelled.
    let cancelled = Cancellation::default();
    cancelled.cancel();
    let res = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        None,
        None,
        &ReviewOptions::default(),
        &NoopAiEnricher,
        &cancelled,
    );
    assert_eq!(res.unwrap_err(), Error::Cancelled);

    // 2. Large-branch degradation preserves 100% file coverage while capping detailed AST count.
    let cancel = Cancellation::default();
    let degraded_opts = ReviewOptions {
        large_branch_threshold: 4,
        large_branch_detailed_limit: 2,
        ai_features: AiFeatureFlags::all(),
        ..ReviewOptions::default()
    };
    let snap = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        None,
        None,
        &degraded_opts,
        &MockAiEnricher { fail: false },
        &cancel,
    )
    .unwrap();
    assert!(snap.degraded_large_branch);
    let total_layered: usize = snap.layers.iter().map(|l| l.files.len()).sum();
    assert_eq!(total_layered, snap.files.len());
    // AI selection validated (hallucinated ID ignored, only valid entity retained).
    assert_eq!(snap.canvas_graph.cards.len(), 1);
    // AI heat adjustment applied to valid entity.
    let card_path = &snap.canvas_graph.cards[0].anchor.path;
    assert!(snap
        .heat_index
        .file(card_path)
        .unwrap()
        .spans
        .iter()
        .any(|s| s.tooltip.contains("critical state mutation")));

    // 3. Failing AI enricher gracefully falls back to deterministic baseline without failing analyze.
    let fallback = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        None,
        None,
        &degraded_opts,
        &MockAiEnricher { fail: true },
        &cancel,
    )
    .unwrap();
    assert_eq!(fallback.files.len(), snap.files.len());
    assert!(!fallback.canvas_graph.cards.is_empty());
}

#[test]
fn f3_cross_file_move_and_json_entity_diff_work() {
    let tr = TestRepo::new();
    let method_a = "public class SourceA\n{\n    public int Compute(int x)\n    {\n        return x * 3 + 1;\n    }\n    public int Keep() { return 0; }\n}\n";
    let method_b = "public class TargetB\n{\n    public int Existing() { return 1; }\n}\n";
    let json_before = "{\n  \"name\": \"rove\",\n  \"count\": 1\n}\n";

    tr.write("Assets/SourceA.cs", method_a);
    tr.write("Assets/TargetB.cs", method_b);
    tr.write("Assets/config.json", json_before);
    let base = tr.commit_all("base");

    tr.checkout_new_branch("feat/cross-move");
    tr.write(
        "Assets/SourceA.cs",
        "public class SourceA\n{\n    public int Keep() { return 0; }\n}\n",
    );
    tr.write(
        "Assets/TargetB.cs",
        "public class TargetB\n{\n    public int Existing() { return 1; }\n    public int Compute(int x)\n    {\n        return x * 3 + 1;\n    }\n}\n",
    );
    tr.write(
        "Assets/config.json",
        "{\n  \"name\": \"rove\",\n  \"count\": 2\n}\n",
    );
    let head = tr.commit_all("move Compute across files + edit json");

    let cancel = Cancellation::default();
    let snap = ReviewEngine::analyze(
        tr.root(),
        &ReviewRange {
            base: GitRev(base.to_string()),
            target: ReviewTarget::Commit(head.to_string()),
        },
        None,
        Some(&EmptyCsQueries),
        None,
        &ReviewOptions::default(),
        &NoopAiEnricher,
        &cancel,
    )
    .unwrap();

    let target_diff = snap.entity_diff("Assets/TargetB.cs").unwrap();
    let moved_fold = target_diff
        .folds
        .iter()
        .find(|f| f.kind == RefactorKind::Moved && f.summary.contains("Compute()"))
        .expect("cross-file move fold in TargetB.cs");
    assert!(moved_fold.hover_tooltip.contains("Assets/SourceA.cs"));

    let json_diff = snap.entity_diff("Assets/config.json").unwrap();
    assert!(!is_pure_refactor_file(json_diff));
    assert!(json_diff.entities.iter().any(|e| e.name == "count"));
}

#[test]
fn f1_canvas_extracts_inherits_calls_and_references_edges() {
    let tr = TestRepo::new();
    tr.write("Assets/Kind.cs", "public enum Kind { A }\n");
    tr.write(
        "Assets/Base.cs",
        "public class Base { public virtual void Run() {} }\n",
    );
    tr.write(
        "Assets/Helper.cs",
        "public class Helper { public void Assist() {} }\n",
    );
    tr.write(
        "Assets/Child.cs",
        "public class Child : Base { public override void Run() {} }\n",
    );
    let base = tr.commit_all("base");
    tr.checkout_new_branch("feat/edges");

    tr.write("Assets/Kind.cs", "public enum Kind { A, B }\n");
    tr.write(
        "Assets/Base.cs",
        "public class Base { public virtual void Run() { if (true) return; } }\n",
    );
    tr.write(
        "Assets/Helper.cs",
        "public class Helper { public void Assist() { if (true) return; } }\n",
    );
    tr.write(
        "Assets/Child.cs",
        "public class Child : Base {\n    private Helper m_H;\n    public override void Run() { var k = Kind.B; m_H.Assist(); }\n}\n",
    );
    let head = tr.commit_all("typed edges");

    let cancel = Cancellation::default();
    let snap = ReviewEngine::analyze(
        tr.root(),
        &ReviewRange {
            base: GitRev(base.to_string()),
            target: ReviewTarget::Commit(head.to_string()),
        },
        None,
        Some(&EmptyCsQueries),
        None,
        &ReviewOptions::default(),
        &NoopAiEnricher,
        &cancel,
    )
    .unwrap();

    assert!(
        snap.canvas_graph
            .edges
            .iter()
            .any(|e| e.kind == CanvasEdgeKind::Inherits && e.label.contains("Base")),
        "expected Inherits edge to Base"
    );
    assert!(
        snap.canvas_graph
            .edges
            .iter()
            .any(|e| e.kind == CanvasEdgeKind::Calls && e.label.contains("Assist")),
        "expected Calls edge to Assist()"
    );
    assert!(
        snap.canvas_graph
            .edges
            .iter()
            .any(|e| e.kind == CanvasEdgeKind::References && e.label.contains("Kind")),
        "expected References edge to Kind enum"
    );
}

#[test]
fn blast_relation_labels_and_change_kind_badges_are_stable() {
    assert_eq!(ChangeKind::Added.badge(), "A");
    assert_eq!(ChangeKind::Modified.badge(), "M");
    assert_eq!(ChangeKind::Deleted.badge(), "D");
    assert_eq!(ChangeKind::Renamed.badge(), "R");
    assert_eq!(BlastRelation::DerivedTypes.label(), "derives from");
    assert_eq!(BlastRelation::Overrides.label(), "overrides");
}

#[test]
fn rove_ai_enricher_end_to_end_pipeline_validates_and_rejects_hallucinations() {
    let tr = TestRepo::new();
    tr.write(
        "Assets/Scripts/ResearchTab.cs",
        "namespace Game.Contracts {\n    public enum ResearchTab { Tech, Economy }\n}\n",
    );
    tr.write(
        "Assets/Scripts/CombatLogic.cs",
        "namespace Game.Core {\n    public class CombatLogic {\n        public int Compute(int x) {\n            return x + 1;\n        }\n    }\n}\n",
    );
    tr.write(
        "Assets/UI/TabConsumer.cs",
        "public class TabConsumer {\n    public int Render(ResearchTab t) {\n        switch (t) {\n            case ResearchTab.Tech: return 1;\n            default: return 0;\n        }\n    }\n}\n",
    );
    let base = tr.commit_all("base");

    tr.checkout_new_branch("feat/ai-gate");
    tr.write(
        "Assets/Scripts/ResearchTab.cs",
        "namespace Game.Contracts {\n    public enum ResearchTab { Tech, Economy, Mythic }\n}\n",
    );
    tr.write(
        "Assets/Scripts/CombatLogic.cs",
        "namespace Game.Core {\n    public class CombatLogic {\n        public int Compute(int x) {\n            if (x < 0) return 0;\n            return x * 2;\n        }\n    }\n}\n",
    );
    let head = tr.commit_all("add enum case and logic branch");

    let range = ReviewRange {
        base: GitRev(base.to_string()),
        target: ReviewTarget::Commit(head.to_string()),
    };
    let cancel = Cancellation::default();

    // Baseline deterministic snapshot (disabled AiService makes zero provider calls).
    let disabled_mock = Arc::new(MockAiProvider::new(
        Ok(ProbeReport {
            ok: true,
            latency_ms: 5,
            resolved_path_or_url: "mock://ai".into(),
            detected_model: Some("mock-v1".into()),
            auth_summary: "mock".into(),
            diagnostic: None,
        }),
        Ok(serde_json::json!({})),
    ));
    let disabled_enricher = RoveAiEnricher::new(AiService::with_provider(
        AiConfig::default(),
        disabled_mock.clone(),
    ));
    let opts = ReviewOptions {
        ai_features: AiFeatureFlags::all(),
        ..ReviewOptions::default()
    };
    let baseline = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        Some(&EmptyCsQueries),
        None,
        &opts,
        &disabled_enricher,
        &cancel,
    )
    .unwrap();
    assert_eq!(disabled_mock.complete_calls(), 0);

    // Build context from snapshot and verify mock provider receives valid deterministic facts
    // and returns a mix of valid signals + hallucinated entries.
    let base_ctx = ReviewAiContext::from_snapshot(&baseline, opts.max_expanded_cards);
    assert!(!base_ctx.candidate_entities.is_empty());
    assert!(!base_ctx.blast_candidates.is_empty());

    let combat_ent = base_ctx
        .candidate_entities
        .iter()
        .find(|e| e.path == "Assets/Scripts/CombatLogic.cs")
        .expect("CombatLogic candidate entity")
        .clone();
    let blast_cand = base_ctx.blast_candidates[0].clone();

    let enriched_mock = Arc::new(MockAiProvider::with_handler(
        Ok(ProbeReport {
            ok: true,
            latency_ms: 9,
            resolved_path_or_url: "mock://ai".into(),
            detected_model: Some("mock-v1".into()),
            auth_summary: "mock".into(),
            diagnostic: None,
        }),
        move |req| {
            // Confirm prompt is compact valid JSON containing deterministic entities.
            let parsed: serde_json::Value = serde_json::from_str(&req.user_prompt).unwrap();
            assert!(parsed["candidate_entities"].is_array());
            assert!(parsed["blast_candidates"].is_array());
            Ok(serde_json::json!({
                "heat_adjustments": [
                    {
                        "path": combat_ent.path,
                        "lines": { "start": combat_ent.lines.start, "end": combat_ent.lines.end },
                        "delta": 20,
                        "reason": "negative guard alters damage curve"
                    },
                    {
                        "path": "Assets/Scripts/HallucinatedFile.cs",
                        "lines": { "start": 0, "end": 5 },
                        "delta": 40,
                        "reason": "should be dropped"
                    },
                    {
                        "path": combat_ent.path,
                        "lines": { "start": 900, "end": 910 },
                        "delta": 40,
                        "reason": "hallucinated line span"
                    }
                ],
                "canvas_selection": {
                    "selected_card_ids": [combat_ent.id, "Assets/Fake.cs::Fake.Card"],
                    "cluster_names": {
                        "Game.Contracts": "Contract Enums",
                        "Game.FakeGroup": "Ignored"
                    }
                },
                "blast_priority": [
                    {
                        "symbol_id": blast_cand.symbol_id,
                        "path": blast_cand.path,
                        "line": blast_cand.line,
                        "priority_boost": 20,
                        "reason": "missing Mythic branch"
                    },
                    {
                        "symbol_id": blast_cand.symbol_id,
                        "path": blast_cand.path,
                        "line": blast_cand.line + 50,
                        "priority_boost": 30,
                        "reason": "hallucinated line"
                    }
                ]
            }))
        },
    ));
    let enabled_cfg = AiConfig {
        enabled: true,
        ..AiConfig::default()
    };
    let enricher =
        RoveAiEnricher::new(AiService::with_provider(enabled_cfg, enriched_mock.clone()));

    let enriched = ReviewEngine::analyze(
        tr.root(),
        &range,
        None,
        Some(&EmptyCsQueries),
        None,
        &opts,
        &enricher,
        &cancel,
    )
    .unwrap();
    assert_eq!(enriched_mock.complete_calls(), 1);

    // Valid AI heat adjustment merged into CombatLogic.cs; hallucinated file never entered heat_index.
    assert!(enriched
        .heat_index
        .file("Assets/Scripts/HallucinatedFile.cs")
        .is_none());
    assert!(enriched
        .heat_index
        .file("Assets/Scripts/CombatLogic.cs")
        .unwrap()
        .spans
        .iter()
        .any(|s| s.tooltip.contains("negative guard alters damage curve")));
    assert!(!enriched
        .heat_index
        .file("Assets/Scripts/CombatLogic.cs")
        .unwrap()
        .spans
        .iter()
        .any(|s| s.tooltip.contains("hallucinated line span")));

    // Valid canvas card retained, hallucinated card rejected.
    assert_eq!(enriched.canvas_graph.cards.len(), 1);
    assert_eq!(
        enriched.canvas_graph.cards[0].anchor.path,
        "Assets/Scripts/CombatLogic.cs"
    );

    // Valid Ring 2 blast priority merged; hallucinated line rejected.
    let primary_blast = enriched.blast_index.primary_graph().unwrap();
    assert!(primary_blast
        .outer_nodes
        .iter()
        .any(|n| n.risk_tags.contains(&BlastRiskTag::AiElevatedRisk)
            && n.tooltip.contains("missing Mythic branch")));
    assert!(!primary_blast
        .outer_nodes
        .iter()
        .any(|n| n.tooltip.contains("hallucinated line")));
}

/// An oversize user-selected trace is rejected instead of being read fully into memory.
#[test]
fn oversize_trace_file_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big.rove-trace.json");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(rove_review::sequence::MAX_TRACE_BYTES + 16)
        .unwrap();
    let small = dir.path().join("small.rove-trace.json");
    std::fs::write(&small, "{}").unwrap();
    let err =
        rove_review::sequence::diff_recorded_trace_files(&big, &small, &Cancellation::default())
            .unwrap_err();
    assert!(err.to_string().contains("MiB"), "unexpected error: {err}");
}

/// A commit-range review reads untouched files from that commit's tree, never today's disk.
#[test]
fn commit_target_source_reads_git_tree_not_working_disk() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::init(dir.path()).unwrap();
    let file = dir.path().join("Helper.cs");
    std::fs::write(&file, "class Helper { int v = 1; }\n").unwrap();
    let sub = dir.path().join("Game").join("Assets");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("Nested.cs"), "class Nested { int n = 1; }\n").unwrap();
    let mut index = repo.index().unwrap();
    index.add_path(std::path::Path::new("Helper.cs")).unwrap();
    index
        .add_path(std::path::Path::new("Game/Assets/Nested.cs"))
        .unwrap();
    index.write().unwrap();
    let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
    let sig = Signature::now("t", "t@example.com").unwrap();
    let oid = repo
        .commit(Some("HEAD"), &sig, &sig, "v1", &tree, &[])
        .unwrap();
    // Uncommitted edit on disk.
    std::fs::write(&file, "class Helper { int v = 2; }\n").unwrap();

    // Workspace opened at a repository subdirectory (Windows prefix uses `\`).
    let nested = rove_review::TargetSource::for_target(
        &sub,
        &rove_review::ReviewTarget::Commit(oid.to_string()),
    );
    assert!(nested
        .read_to_string("Nested.cs")
        .unwrap()
        .contains("n = 1"));
    assert!(nested
        .list_files()
        .unwrap()
        .iter()
        .any(|p| p.as_str() == "Nested.cs"));

    let at_commit = rove_review::TargetSource::for_target(
        dir.path(),
        &rove_review::ReviewTarget::Commit(oid.to_string()),
    );
    assert!(at_commit.is_commit());
    assert!(at_commit
        .read_to_string("Helper.cs")
        .unwrap()
        .contains("v = 1"));
    let listed = at_commit.list_files().unwrap();
    assert!(listed.iter().any(|p| p.as_str() == "Helper.cs"));

    let disk = rove_review::TargetSource::working_tree(dir.path());
    assert!(disk.read_to_string("Helper.cs").unwrap().contains("v = 2"));

    let missing = rove_review::TargetSource::for_target(
        dir.path(),
        &rove_review::ReviewTarget::Commit("0000000000000000000000000000000000000000".into()),
    );
    assert!(missing.read_to_string("Helper.cs").is_none());
}
