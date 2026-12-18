//! GPUI integration tests for Review Workbench UI, Local AI Config Modal, and Workbench Host.

use super::*;
use crate::code_view::HeatFilterLevel;
use crate::review::{
    ai_modal::ProfileProbeState,
    canvas_assets::{CanvasMode, CanvasToHostMessage, HostToCanvasMessage},
    canvas_backend::CanvasBackendEvent,
    registry as rev,
    sidebar::AiStatusDot,
};
use git2::{IndexAddOption, Repository, Signature};
use gpui::{TestAppContext, VisualTestContext};
use rove_ai::{
    AiConfig, AiProfile, AiProvider, AiProviderFactory, ApiProtocol, KeySource, MockAiProvider,
    ProbeReport, SecretStore, PROFILE_AGY_CLI, PROFILE_API_DEFAULT, PROFILE_CLAUDE_CLI,
    PROFILE_CODEX_CLI,
};
use rove_review::{LayerAlertKind, LayerId, ReviewProgressStore, SequenceSource};
use serde_json::json;
use std::fs;
use std::path::Path;

/// Builds a realistic temporary Git repository with C# files & Unity `.meta` assets:
/// - Base commit (`main`): `Scripts/State.cs`, `Scripts/Combat.cs`, `Scripts/Consumer.cs`,
///   `Assets/Icons/Hero.png`, `Assets/Icons/Hero.png.meta` (with iPhone + Android overrides).
/// - Working-tree branch edits:
///   - `Scripts/State.cs`: adds enum value `Stunned` (Contracts layer + Ring 2 consumer in `Consumer.cs`).
///   - `Scripts/Combat.cs`: moves `HelperA` below `HelperB` (F3 pure refactor fold) + adds new `if`
///     control-flow branch in `ApplyDamage` (F2 high heat).
///   - `Assets/Icons/NewHero.png` & `Assets/Icons/NewHero.png.meta` (missing Android override ->
///     deterministic `.meta` sibling alert on `AssetsAndMeta`).
fn build_review_git_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    let repo = Repository::init(root).expect("git init");
    let sig = Signature::now("Test Reviewer", "reviewer@example.com").expect("signature");

    let write = |rel: &str, content: &str| {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, content).unwrap();
    };

    write(
        "Scripts/State.cs",
        r#"namespace Game.Battle
{
    public enum BattleState
    {
        Idle,
        Attack,
    }
}
"#,
    );
    write(
        "Scripts/Combat.cs",
        r#"namespace Game.Battle
{
    public class Combat
    {
        public int HelperA(int v)
        {
            int x = v + 1;
            int y = x * 2;
            return y + 3;
        }

        public int HelperB(int v)
        {
            int a = v + 10;
            return a;
        }

        public int ApplyDamage(BattleState state, int raw)
        {
            return raw;
        }
    }
}
"#,
    );
    write(
        "Scripts/Consumer.cs",
        r#"namespace Game.Battle
{
    public class BattleHud
    {
        public string Describe(BattleState state)
        {
            switch (state)
            {
                case BattleState.Idle:
                    return "idle";
                case BattleState.Attack:
                    return "attack";
                default:
                    return "other";
            }
        }
    }
}
"#,
    );
    write("Assets/Icons/Hero.png", "PNG_BYTES_HERO");
    write(
        "Assets/Icons/Hero.png.meta",
        r#"fileFormatVersion: 2
guid: 11111111111111111111111111111111
TextureImporter:
  platformSettings:
  - buildTarget: DefaultTexturePlatform
    maxTextureSize: 1024
  - buildTarget: iPhone
    maxTextureSize: 512
  - buildTarget: Android
    maxTextureSize: 512
"#,
    );

    // Commit initial baseline on main.
    {
        let mut index = repo.index().unwrap();
        index.add_all(["*"], IndexAddOption::DEFAULT, None).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let oid = repo
            .commit(Some("HEAD"), &sig, &sig, "initial baseline", &tree, &[])
            .unwrap();
        let commit = repo.find_commit(oid).unwrap();
        // Ensure a `main` branch points to the baseline commit regardless of default init branch.
        if repo.find_branch("main", git2::BranchType::Local).is_err() {
            repo.branch("main", &commit, false).unwrap();
        }
        repo.branch("feat/review-test", &commit, true).unwrap();
        repo.set_head("refs/heads/feat/review-test").unwrap();
    }

    // Apply feature changes in working tree.
    write(
        "Scripts/State.cs",
        r#"namespace Game.Battle
{
    public enum BattleState
    {
        Idle,
        Attack,
        Stunned,
    }
}
"#,
    );
    write(
        "Scripts/Combat.cs",
        r#"namespace Game.Battle
{
    public class Combat
    {
        public int HelperB(int v)
        {
            int a = v + 10;
            return a;
        }

        public int HelperA(int v)
        {
            int x = v + 1;
            int y = x * 2;
            return y + 3;
        }

        public int ApplyDamage(BattleState state, int raw)
        {
            if (state == BattleState.Stunned)
            {
                return 0;
            }
            if (raw < 0)
            {
                return 0;
            }
            return raw;
        }
    }
}
"#,
    );
    write("Assets/Icons/NewHero.png", "PNG_BYTES_NEW_HERO");
    write(
        "Assets/Icons/NewHero.png.meta",
        r#"fileFormatVersion: 2
guid: 22222222222222222222222222222222
TextureImporter:
  platformSettings:
  - buildTarget: DefaultTexturePlatform
    maxTextureSize: 1024
  - buildTarget: iPhone
    maxTextureSize: 512
"#,
    );

    dir
}

fn open_workbench<'a>(
    root: &Path,
    cx: &'a mut TestAppContext,
) -> (Entity<Workbench>, &'a mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, cx| Workbench::new(root.into(), Instant::now(), cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        cx.refresh_windows();
    });
    cx.run_until_parked();
    (view, cx)
}

fn dispatch_review_command(view: &Entity<Workbench>, id: &'static str, cx: &mut VisualTestContext) {
    view.update_in(cx, |v, window, cx| {
        v.review_command(id, window, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        cx.refresh_windows();
    });
    cx.run_until_parked();
}

struct PerProfileMockFactory {
    ok_provider: Arc<MockAiProvider>,
    err_provider: Arc<MockAiProvider>,
}

impl AiProviderFactory for PerProfileMockFactory {
    fn build(
        &self,
        profile: &AiProfile,
        _secrets: &SecretStore,
    ) -> CoreResult<Arc<dyn AiProvider>> {
        if profile.id == PROFILE_CODEX_CLI {
            Ok(self.err_provider.clone())
        } else {
            Ok(self.ok_provider.clone())
        }
    }
}

/// 1. Legacy Explorer branch filter is completely removed while local worktree status still works,
///    and Review Workbench stays completely lazy on cold startup.
#[gpui::test]
fn legacy_explorer_branch_filter_is_removed_while_worktree_status_remains(cx: &mut TestAppContext) {
    let repo = build_review_git_repo();
    let (view, cx) = open_workbench(repo.path(), cx);

    // Advance the simulated clock so Explorer's periodic local worktree status reader runs after
    // workspace scan completes.
    for _ in 0..4 {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            cx.refresh_windows();
        });
        if cx.debug_bounds("explorer-local-changes").is_some() {
            break;
        }
    }

    // Legacy branch filter command & UI are gone.
    view.read_with(cx, |v, cx| {
        assert!(v
            .command_registry()
            .get("rove.explorer.toggleBranchFilter")
            .is_none());
        assert!(v
            .command_registry()
            .get("explorer.toggleBranchFilter")
            .is_none());
        // Review Workbench stayed completely lazy (no snapshot, no status bar clutter, no WebView2).
        assert!(v.review_snapshot().is_none());
        assert!(v.shell.status_bar.get(rev::STATUS_ITEM).is_none());
        assert_eq!(v.review_canvas_mock_log_for_test().borrow().created, 0);
        // Local worktree Git status badges remain fully functional in Explorer.
        assert_eq!(
            v.explorer.read(cx).worktree_badge("Scripts/Combat.cs"),
            Some(("M", "explorer.git.modified"))
        );
    });
    assert!(cx.debug_bounds("explorer-branch-filter").is_none());

    // Local worktree changes toggle in Explorer still works cleanly.
    assert!(
        cx.debug_bounds("explorer-local-changes").is_some(),
        "Explorer should still show local worktree changes toggle"
    );
}

/// 2. Opening Review container computes snapshot on a real temp git repo with C# files
///    (including moved refactor + enum consumer + `.meta` sibling baseline alert).
#[gpui::test]
fn opening_review_container_analyzes_real_git_repo_with_refactor_enum_and_meta(
    cx: &mut TestAppContext,
) {
    let repo = build_review_git_repo();
    let (view, cx) = open_workbench(repo.path(), cx);

    dispatch_review_command(&view, rev::OPEN, cx);

    view.read_with(cx, |v, _| {
        assert_eq!(v.shell.active_container(), rev::CONTAINER);
        assert!(v.shell.layout.sidebar_visible);

        let snap = v
            .review_snapshot()
            .expect("review snapshot should be computed after opening review container");
        assert!(snap.changed_file("Scripts/State.cs").is_some());
        assert!(snap.changed_file("Scripts/Combat.cs").is_some());
        assert!(snap.changed_file("Assets/Icons/NewHero.png.meta").is_some());

        // Contracts layer contains State.cs (enum addition).
        let contracts = snap
            .layers
            .iter()
            .find(|l| l.id == LayerId::Contracts)
            .unwrap();
        assert!(contracts.files.iter().any(|f| f == "Scripts/State.cs"));

        // CoreLogic layer contains Combat.cs with both F3 refactor fold and F2 heat.
        let core = snap
            .layers
            .iter()
            .find(|l| l.id == LayerId::CoreLogic)
            .unwrap();
        assert!(core.files.iter().any(|f| f == "Scripts/Combat.cs"));
        let combat_diff = snap.entity_diff("Scripts/Combat.cs").unwrap();
        assert!(
            !combat_diff.folds.is_empty(),
            "moved HelperA should produce at least one F3 RefactorFold"
        );
        let combat_heat = snap.heat_index.file("Scripts/Combat.cs").unwrap();
        assert!(
            combat_heat.peak_score > 0,
            "Combat.cs should carry deterministic F2 heat"
        );

        // AssetsAndMeta carries deterministic `.meta` sibling platform-block alert.
        let assets = snap
            .layers
            .iter()
            .find(|l| l.id == LayerId::AssetsAndMeta)
            .unwrap();
        assert!(
            assets
                .alerts
                .iter()
                .any(|a| a.kind == LayerAlertKind::MetaPlatformBlockMissing),
            "expected MetaPlatformBlockMissing alert on AssetsAndMeta, got {:?}",
            assets.alerts
        );

        // F5 Blast-Radius detects untouched Ring 2 enum consumer `Scripts/Consumer.cs`.
        assert!(
            snap.blast_index.graphs.iter().any(|g| g
                .outer_nodes
                .iter()
                .any(|n| n.path == "Scripts/Consumer.cs")),
            "expected untouched Consumer.cs in F5 blast radius"
        );

        // ActivityBar badge and StatusLeft entry reflect the active snapshot.
        assert_eq!(v.activity_badge(rev::CONTAINER), snap.files.len());
        let status = v
            .shell
            .status_bar
            .get(rev::STATUS_ITEM)
            .expect("review status bar entry should be visible");
        assert!(status.text.contains("$(git-branch)"));
    });

    // Review sidebar and pure-icon header actions are mounted in the window.
    assert!(cx.debug_bounds("review-sidebar").is_some());
    assert!(cx.debug_bounds("review-sidebar-actions").is_some());
    assert!(cx.debug_bounds("review-tb-ai").is_some());
    assert!(cx.debug_bounds("review-layer-assets").is_some());
}

/// 3. Peeling a virtual layer reduces ActivityBar badge, hides its files, and persists progress.
#[gpui::test]
fn peeling_virtual_layer_reduces_activity_badge_hides_files_and_persists(cx: &mut TestAppContext) {
    let repo = build_review_git_repo();
    let state_dir = tempfile::tempdir().expect("state dir");
    let store = ReviewProgressStore::with_base_dir(state_dir.path(), "test-workspace");
    let (view, cx) = open_workbench(repo.path(), cx);

    view.update(cx, |v, _| {
        v.set_review_progress_store_for_test(store.clone());
    });
    dispatch_review_command(&view, rev::OPEN, cx);

    let (initial_badge, assets_count) = view.read_with(cx, |v, cx| {
        let snap = v.review_snapshot().unwrap();
        let assets = snap
            .layers
            .iter()
            .find(|l| l.id == LayerId::AssetsAndMeta)
            .unwrap();
        let sb = v.review_sidebar().unwrap().read(cx);
        assert!(sb
            .visible_files()
            .iter()
            .any(|p| p == "Assets/Icons/NewHero.png.meta"));
        (v.activity_badge(rev::CONTAINER), assets.files.len())
    });
    assert!(assets_count >= 2);

    // Peel AssetsAndMeta layer.
    view.update(cx, |v, cx| {
        v.toggle_review_layer_peeled(LayerId::AssetsAndMeta, cx);
    });
    cx.run_until_parked();

    view.read_with(cx, |v, cx| {
        assert_eq!(
            v.activity_badge(rev::CONTAINER),
            initial_badge - assets_count,
            "peeling AssetsAndMeta should reduce ActivityBar badge immediately"
        );
        let sb = v.review_sidebar().unwrap().read(cx);
        assert!(
            !sb.visible_files()
                .iter()
                .any(|p| p.starts_with("Assets/Icons/")),
            "peeled layer files should be hidden from Changed Files list"
        );
        assert!(v
            .review_progress()
            .peeled_layers
            .contains(&LayerId::AssetsAndMeta));
    });

    // Verify persistence on disk via ReviewProgressStore.
    let loaded = store.load().expect("load persisted progress");
    let snap = view.read_with(cx, |v, _| v.review_snapshot().unwrap().clone());
    let persisted = loaded.progress(&snap.resolved_base_oid, &snap.resolved_target_key);
    assert!(persisted.peeled_layers.contains(&LayerId::AssetsAndMeta));
}

/// 4. Opening a changed file attaches heat & refactor fold overlays, and `Alt+H` / `Alt+R`
///    toggle them cleanly.
#[gpui::test]
fn opening_changed_file_attaches_heat_and_refactor_overlays_and_alt_h_alt_r_toggle(
    cx: &mut TestAppContext,
) {
    let repo = build_review_git_repo();
    let (view, cx) = open_workbench(repo.path(), cx);
    dispatch_review_command(&view, rev::OPEN, cx);

    // Open changed C# file `Scripts/Combat.cs`.
    view.update(cx, |v, cx| {
        v.open_documents()
            .open(
                Resource::Workspace(WorkspacePath::new("Scripts/Combat.cs").unwrap()),
                OpenOptions {
                    preview_tab: false,
                    ..Default::default()
                },
                Cancellation::default(),
            )
            .unwrap();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        cx.refresh_windows();
    });
    cx.run_until_parked();

    let code = view.read_with(cx, |v, _| v.code_view().clone());
    code.read_with(cx, |c, _| {
        assert!(
            c.review_heat().is_some(),
            "changed file should attach F2 FileHeatMap overlay"
        );
        assert_eq!(c.heat_filter(), HeatFilterLevel::All);
        assert!(
            c.refactor_fold_enabled(),
            "F3 refactor folding should be enabled by default"
        );
    });
    assert!(cx.debug_bounds("review-editor-heat").is_some());
    assert!(cx.debug_bounds("review-editor-fold").is_some());

    // Focus code view and press real `Alt+H` and `Alt+R` keybindings!
    cx.update(|window, cx| window.focus(&code.focus_handle(cx)));
    cx.run_until_parked();

    cx.simulate_keystrokes("alt-h");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.review_heat_filter(), HeatFilterLevel::MidAndHigh);
    });
    code.read_with(cx, |c, _| {
        assert_eq!(c.heat_filter(), HeatFilterLevel::MidAndHigh);
    });

    cx.simulate_keystrokes("alt-h");
    cx.run_until_parked();
    code.read_with(cx, |c, _| {
        assert_eq!(c.heat_filter(), HeatFilterLevel::HighOnly);
    });

    cx.simulate_keystrokes("alt-h");
    cx.run_until_parked();
    code.read_with(cx, |c, _| {
        assert_eq!(c.heat_filter(), HeatFilterLevel::All);
    });

    // `Alt+R` toggles refactor fold off and back on.
    cx.simulate_keystrokes("alt-r");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.review_refactor_fold_enabled()));
    code.read_with(cx, |c, _| assert!(!c.refactor_fold_enabled()));

    cx.simulate_keystrokes("alt-r");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.review_refactor_fold_enabled()));
    code.read_with(cx, |c, _| assert!(c.refactor_fold_enabled()));
}

/// 5. Review Canvas opens, switches F1 / F5 / F6 modes, handles `openCode { pushDetour: true }`
///    opening an untouched file with detour return pill, and `returnToAnchor` (`Alt+←`) jumps back.
/// A non-runtime WebView2 creation failure must not be retried on every frame; only an
/// explicit "open canvas" command retries once.
#[gpui::test]
fn review_canvas_creation_failure_does_not_recreate_every_frame(cx: &mut TestAppContext) {
    let repo = build_review_git_repo();
    let (view, cx) = open_workbench(repo.path(), cx);
    dispatch_review_command(&view, rev::OPEN, cx);
    dispatch_review_command(&view, rev::OPEN_CANVAS, cx);
    let mock_log = view.read_with(cx, |v, _| v.review_canvas_mock_log_for_test());
    assert_eq!(mock_log.borrow().created, 1);

    let sender = view.read_with(cx, |v, _| v.review_canvas_sender_for_test());
    sender
        .try_send(CanvasBackendEvent::Failed(
            "environment creation failed".into(),
        ))
        .unwrap();
    cx.run_until_parked();
    for _ in 0..5 {
        cx.update(|window, cx| {
            window.refresh();
            cx.refresh_windows();
        });
        cx.run_until_parked();
    }
    assert_eq!(
        mock_log.borrow().created,
        1,
        "failed WebView2 must not be recreated by frame sync"
    );

    dispatch_review_command(&view, rev::OPEN_CANVAS, cx);
    assert_eq!(mock_log.borrow().created, 2, "explicit open retries once");
}

#[gpui::test]
fn review_canvas_modes_detour_open_and_return_to_anchor(cx: &mut TestAppContext) {
    let repo = build_review_git_repo();
    let (view, cx) = open_workbench(repo.path(), cx);
    dispatch_review_command(&view, rev::OPEN, cx);

    // Open a changed anchor file first (`Scripts/Combat.cs`).
    view.update(cx, |v, cx| {
        v.open_documents()
            .open(
                Resource::Workspace(WorkspacePath::new("Scripts/Combat.cs").unwrap()),
                OpenOptions {
                    preview_tab: false,
                    ..Default::default()
                },
                Cancellation::default(),
            )
            .unwrap();
        cx.notify();
    });
    cx.run_until_parked();

    // Open Review Canvas tab (F1).
    dispatch_review_command(&view, rev::OPEN_CANVAS, cx);
    let mock_log = view.read_with(cx, |v, _| v.review_canvas_mock_log_for_test());
    assert_eq!(mock_log.borrow().created, 1);
    assert_eq!(
        view.read_with(cx, |v, _| v.review_canvas_mode()),
        CanvasMode::Canvas
    );
    assert!(
        mock_log
            .borrow()
            .typed_posted
            .iter()
            .any(|m| matches!(m, HostToCanvasMessage::SetSnapshot { .. })),
        "Review Canvas should receive initial SetSnapshot"
    );

    // Switch to F5 Blast-Radius and F6 Sequence Diff.
    dispatch_review_command(&view, rev::OPEN_BLAST_RADIUS, cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.review_canvas_mode()),
        CanvasMode::Blast
    );
    assert!(mock_log.borrow().typed_posted.iter().any(|m| matches!(
        m,
        HostToCanvasMessage::SetMode {
            mode: CanvasMode::Blast
        }
    )));

    dispatch_review_command(&view, rev::OPEN_SEQUENCE_DIFF, cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.review_canvas_mode()),
        CanvasMode::Sequence
    );
    assert!(mock_log.borrow().typed_posted.iter().any(|m| matches!(
        m,
        HostToCanvasMessage::SetMode {
            mode: CanvasMode::Sequence
        }
    )));

    // Simulate clicking an untouched Ring 2 node in Review Canvas (`OpenCode { push_detour: true }`).
    let sender = view.read_with(cx, |v, _| v.review_canvas_sender_for_test());
    sender
        .try_send(CanvasBackendEvent::Message(CanvasToHostMessage::OpenCode {
            path: "Scripts/Consumer.cs".into(),
            line: 6,
            col: 0,
            push_detour: true,
        }))
        .unwrap();
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        cx.refresh_windows();
    });
    cx.run_until_parked();

    // Untouched file opened and detour anchor pushed + breadcrumb pill visible.
    view.read_with(cx, |v, _| {
        assert_eq!(v.review_detour_stack().len(), 1);
        let active_res = v.editor.active().current().map(|t| t.resource.clone());
        assert_eq!(
            active_res,
            Some(Resource::Workspace(
                WorkspacePath::new("Scripts/Consumer.cs").unwrap()
            ))
        );
    });
    assert!(
        cx.debug_bounds("review-detour-return").is_some(),
        "compact detour return pill should appear in editor breadcrumb bar"
    );

    // Invoke `returnToAnchor` (`Alt+←`) and confirm stack pops & editor returns to anchor.
    dispatch_review_command(&view, rev::RETURN_TO_ANCHOR, cx);
    view.read_with(cx, |v, _| {
        assert!(v.review_detour_stack().is_empty());
        let active_res = v.editor.active().current().map(|t| t.resource.clone());
        assert_eq!(
            active_res,
            Some(Resource::Workspace(
                WorkspacePath::new("Scripts/Combat.cs").unwrap()
            ))
        );
    });
}

/// 6. AI Config modal opens, switches between Claude Code / Codex / AGY / API, runs async
///    connectivity probe with mock `AiProvider`, updates live status & error diagnostics without
///    ever leaking API keys into settings or config JSON.
#[gpui::test]
fn ai_config_modal_switches_providers_runs_async_probe_and_never_leaks_api_key(
    cx: &mut TestAppContext,
) {
    let repo = build_review_git_repo();
    let cfg_dir = tempfile::tempdir().expect("ai cfg dir");
    let cfg_path = cfg_dir.path().join("ai-config.json");
    let secrets_path = cfg_dir.path().join("ai-secrets.bin");
    let secrets = SecretStore::new(secrets_path);

    let ok_provider = Arc::new(MockAiProvider::new(
        Ok(ProbeReport {
            ok: true,
            latency_ms: 123,
            resolved_path_or_url: "https://api.anthropic.com".into(),
            detected_model: Some("claude-3-5-haiku-latest".into()),
            auth_summary: "dpapi".into(),
            diagnostic: None,
        }),
        Ok(json!({})),
    ));
    let err_provider = Arc::new(MockAiProvider::new(
        Ok(ProbeReport {
            ok: false,
            latency_ms: 45,
            resolved_path_or_url: "codex".into(),
            detected_model: None,
            auth_summary: "local".into(),
            diagnostic: Some("codex binary not found in PATH".into()),
        }),
        Ok(json!({})),
    ));
    let factory = Arc::new(PerProfileMockFactory {
        ok_provider: ok_provider.clone(),
        err_provider: err_provider.clone(),
    });

    let (view, cx) = open_workbench(repo.path(), cx);
    view.update(cx, |v, _| {
        v.set_review_ai_for_test(
            AiConfig::default(),
            secrets.clone(),
            factory,
            Some(cfg_path.clone()),
        );
    });

    // Open AI Config modal.
    dispatch_review_command(&view, rev::OPEN_AI_CONFIG, cx);
    assert!(cx.debug_bounds("review-ai-modal").is_some());
    assert!(cx.debug_bounds("ai-row-claude-cli").is_some());
    assert!(cx.debug_bounds("ai-row-codex-cli").is_some());
    assert!(cx.debug_bounds("ai-row-agy-cli").is_some());
    assert!(cx.debug_bounds("ai-row-api-default").is_some());

    let modal = view.read_with(cx, |v, _| v.review_ai_modal().unwrap().clone());

    // Switch through all 4 providers and test Codex (expected diagnostic error).
    modal.update(cx, |m, cx| {
        m.set_enabled(true, cx);
        m.select_profile(PROFILE_CLAUDE_CLI, cx);
        m.select_profile(PROFILE_AGY_CLI, cx);
        m.select_profile(PROFILE_CODEX_CLI, cx);
        m.trigger_test(PROFILE_CODEX_CLI, cx);
    });
    cx.run_until_parked();

    assert_eq!(err_provider.probe_calls(), 1);
    modal.read_with(cx, |m, _| match m.probe_state(PROFILE_CODEX_CLI) {
        ProfileProbeState::Err { message, .. } => {
            assert!(message.contains("codex binary not found"));
        }
        other => panic!("expected error probe state for codex, got {other:?}"),
    });

    // Switch to Direct API, pick Anthropic protocol, enter raw API key (masked), test & save.
    let secret_key = "sk-super-secret-test-key-999";
    modal.update(cx, |m, cx| {
        m.select_profile(PROFILE_API_DEFAULT, cx);
        m.set_api_protocol(ApiProtocol::Anthropic, cx);
        m.set_api_key_input(secret_key, cx);
    });
    assert!(modal.read_with(cx, |m, cx| m.is_api_key_masked(cx)));

    modal.update(cx, |m, cx| {
        m.trigger_test(PROFILE_API_DEFAULT, cx);
    });
    cx.run_until_parked();

    assert_eq!(ok_provider.probe_calls(), 1);
    modal.read_with(cx, |m, _| match m.probe_state(PROFILE_API_DEFAULT) {
        ProfileProbeState::Ok(report) => assert_eq!(report.latency_ms, 123),
        other => panic!("expected ok probe state for api-default, got {other:?}"),
    });

    // Live AI status dot reflects Connected(123ms).
    view.read_with(cx, |v, _| {
        assert_eq!(v.review.ai_status_dot(), AiStatusDot::Connected(123));
    });

    // Confirm and close modal.
    modal.update(cx, |m, cx| m.confirm_and_close(cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.review_ai_modal().is_none()));

    // Verify API key NEVER leaked into persisted `ai-config.json` or in-memory `AiConfig`,
    // while encrypted DPAPI `SecretStore` holds it safely!
    let saved_json = fs::read_to_string(&cfg_path).expect("saved ai-config.json");
    assert!(
        !saved_json.contains(secret_key),
        "plaintext API key must NEVER appear in ai-config.json"
    );
    let cfg_clone = view.read_with(cx, |v, _| v.review_ai_config().clone());
    let serialized_cfg = serde_json::to_string(&cfg_clone).unwrap();
    assert!(!serialized_cfg.contains(secret_key));
    assert_eq!(
        secrets.get(PROFILE_API_DEFAULT).unwrap().as_deref(),
        Some(secret_key)
    );

    // Re-open modal and verify `env:VAR_NAME` unmasks the input and switches KeySource to EnvVar.
    dispatch_review_command(&view, rev::OPEN_AI_CONFIG, cx);
    let modal2 = view.read_with(cx, |v, _| v.review_ai_modal().unwrap().clone());
    modal2.update(cx, |m, cx| {
        m.select_profile(PROFILE_API_DEFAULT, cx);
        m.set_api_key_input("env:ANTHROPIC_API_KEY", cx);
    });
    assert!(!modal2.read_with(cx, |m, cx| m.is_api_key_masked(cx)));
    modal2.update(cx, |m, cx| m.confirm_and_close(cx));
    cx.run_until_parked();

    view.read_with(cx, |v, _| {
        let p = v.review_ai_config().profile(PROFILE_API_DEFAULT).unwrap();
        assert_eq!(p.key_source, KeySource::EnvVar("ANTHROPIC_API_KEY".into()));
    });
}

/// 7. Importing a `.rove-trace.json` before/after pair switches F6 Sequence Diff from
///    `StaticInferred` to `RecordedTrace` and pushes updated payload to Review Canvas.
#[gpui::test]
fn importing_rove_trace_pair_switches_sequence_diff_to_recorded_trace(cx: &mut TestAppContext) {
    let repo = build_review_git_repo();
    let trace_dir = tempfile::tempdir().expect("trace dir");
    let before_path = trace_dir.path().join("before.rove-trace.json");
    let after_path = trace_dir.path().join("after.rove-trace.json");

    fs::write(
        &before_path,
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "label": "before",
            "actors": [
                { "id": "combat", "name": "Combat" },
                { "id": "hud", "name": "BattleHud" },
                { "id": "audio", "name": "AudioManager" }
            ],
            "calls": [
                { "seq": 1, "caller": "combat", "callee": "hud", "method": "OnHit", "file": "Scripts/Combat.cs", "line": 18 },
                { "seq": 2, "caller": "combat", "callee": "audio", "method": "PlayLegacySfx", "file": "Scripts/Combat.cs", "line": 20 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    fs::write(
        &after_path,
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "label": "after",
            "actors": [
                { "id": "combat", "name": "Combat" },
                { "id": "hud", "name": "BattleHud" },
                { "id": "vfx", "name": "StunVfx" }
            ],
            "calls": [
                { "seq": 1, "caller": "combat", "callee": "hud", "method": "OnHit", "file": "Scripts/Combat.cs", "line": 18 },
                { "seq": 2, "caller": "combat", "callee": "vfx", "method": "ShowStun", "file": "Scripts/Combat.cs", "line": 22 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let (view, cx) = open_workbench(repo.path(), cx);
    dispatch_review_command(&view, rev::OPEN, cx);
    dispatch_review_command(&view, rev::OPEN_SEQUENCE_DIFF, cx);

    // Initially F6 is StaticInferred.
    view.read_with(cx, |v, _| {
        let snap = v.review_snapshot().unwrap();
        assert!(
            matches!(
                snap.sequence_diff.source,
                SequenceSource::StaticInferred { .. }
            ),
            "before trace import, sequence diff must be StaticInferred"
        );
    });

    // Import before/after `.rove-trace.json` pair.
    view.update(cx, |v, cx| {
        v.import_review_trace_pair(before_path.clone(), after_path.clone(), cx);
    });
    cx.run_until_parked();

    view.read_with(cx, |v, _| {
        assert_eq!(v.review_canvas_mode(), CanvasMode::Sequence);
        let snap = v.review_snapshot().unwrap();
        match &snap.sequence_diff.source {
            SequenceSource::RecordedTrace {
                before_path: bp,
                after_path: ap,
            } => {
                assert_eq!(bp, &before_path);
                assert_eq!(ap, &after_path);
            }
            other => panic!("expected RecordedTrace after import, got {other:?}"),
        }
        assert_eq!(snap.sequence_diff.added_count, 1);
        assert_eq!(snap.sequence_diff.removed_count, 1);
        assert_eq!(snap.sequence_diff.unchanged_count, 1);
    });

    let mock_log = view.read_with(cx, |v, _| v.review_canvas_mock_log_for_test());
    assert!(
        mock_log.borrow().typed_posted.iter().any(|m| matches!(
            m,
            HostToCanvasMessage::SetSnapshot { payload }
                if payload.sequence.as_ref().is_some_and(|s| matches!(
                    s.diff.source,
                    SequenceSource::RecordedTrace { .. }
                ))
        )),
        "Review Canvas should receive updated RecordedTrace SequencePayload"
    );
}

fn write_trace(path: &Path, label: &str, callee: &str, method: &str) {
    fs::write(
        path,
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "label": label,
            "actors": [
                { "id": "combat", "name": "Combat" },
                { "id": callee, "name": callee }
            ],
            "calls": [
                { "seq": 1, "caller": "combat", "callee": callee, "method": method, "file": "Scripts/Combat.cs", "line": 18 }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
}

/// Entry-point coverage for `refresh`, `selectBase`, `importTrace` and `testAiConnection`
/// through the `review_command` dispatch path (AGENTS.md §5.2 rule 3).
#[gpui::test]
fn refresh_select_base_import_trace_and_test_connection_commands(cx: &mut TestAppContext) {
    let repo = build_review_git_repo();
    let (view, cx) = open_workbench(repo.path(), cx);
    dispatch_review_command(&view, rev::OPEN, cx);
    let first_gen = view.read_with(cx, |v, _| v.review_snapshot().unwrap().generation);

    // rove.review.refresh: re-runs analysis and publishes a newer snapshot.
    dispatch_review_command(&view, rev::REFRESH, cx);
    view.read_with(cx, |v, _| {
        assert!(v.review_snapshot().unwrap().generation > first_gen);
    });

    // rove.review.selectBase: git reads happen off the UI thread, then the picker opens with
    // the auto base and recent commits.
    dispatch_review_command(&view, rev::SELECT_BASE, cx);
    view.read_with(cx, |v, _| {
        let (open, choices) = v.review_base_picker_for_test();
        assert!(open, "base picker should be shown");
        assert!(choices.iter().any(|c| c == "auto"));
        assert!(choices.iter().any(|c| c.starts_with("commit:")));
    });

    // rove.review.importTrace: the command opens the system file dialog (not implemented by
    // GPUI's test platform) and hands the chosen pair to `import_review_trace_pair`; drive that
    // directly. Two quick imports keep only the newer pair.
    let trace_dir = tempfile::tempdir().expect("trace dir");
    let (a_before, a_after, b_before, b_after) = (
        trace_dir.path().join("a-before.rove-trace.json"),
        trace_dir.path().join("a-after.rove-trace.json"),
        trace_dir.path().join("b-before.rove-trace.json"),
        trace_dir.path().join("b-after.rove-trace.json"),
    );
    write_trace(&a_before, "a0", "hud", "OnHit");
    write_trace(&a_after, "a1", "hud", "OnHitV2");
    write_trace(&b_before, "b0", "audio", "Play");
    write_trace(&b_after, "b1", "audio", "PlayV2");
    view.update(cx, |v, cx| {
        v.import_review_trace_pair(a_before.clone(), a_after.clone(), cx);
        v.import_review_trace_pair(b_before.clone(), b_after.clone(), cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        match &v.review_snapshot().unwrap().sequence_diff.source {
            SequenceSource::RecordedTrace { before_path, .. } => {
                assert_eq!(before_path, &b_before, "older import must not win");
            }
            other => panic!("expected RecordedTrace, got {other:?}"),
        }
    });

    // rove.review.testAiConnection: probes the active profile through the provider factory.
    let ok_provider = Arc::new(MockAiProvider::new(
        Ok(ProbeReport {
            ok: true,
            latency_ms: 7,
            resolved_path_or_url: "claude".into(),
            detected_model: None,
            auth_summary: "cli".into(),
            diagnostic: None,
        }),
        Ok(json!({})),
    ));
    let factory = Arc::new(PerProfileMockFactory {
        ok_provider: ok_provider.clone(),
        err_provider: ok_provider.clone(),
    });
    let cfg_dir = tempfile::tempdir().expect("ai cfg dir");
    view.update(cx, |v, _| {
        v.set_review_ai_for_test(
            AiConfig {
                active_profile: PROFILE_CLAUDE_CLI.into(),
                ..AiConfig::default()
            },
            SecretStore::new(cfg_dir.path().join("ai-secrets.bin")),
            factory,
            None,
        );
    });
    dispatch_review_command(&view, rev::TEST_AI_CONNECTION, cx);
    assert_eq!(ok_provider.probe_calls(), 1);
}

/// `rove.ai.enabled` in settings.json is authoritative: the modal switch writes it, and an
/// explicit `false` written to settings.json turns AI off (kill switch), syncing the open modal.
#[gpui::test]
fn settings_json_explicit_false_disables_ai_and_modal_switch_writes_setting(
    cx: &mut TestAppContext,
) {
    let repo = build_review_git_repo();
    let cfg_dir = tempfile::tempdir().expect("ai cfg dir");
    let user = tempfile::tempdir().expect("user settings dir");
    let mut options = rove_config::SettingsOptions::new(user.path(), user.path().join("backup"));
    options.watch = None;
    let settings = Arc::new(rove_config::SettingsService::open(
        options,
        crate::app_settings::registry().unwrap(),
    ));
    let root = repo.path().to_owned();
    let (view, cx) = cx.add_window_view(|_, cx| {
        Workbench::with_settings(root, Instant::now(), LayoutStore::disabled(), settings, cx)
            .unwrap()
    });
    cx.run_until_parked();
    let factory = Arc::new(PerProfileMockFactory {
        ok_provider: Arc::new(MockAiProvider::new(
            Err(rove_base::Error::Cancelled),
            Ok(json!({})),
        )),
        err_provider: Arc::new(MockAiProvider::new(
            Err(rove_base::Error::Cancelled),
            Ok(json!({})),
        )),
    });
    view.update(cx, |v, _| {
        v.set_review_ai_for_test(
            AiConfig::default(),
            SecretStore::new(cfg_dir.path().join("ai-secrets.bin")),
            factory,
            Some(cfg_dir.path().join("ai-config.json")),
        );
    });
    let read_setting = |view: &Entity<Workbench>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| AiConfig::enabled_setting(&*v.settings))
    };
    assert!(!read_setting(&view, cx), "AI is off by default");

    // Modal switch → settings.json `rove.ai.enabled = true`.
    dispatch_review_command(&view, rev::OPEN_AI_CONFIG, cx);
    let modal = view.read_with(cx, |v, _| v.review_ai_modal().unwrap().clone());
    modal.update(cx, |m, cx| m.set_enabled(true, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.review_ai_config().enabled));
    assert!(
        read_setting(&view, cx),
        "modal switch must persist rove.ai.enabled"
    );

    // User edits settings.json to an explicit `false` → AI turns off, modal follows.
    view.update(cx, |wb, cx| {
        let key: Arc<str> = rove_ai::SETTING_ENABLED.into();
        futures_lite::future::block_on(wb.settings.write(
            key.clone(),
            rove_config::Scope::default(),
            rove_base::Value::Bool(false),
            Cancellation::default(),
        ))
        .unwrap();
        wb.settings_changed(&BTreeSet::from([key]), cx);
    });
    cx.run_until_parked();
    assert!(!view.read_with(cx, |v, _| v.review_ai_config().enabled));
    assert!(!modal.read_with(cx, |m, _| m.current_config().enabled));
}
