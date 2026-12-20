//! Bundled Specmint retired (`[NS-05]`): a board store whose legacy specs setting is on, with a
//! folder and variant of its own, at the host's level and the project's, opens again as it was.
//! No launch of any of the six harnesses is given a Specmint skill, folder or brief section, and
//! nothing is placed under `<cf_home>/integrations`. The legacy folder is still read, read-only,
//! by the specs viewer.

use std::sync::Mutex;

use cf_harness::capabilities::LaunchCapabilities;
use cf_proto::{AppSpecs, SpecVariant};

use super::recovery::disk_runtime_with;
use super::*;

/// The legacy specs folder of each project here: not the default `.specs`.
const FOLDER: &str = "notes/legacy-specs";

/// A real adapter's launch, kept with the role brief it was given; what is started is one that
/// runs nothing.
struct Recorded {
    real: Arc<dyn Harness>,
    seen: Arc<Mutex<Vec<(String, LaunchSpec)>>>,
}

impl Harness for Recorded {
    fn id(&self) -> &'static str {
        self.real.id()
    }

    fn flags(&self) -> &'static [Flag] {
        self.real.flags()
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.keep(member, self.real.launch(member))
    }

    fn launch_with_capabilities(&self, member: &MemberLaunch<'_>, caps: &LaunchCapabilities) -> LaunchSpec {
        self.keep(member, self.real.launch_with_capabilities(member, caps))
    }
}

impl Recorded {
    fn keep(&self, member: &MemberLaunch<'_>, spec: LaunchSpec) -> LaunchSpec {
        self.seen.lock().unwrap().push((member.role_brief.to_owned(), spec));
        MockHarness("recorded").launch(member)
    }
}

/// A store as an earlier build left it: specs on at the host's level (`tdd-html`) and the
/// project's (`core-html`), both in [`FOLDER`], with a Chief and a Counsel on `harness`. The host
/// that wrote it is gone; the one given is opened on it again.
fn legacy_store_opened_again(dir: &Path, harness: &str, open: impl Fn() -> Arc<dyn Harness>) -> Arc<BoardRuntime> {
    let rt = disk_runtime_with(dir, 10_000, open());
    let app = AppSpecs { on: true, folder: Some(FOLDER.to_owned()), variant: Some(SpecVariant::TddHtml) };
    rt.board.ledger().app_specs_set(&app).unwrap();
    let p = project_of(&rt, dir, "p");
    rt.board.ledger().project_specs_set(p.id, Some(true), Some(FOLDER), Some(SpecVariant::CoreHtml)).unwrap();
    member_on(&rt, &p, "chief", MemberRole::Chief, harness, None);
    member_on(&rt, &p, "guide1", MemberRole::Counsel, harness, None);
    drop(rt);
    disk_runtime_with(dir, 10_000, open())
}

/// Everything a launch hands its harness, as text: arguments, environment, and each file's path
/// and contents.
fn launch_text(spec: &LaunchSpec) -> Vec<String> {
    let env = spec.env.iter().map(|(name, value)| format!("{name}={value}"));
    let files = spec.files.iter().flat_map(|file| [file.path.display().to_string(), file.contents.clone()]);
    spec.args.iter().cloned().chain(env).chain(files).collect()
}

/// `--settings <file>`'s JSON, from the launch's own files.
fn settings_named(spec: &LaunchSpec) -> serde_json::Value {
    let at = spec.args.iter().position(|arg| arg == "--settings").expect("--settings");
    let file = spec.files.iter().find(|file| file.path == Path::new(&spec.args[at + 1])).expect("its file");
    serde_json::from_str(&file.contents).unwrap()
}

#[tokio::test]
async fn no_harness_launch_is_given_specmint_with_legacy_specs_on() {
    let adapters = cf_harness::all();
    let mut ids: Vec<&str> = adapters.iter().map(|real| real.id()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["agy", "claude", "codex", "devin", "muse", "pi"]);
    for real in adapters {
        let id = real.id();
        let tmp = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let open = || -> Arc<dyn Harness> { Arc::new(Recorded { real: Arc::clone(&real), seen: Arc::clone(&seen) }) };
        let rt = legacy_store_opened_again(tmp.path(), id, open);
        let p = rt.board.ledger().projects().unwrap().remove(0);
        let app = rt.board.ledger().app_specs().unwrap();
        assert_eq!((p.effective_specs(&app).on, p.effective_specs(&app).folder.as_str()), (true, FOLDER), "{id}");
        rt.set_paused(p.id, false);
        for name in ["chief", "guide1"] {
            let member = rt.board.ledger().member_by_name(p.id, name).unwrap().unwrap();
            rt.start_pane(&member, PaneKey::own(member.id));
        }

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "{id}: the Chief and Counsel launched");
        for (brief, spec) in seen.iter() {
            for gone in ["Specmint", "specmint", "SKILL.md", "## Project specifications", FOLDER] {
                assert!(!brief.contains(gone), "{id}: the brief names {gone:?}:\n{brief}");
            }
            for text in launch_text(spec) {
                let lower = text.to_lowercase();
                assert!(!lower.contains("specmint") && !lower.contains("skill.md"), "{id}: {text}");
            }
            assert!(!spec.args.iter().any(|arg| arg.starts_with("--skill")), "{id}: {:?}", spec.args);
            let launches = tmp.path().join("launches");
            for added in spec.args.windows(2).filter(|pair| pair[0] == "--add-dir").map(|pair| &pair[1]) {
                assert!(Path::new(added).starts_with(&launches), "{id}: --add-dir {added}");
            }
            if id == "claude" {
                let permissions = &settings_named(spec)["permissions"];
                assert_eq!(permissions["additionalDirectories"], serde_json::Value::Null, "{id}");
            }
        }
        assert!(!tmp.path().join("integrations").exists(), "{id}: nothing is placed");
    }
}

#[tokio::test]
async fn the_specs_viewer_still_reads_a_legacy_folder_and_leaves_it_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = legacy_store_opened_again(tmp.path(), "mock", || Arc::new(MockHarness("mock")));
    let p = rt.board.ledger().projects().unwrap().remove(0);
    let folder = Path::new(&p.dir).join(FOLDER);
    std::fs::create_dir_all(folder.join("auth")).unwrap();
    let registry = "| ID | Title | Status | Priority |\n|---|---|---|---|\n| auth | Auth | active | high |\n";
    let spec = "---\nid: auth\ntitle: Auth\nstatus: active\npriority: high\n---\n\n## Overview\n\nRotate tokens.\n\n\
                ## Acceptance Criteria\n\n- [ ] Tokens rotate\n";
    std::fs::write(folder.join("registry.md"), registry).unwrap();
    std::fs::write(folder.join("auth/SPEC.md"), spec).unwrap();
    let before: Vec<_> = ["registry.md", "auth/SPEC.md"].map(|file| std::fs::read(folder.join(file)).unwrap()).into();
    let person = |call| rt.handle(None, Some("p"), None, None, call).unwrap();

    // The project's saved setting, as it was written.
    let BoardReply::SpecsSettings { settings } = person(BoardCall::SpecsGet) else { panic!("expected SpecsSettings") };
    assert_eq!((settings.applied.on, settings.applied.folder.as_str()), (true, FOLDER));
    assert!(settings.specmint.version.is_none() && settings.specmint.variants.is_empty(), "no bundled Specmint");
    let shown = rt.board.ledger().project(p.id).unwrap().unwrap();
    assert_eq!(shown.specs_override().map(|o| (o.on, o.folder, o.variant)), {
        Some((Some(true), Some(FOLDER.to_owned()), Some(SpecVariant::CoreHtml)))
    });

    // The viewer reads it.
    let BoardReply::SpecsTree { tree } = person(BoardCall::SpecsTree) else { panic!("expected SpecsTree") };
    assert!(tree.exists && tree.folder == FOLDER, "{tree:?}");
    let paths: Vec<&str> = tree
        .entries
        .iter()
        .flat_map(|entry| std::iter::once(entry).chain(&entry.entries))
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(paths, ["registry.md", "auth", "auth/SPEC.md"]);
    let BoardReply::SpecsFile { file } = person(BoardCall::SpecsFile { path: "auth/SPEC.md".to_owned() }) else {
        panic!("expected SpecsFile")
    };
    assert_eq!(file.content, spec);

    let after: Vec<_> = ["registry.md", "auth/SPEC.md"].map(|file| std::fs::read(folder.join(file)).unwrap()).into();
    assert_eq!(after, before, "the legacy folder is left as it was");
    assert!(!tmp.path().join("integrations").exists(), "nothing is placed");
}
