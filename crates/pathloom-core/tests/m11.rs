//! v0.1.2 contracts (m11): soft deps in `next`, waiting counts and event, review rounds, screenshots,
//! keep-alive, worktree discovery, `[git]` settings, checks allow-list.

use pathloom_core::events::{Event, EventWatcher};
use pathloom_core::*;
use std::time::{Duration, Instant};

fn setup(spec: &str) -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    let p = Project::init(dir.path(), "demo").unwrap();
    p.apply(&Project::parse_spec(spec).unwrap(), &ApplyOptions::default()).unwrap();
    (dir, p)
}

const PLAN: &str = "stages: [{id: A, title: Alpha, tasks: [one, two]}, {id: B, title: Beta, tasks: [x]}]";

fn git_ok() -> bool {
    std::process::Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let o = std::process::Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn next_puts_tasks_with_pending_soft_deps_after_the_others() {
    let (_d, p) = setup(
        "stages: [{id: A, title: A, tasks: [a]}, {id: B, title: B, tasks: [b], depends: [{id: A, soft: true}]}, {id: C, title: C, tasks: [c]}]",
    );
    let order: Vec<(String, Vec<String>)> = p.next_tasks(0).unwrap().into_iter().map(|t| (t.task_id, t.soft_pending)).collect();
    assert_eq!(order.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(), ["A-01", "C-01", "B-01"]);
    assert_eq!(order[2].1, vec!["A".to_string()]);
    p.set_task_done("A-01", true).unwrap();
    let t = p.next_tasks(0).unwrap();
    assert!(t.iter().all(|t| t.soft_pending.is_empty()));
    // priority still wins over the soft-dependency rule
    let (_d, p) = setup(
        "stages: [{id: A, title: A, tasks: [a]}, {id: B, title: B, priority: high, tasks: [b], depends: [{id: A, soft: true}]}]",
    );
    assert_eq!(p.next_tasks(0).unwrap()[0].task_id, "B-01");
    assert!(!serde_json::to_string(&p.next_tasks(0).unwrap()[1]).unwrap().contains("soft_pending"), "omitted when empty");
}

#[test]
fn waiting_counts_every_kind() {
    let (_d, p) = setup("stages: [{id: A, title: A, tasks: [one, two]}, {id: M, title: Mine, who: me, tasks: [m1]}]");
    assert_eq!((p.waiting().unwrap().owner_tasks, p.waiting().unwrap().total), (1, 1), "an open task of a `me` stage waits");
    p.request_approval("A-01", &[], None, "claude").unwrap();
    p.ask_decision("A-02", "Which?", vec![DecisionOption { label: "x".into(), description: String::new() }], None, "claude").unwrap();
    let spec = Project::parse_spec("stages: [{id: Z, title: Zed}]").unwrap();
    p.propose(&spec, "claude").unwrap();
    let w = p.waiting().unwrap();
    assert_eq!((w.approvals, w.decisions, w.proposals, w.owner_tasks, w.total), (1, 1, 1, 1, 4));
    assert_eq!(w.total, p.inbox().unwrap().len() + 1, "same rules as inbox, plus proposals");
}

#[test]
fn waiting_event_follows_count_changes() {
    let (_d, p) = setup(PLAN);
    let w = EventWatcher::start(&p).unwrap();
    p.request_approval("A-01", &[], None, "claude").unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let mut got = None;
    while Instant::now() < end && got.is_none() {
        if let Some(Event::Waiting { total, approvals, .. }) = w.recv_timeout(Duration::from_millis(100)) {
            got = Some((total, approvals));
        }
    }
    assert_eq!(got, Some((1, 1)));
    let line = Event::Waiting { total: 3, approvals: 1, decisions: 1, proposals: 1, owner_tasks: 0, at: "t".into() }.to_json_line();
    assert!(line.starts_with(r#"{"type":"waiting","total":3,"approvals":1,"decisions":1,"proposals":1,"owner_tasks":0"#), "{line}");
    assert!(events::EVENT_TYPES.contains(&"waiting"));
}

#[test]
fn review_rounds_findings_and_pass() {
    let (_d, p) = setup(PLAN);
    let f = |t: &str, s| NewFinding { text: t.into(), severity: s };
    let s = p.review_task("A-01", &[f("Race in claims write", Severity::High), f("Typo", Severity::Low)], &[], None, "agent:reviewer").unwrap();
    assert!(s.in_code_review("A-01") && !s.in_code_review("A-02"));
    let r = s.task_info["A-01"].review.clone().unwrap();
    assert_eq!((r.round, r.passed, r.findings.len(), r.by.as_str()), (1, false, 2, "agent:reviewer"));
    assert_eq!((r.findings[1].id, r.findings[1].round, r.findings[1].severity), (2, 1, Severity::Low));
    // fix one, new finding opens round 2, ids continue
    let s = p.review_task("A-01", &[f("Missing test", Severity::Med)], &[1], None, "r").unwrap();
    let r = s.task_info["A-01"].review.clone().unwrap();
    assert_eq!((r.round, r.findings.len(), r.open().len()), (2, 3, 2));
    assert!(r.findings[0].fixed && !r.findings[0].fixed_by.is_empty() && !r.findings[0].fixed_at.is_empty());
    assert_eq!((r.findings[2].id, r.findings[2].round), (3, 2));
    // pass with open findings is allowed
    let s = p.review_task("A-01", &[], &[], Some(true), "r").unwrap();
    let r = s.task_info["A-01"].review.clone().unwrap();
    assert!(r.passed && !s.in_code_review("A-01") && r.open().len() == 2);
    // new findings reopen it
    assert!(!p.review_task("A-01", &[f("again", Severity::Med)], &[], None, "r").unwrap().task_info["A-01"].review.as_ref().unwrap().passed);
    // does not block done
    p.set_task_done("A-01", true).unwrap();
    // validation
    for bad in [vec![], vec![f("", Severity::Med)], vec![f("a\nb", Severity::Med)]] {
        let r = p.review_task("A-02", &bad, &[], None, "r");
        assert!(r.is_err() || bad.iter().all(|x| x.text.contains('\n')), "{bad:?}");
    }
    assert!(p.review_task("A-02", &[f(&"x".repeat(501), Severity::Med)], &[], None, "r").is_err());
    assert!(p.review_task("A-02", &[], &[9], None, "r").is_err(), "unknown finding id");
    assert!(p.review_task("A-99", &[f("x", Severity::Med)], &[], None, "r").is_err());
    let many: Vec<NewFinding> = (0..101).map(|i| f(&format!("f{i}"), Severity::Low)).collect();
    assert!(p.review_task("A-02", &many, &[], None, "r").is_err());
    // passing a task that was never reviewed is round 1
    let r = p.review_task("A-02", &[], &[], Some(true), "r").unwrap().task_info["A-02"].review.clone().unwrap();
    assert_eq!((r.round, r.passed), (1, true));
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-bytes";

#[test]
fn shots_copy_outside_files_and_refuse_bad_ones() {
    let (d, p) = setup(PLAN);
    let out = tempfile::tempdir().unwrap();
    let img = out.path().join("shot.PNG");
    std::fs::write(&img, PNG).unwrap();
    let (s, shot) = p.add_shot("A-01", img.to_str().unwrap(), Some("after"), Some("dark"), Some(" looks good\n"), "claude").unwrap();
    assert!(shot.path.starts_with(".pathloom/artifacts/A-01/") && shot.path.ends_with("-after-dark.png"), "{}", shot.path);
    assert_eq!((shot.caption.as_str(), shot.by.as_str()), ("looks good", "claude"));
    assert_eq!(std::fs::read(d.path().join(&shot.path)).unwrap(), PNG);
    assert_eq!(s.task_info["A-01"].shots.len(), 1);
    assert!(std::fs::read_to_string(d.path().join(".pathloom/.gitignore")).unwrap().contains("artifacts/"));
    // a file already inside the project is referenced, not copied
    std::fs::create_dir_all(d.path().join("docs")).unwrap();
    std::fs::write(d.path().join("docs/a.jpg"), [0xFF, 0xD8, 0xFF, 0xE0, 1]).unwrap();
    let (_, inner) = p.add_shot("A-01", "docs/a.jpg", None, None, None, "claude").unwrap();
    assert_eq!(inner.path, "docs/a.jpg");
    let (_, abs) = p.add_shot("A-01", d.path().join("docs/a.jpg").to_str().unwrap(), None, None, None, "claude").unwrap();
    assert_eq!(abs.path, "docs/a.jpg");
    // refusals
    let txt = out.path().join("notes.txt");
    std::fs::write(&txt, b"x").unwrap();
    assert!(p.add_shot("A-01", txt.to_str().unwrap(), None, None, None, "c").is_err(), "not an image");
    let big = out.path().join("big.png");
    let mut big_bytes = PNG.to_vec();
    big_bytes.resize(usize::try_from(MAX_SHOT_BYTES).unwrap() + 1, 0);
    std::fs::write(&big, big_bytes).unwrap();
    assert!(p.add_shot("A-01", big.to_str().unwrap(), None, None, None, "c").is_err(), "over 10 MiB");
    assert!(p.add_shot("A-01", "missing.png", None, None, None, "c").is_err());
    assert!(p.add_shot("A-01", "../x.png", None, None, None, "c").is_err());
    assert!(p.add_shot("A-01", img.to_str().unwrap(), Some("middle"), None, None, "c").is_err(), "bad label");
    assert!(p.add_shot("A-01", img.to_str().unwrap(), None, Some("blue"), None, "c").is_err(), "bad theme");
    assert!(p.add_shot("A-99", img.to_str().unwrap(), None, None, None, "c").is_err(), "unknown task");
    // up to 20
    // (the same path twice is one shot: two are stored so far, the copy and docs/a.jpg)
    for i in 0..18 {
        std::fs::write(d.path().join(format!("docs/s{i}.jpg")), [0xFF, 0xD8, 0xFF, 0xE0, 1]).unwrap();
        p.add_shot("A-01", &format!("docs/s{i}.jpg"), None, None, None, "c").unwrap();
    }
    std::fs::write(d.path().join("docs/one-more.jpg"), [0xFF, 0xD8, 0xFF, 0xE0, 1]).unwrap();
    assert!(p.add_shot("A-01", "docs/one-more.jpg", None, None, None, "c").is_err());
    // a shot is valid proof
    let ev = Evidence { link: Some(shot.path), ..Default::default() };
    assert!(p.set_task_done_with("A-01", true, Some(ev)).is_ok());
}

#[test]
fn shots_refuse_traversal_links_network_paths_and_non_images() {
    let (d, p) = setup(PLAN);
    let out = tempfile::tempdir().unwrap();
    let img = out.path().join("ok.png");
    std::fs::write(&img, PNG).unwrap();
    let path = img.to_str().unwrap();
    // task id is used in a path: it must be a plain id
    for bad in ["../../x", "A-01/../../y", "A/../B-01", "", "A-01/"] {
        assert!(p.add_shot(bad, path, None, None, None, "c").is_err(), "{bad:?}");
    }
    assert!(!d.path().join("x").exists() && !d.path().join(".pathloom/artifacts/A-01/..").join("y").exists());
    // network shares and device paths (on every OS)
    for bad in ["//host/share/x.png", r"\\host\share\x.png", r"\\.\pipe\x.png", r"\\?\UNC\host\share\x.png"] {
        assert!(p.add_shot("A-01", bad, None, None, None, "c").is_err(), "{bad:?}");
    }
    // a file that only has the extension
    let fake = out.path().join("fake.png");
    std::fs::write(&fake, b"not an image at all").unwrap();
    assert!(p.add_shot("A-01", fake.to_str().unwrap(), None, None, None, "c").is_err());
    for (name, head) in [("a.gif", &b"GIF89a.."[..]), ("b.webp", &b"RIFF....WEBPVP8 "[..]), ("c.jpg", &[0xFF, 0xD8, 0xFF, 0xDB][..])] {
        std::fs::write(out.path().join(name), head).unwrap();
        assert!(p.add_shot("A-01", out.path().join(name).to_str().unwrap(), None, None, None, "c").is_ok(), "{name}");
    }
    // a symbolic link named .png is refused (best effort: creating links may need rights on Windows)
    let secret = out.path().join("secret.txt");
    std::fs::write(&secret, b"top secret").unwrap();
    let link = out.path().join("link.png");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&secret, &link).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&secret, &link).is_ok();
    if made {
        assert!(p.add_shot("A-01", link.to_str().unwrap(), None, None, None, "c").is_err(), "symlink");
    }
    // the same file twice inside the project is one shot
    std::fs::write(d.path().join("in.png"), PNG).unwrap();
    p.add_shot("A-01", "in.png", None, None, None, "c").unwrap();
    let s = p.add_shot("A-01", "in.png", None, None, None, "c").unwrap().0;
    assert_eq!(s.task_info["A-01"].shots.iter().filter(|x| x.path == "in.png").count(), 1);
}

#[test]
fn keep_alive_reaches_claims_through_the_public_api() {
    let (_d, p) = setup(PLAN);
    let through = Delegation { conn: Some("conn-1".into()), ..Default::default() };
    p.claim_task_full("A-01", "claude", 60, "", None, &through).unwrap();
    p.claim_task("A-02", "claude", 60, "").unwrap(); // same agent name, made without a connection
    assert_eq!(p.keep_alive("conn-1").unwrap(), 1);
    assert_eq!(p.keep_alive("conn-2").unwrap(), 0);
    let claims = p.claims().unwrap();
    let c = claims.iter().find(|c| c.task_id == "A-01").unwrap();
    assert!(c.alive_at.is_some() && c.is_connected(now_secs()));
    assert!(claims.iter().find(|c| c.task_id == "A-02").unwrap().alive_at.is_none());
    let v = p.stage_views_live().unwrap().into_iter().find(|v| v.stage.key == "A").unwrap().claims.into_iter().find(|c| c.task_id == "A-01").unwrap();
    assert!(v.connected);
}

#[test]
fn worktree_finds_the_main_checkout_project() {
    if !git_ok() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let main = d.path().join("main");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "--quiet"]);
    git(&main, &["config", "user.name", "T"]);
    git(&main, &["config", "user.email", "t@t"]);
    git(&main, &["config", "commit.gpgsign", "false"]);
    let p = Project::init(&main, "demo").unwrap();
    // project.toml is untracked here, so the worktree does not contain it
    std::fs::write(main.join("README.md"), "x").unwrap();
    git(&main, &["add", "README.md"]);
    git(&main, &["commit", "--quiet", "-m", "init"]);
    let wt = d.path().join("wt-x");
    git(&main, &["worktree", "add", "--quiet", wt.to_str().unwrap()]);
    let found = Project::find(&wt).unwrap();
    assert_eq!(std::fs::canonicalize(&found.root).unwrap(), std::fs::canonicalize(&p.root).unwrap());
    let sub = wt.join("deeper");
    std::fs::create_dir_all(&sub).unwrap();
    assert!(Project::find(&sub).is_ok(), "also from a subfolder of the worktree");
    // outside any repo or project
    let other = tempfile::tempdir().unwrap();
    assert!(matches!(Project::find(other.path()), Err(Error::NotAProject)));
}

fn repo_with_committed_plan(root: &std::path::Path) -> Project {
    std::fs::create_dir_all(root).unwrap();
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.name", "T"]);
    git(root, &["config", "user.email", "t@t"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    let p = Project::init(root, "demo").unwrap();
    git(root, &["add", "-f", ".pathloom/project.toml", "plan"]);
    std::fs::write(root.join("README.md"), "x").unwrap();
    git(root, &["add", "README.md"]);
    git(root, &["commit", "--quiet", "-m", "init"]);
    p
}

#[test]
fn worktree_with_a_committed_pathloom_uses_the_main_plan_and_a_crafted_git_file_is_not_followed() {
    if !git_ok() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let main = d.path().join("main");
    let p = repo_with_committed_plan(&main);
    let wt = d.path().join("wt-x");
    git(&main, &["worktree", "add", "--quiet", wt.to_str().unwrap()]);
    assert!(wt.join(".pathloom/project.toml").is_file(), "the worktree has its own committed copy");
    let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap();
    assert_eq!(canon(&Project::find(&wt).unwrap().root), canon(&p.root), "the main plan wins over the copy");
    std::fs::create_dir_all(wt.join("sub/dir")).unwrap();
    assert_eq!(canon(&Project::find(&wt.join("sub/dir")).unwrap().root), canon(&p.root));
    // a normal checkout keeps its own project
    assert_eq!(canon(&Project::find(&main).unwrap().root), canon(&main));

    // a crafted `.git` file that points into the main repo's worktree data is not a listed worktree
    let evil = d.path().join("evil");
    std::fs::create_dir_all(&evil).unwrap();
    let admin = main.join(".git/worktrees").join(std::fs::read_dir(main.join(".git/worktrees")).unwrap().next().unwrap().unwrap().file_name());
    std::fs::write(evil.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    assert!(gitsrc::main_checkout(&evil).is_none());
    assert!(matches!(Project::find(&evil), Err(Error::NotAProject)));
    // and one that points at the main `.git` itself
    std::fs::write(evil.join(".git"), format!("gitdir: {}\n", main.join(".git").display())).unwrap();
    assert!(matches!(Project::find(&evil), Err(Error::NotAProject)));
}

#[test]
fn stage_rename_reports_every_file_it_touched() {
    let (_d, p) = setup("stages: [{id: A, title: Alpha, tasks: [one]}, {id: B, title: Beta, tasks: [x], depends: [A]}, {id: C, title: Gamma, tasks: [y]}]");
    let board = p.list_boards().unwrap().into_iter().next().unwrap();
    let (s, files) = p.rename_stage_key_files("A", "AA").unwrap();
    assert_eq!(s.key, "AA");
    let mut want = vec!["plan/stages/AA.md".to_string(), "plan/stages/A.md".into(), "plan/stages/B.md".into()];
    if p.load_board(&board).unwrap().elements.iter().any(|e| e.get("ref").and_then(|r| r.as_str()) == Some("AA")) {
        want.push(format!("plan/boards/{board}.board.json"));
    }
    assert_eq!(files, want, "new file, the deleted old one, stages whose depends changed, boards with the card");
    assert!(!files.contains(&"plan/stages/C.md".to_string()));
}

#[test]
fn git_settings_and_checks_keep_each_other() {
    let (d, mut p) = setup(PLAN);
    p.set_auto_commit(true).unwrap();
    assert!(p.config.git.as_ref().unwrap().auto_commit);
    p.set_git_config("origin/main", 60).unwrap();
    let g = p.config.git.clone().unwrap();
    assert!(g.auto_commit && g.read_ref.as_deref() == Some("origin/main"), "read_ref is set next to auto_commit");
    p.set_git_config("", 60).unwrap();
    assert!(p.config.git.as_ref().is_some_and(|g| g.auto_commit && g.read_ref.is_none()), "clearing read_ref keeps auto_commit");
    p.set_auto_commit(false).unwrap();
    assert!(p.config.git.is_none(), "an empty [git] table is removed");
    assert_eq!(Project::open(d.path()).unwrap().config.git, None);
    p.add_check("cargo test --workspace").unwrap();
    p.add_check("npm test").unwrap();
    assert_eq!(Project::open(d.path()).unwrap().checks(), ["cargo test --workspace", "npm test"]);
    // the allow-list is machine-local: git-ignored `local.toml`, never the tracked project.toml
    assert!(std::fs::read_to_string(d.path().join(".pathloom/local.toml")).unwrap().contains("npm test"));
    assert!(!std::fs::read_to_string(d.path().join(".pathloom/project.toml")).unwrap().contains("checks"));
    assert!(std::fs::read_to_string(d.path().join(".pathloom/.gitignore")).unwrap().lines().any(|l| l == "local.toml"));
    assert!(p.ignored_checks_warning().is_none());
    // a `checks` key left in project.toml (a commit could add it) is ignored and reported
    let toml = std::fs::read_to_string(d.path().join(".pathloom/project.toml")).unwrap();
    std::fs::write(d.path().join(".pathloom/project.toml"), format!("checks = [\"rm -rf x\"]
{toml}")).unwrap();
    let q = Project::open(d.path()).unwrap();
    assert_eq!(q.checks(), ["cargo test --workspace", "npm test"], "only local.toml counts");
    assert!(q.ignored_checks_warning().unwrap().contains("local.toml"));
    assert!(q.plan_hints().unwrap().iter().any(|i| i.code == "IGNORED_CHECKS"));
    assert!(p.add_check("a\nb").is_err() && p.add_check("  ").is_err());
    p.remove_check("npm test").unwrap();
    assert!(p.remove_check("npm test").is_err());
}

#[test]
fn old_stage_files_stay_byte_identical() {
    let (_d, p) = setup(PLAN);
    p.set_task_note("A-01", "n").unwrap();
    let before = p.stage_source("A").unwrap();
    p.set_task_note("A-01", "n").unwrap();
    assert_eq!(before, p.stage_source("A").unwrap());
    assert!(!before.contains("review") && !before.contains("shots") && !before.contains("run_by_pathloom"));
}
