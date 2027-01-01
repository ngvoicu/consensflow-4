//! Integration suite: caller authorization, scope, project paths, hooks, relay, and demo verdicts.
//!
//! A test whose member runs in a terminal is for Unix: the stand-in that plays it is a script of
//! `/bin/sh`. The others run on Windows too.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[cfg(unix)]
#[path = "common/codex.rs"]
mod codex;
mod common;

use common::*;

#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    common::run_host_as_a_process_of_its_own();
}

/// The unattended demo's verdict (`cf4-demo-verdict`) on a scene whose worker and
/// Chief run `worker` and `chief` on their turns: whether it passed, and what it said. The
/// person gives T-1 to the worker, as the demo's Chief does; its result goes to the Chief.
#[cfg(unix)]
fn demo_verdict(worker: &str, chief: &str, secs: u32) -> (bool, String) {
    demo_verdict_after(None, worker, &[chief], secs)
}

/// As [`demo_verdict`], with the Chief's turns given one by one, and with a line of the
/// person's to the Chief first when `first` names one.
#[cfg(unix)]
fn demo_verdict_after(first: Option<&str>, worker: &str, chief: &[&str], secs: u32) -> (bool, String) {
    let scene = Scene::new_chief(Door::TypedLine, chief);
    scene.member("w1", "worker", &[worker]);
    if let Some(line) = first {
        scene.cf4(&["say", "chief", line]);
        wait(10, "the Chief's first turn", || scene.board().unread_for_you > 0);
    }
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write the single word hi into hello.txt.", "--to", "w1"]);
    let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4-demo-verdict")))
        .args([scene.project.as_os_str()])
        .args([secs.to_string()])
        .env("CF4_SOCKET", &scene.host.socket)
        .output()
        .unwrap();
    (done.success(), String::from_utf8_lossy(&done.stdout).into_owned())
}

#[cfg(unix)]
const DEMO_WORKER: &str = "cf4 inbox > /dev/null && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi'";

#[cfg(unix)]
const DEMO_CHIEF: &str = "cf4 inbox > /dev/null && cf4 task accept T-1 > /dev/null && cf4 say you 'T-1 is in: I read hello.txt myself and it holds hi.' > /dev/null";

#[cfg(unix)]
#[test]
fn the_demo_passes_when_the_task_is_finished_the_file_is_right_and_the_chief_has_written() {
    let (passed, said) = demo_verdict(DEMO_WORKER, DEMO_CHIEF, 60);
    assert!(passed && said.starts_with("DEMO PASSED"), "{said}");
}

#[cfg(unix)]
#[test]
fn the_demo_fails_in_time_when_the_worker_never_reports() {
    let (passed, said) = demo_verdict("cf4 inbox > /dev/null", DEMO_CHIEF, 12);
    assert!(!passed, "{said}");
    assert!(said.starts_with("DEMO FAILED: after 12 s, T-1 is working."), "{said}");
}

#[cfg(unix)]
#[test]
fn the_demo_fails_at_once_when_the_task_was_accepted_with_the_wrong_file() {
    let wrong = "cf4 inbox > /dev/null && echo hello > hello.txt && cf4 task finish 'hello.txt holds hi'";
    let (passed, said) = demo_verdict(wrong, DEMO_CHIEF, 60);
    assert!(!passed, "{said}");
    assert!(
        said.starts_with("DEMO FAILED: T-1 was accepted, but hello.txt holds \"hello\\n\" and not \"hi\"."),
        "{said}"
    );
}

#[cfg(unix)]
#[test]
fn the_demo_fails_at_once_when_the_task_was_accepted_with_no_file() {
    let (passed, said) = demo_verdict("cf4 inbox > /dev/null && cf4 task finish 'hello.txt holds hi'", DEMO_CHIEF, 60);
    assert!(!passed, "{said}");
    assert!(said.starts_with("DEMO FAILED: T-1 was accepted, but there is no hello.txt"), "{said}");
}

/// A line the Chief wrote before the task was accepted ("the worker is starting") is not its
/// result, though it waits unread for the person.
#[cfg(unix)]
#[test]
fn the_demo_does_not_take_an_earlier_line_of_the_chiefs_for_its_result() {
    let chief = [
        "cf4 inbox > /dev/null && cf4 say you 'Worker is starting.' > /dev/null",
        "cf4 inbox > /dev/null && cf4 task accept T-1 > /dev/null",
    ];
    let worker = "cf4 inbox > /dev/null && sleep 1 && echo hi > hello.txt && cf4 task finish 'hello.txt holds hi'";
    let (passed, said) = demo_verdict_after(Some("w1 will report T-1 to you."), worker, &chief, 12);
    assert!(!passed, "{said}");
    assert!(
        said.starts_with(
            "DEMO FAILED: after 12 s, T-1 is finished, but the Chief has not written to you since it was accepted."
        ),
        "{said}"
    );
}

/// The file's own bytes are compared: "h", a NUL and "i" is not "hi".
#[cfg(unix)]
#[test]
fn the_demo_fails_when_the_file_holds_other_bytes_that_print_alike() {
    let worker = "cf4 inbox > /dev/null && printf 'h\\000i' > hello.txt && cf4 task finish 'hello.txt holds hi'";
    let (passed, said) = demo_verdict(worker, DEMO_CHIEF, 60);
    assert!(!passed, "{said}");
    assert!(
        said.starts_with("DEMO FAILED: T-1 was accepted, but hello.txt holds \"h\\x00i\" and not \"hi\"."),
        "{said}"
    );
}

#[cfg(unix)]
#[test]
fn the_demo_fails_in_time_when_the_chief_never_writes_to_the_person() {
    let silent_chief = "cf4 inbox > /dev/null && cf4 task accept T-1 > /dev/null";
    let (passed, said) = demo_verdict(DEMO_WORKER, silent_chief, 12);
    assert!(!passed, "{said}");
    assert!(
        said.starts_with(
            "DEMO FAILED: after 12 s, T-1 is finished, but the Chief has not written to you since it was accepted."
        ),
        "{said}"
    );
}

/// Opened from the Finder, an app is given `/usr/bin:/bin:/usr/sbin:/sbin`. A member's PATH
/// has cf4's folder first, then the host's, then each of the system's folders of programs that
/// is there (Homebrew's on a Mac; a test names its own with `CF4_MACHINE_FOLDERS`, and an
/// environment a test makes has none otherwise). The owner, 2026-12-03: "Fix Mac harness
/// discovery with the standard GUI path".
#[cfg(unix)]
#[test]
fn a_members_path_has_the_systems_folders_of_programs_after_the_finders() {
    let scene = Scene::make(None, |root| {
        std::fs::create_dir_all(root.join("brew")).unwrap();
        let folders = std::env::join_paths([root.join("brew"), root.join("gone")]).unwrap();
        let env = Env::from_pairs(
            scene_env(root)
                .iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .chain([("CF4_MACHINE_FOLDERS".into(), folders)]),
        );
        let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
        Host::start_with(root, Arc::new(harness), env)
    });
    let seen = scene.o("member-path.txt");
    scene.start_chief(&[&format!("printf '%s' \"$PATH\" > {seen}; cf4 inbox > /dev/null")]);
    scene.cf4(&["say", "chief", "Look."]);
    wait(10, "the Chief to have written its PATH", || {
        std::fs::read_to_string(&seen).is_ok_and(|text| !text.is_empty())
    });
    let path = std::fs::read_to_string(&seen).unwrap();
    let cf4_dir = Path::new(env!("CARGO_BIN_EXE_cf4")).parent().unwrap().to_path_buf();
    let mut expected = vec![cf4_dir];
    expected.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin"].map(PathBuf::from));
    expected.push(scene.root.join("brew"));
    assert_eq!(std::env::split_paths(&path).collect::<Vec<_>>(), expected, "{path}");
}

#[test]
fn board_reads_preserve_the_revision_and_announce_no_changes() {
    let scene = Scene::new(Door::File);
    scene.member("w1", "worker", &[]);
    scene.cf4(&["task", "new", "Not given to anybody yet"]);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let revision = scene.board().change;
    runtime.block_on(async {
        let (client, _) = HostClient::connect(&scene.host.socket, "a window").await.unwrap();
        let mut events = client.subscribe();
        // Drain notifications from project setup.
        tokio::time::sleep(Duration::from_millis(600)).await;
        while events.try_recv().is_ok() {}
        for call in [
            cf_proto::BoardCall::Show { tasks: None },
            cf_proto::BoardCall::TaskShow { task_id: Some("T-1".to_owned()) },
            cf_proto::BoardCall::ProjectList,
        ] {
            let request = HostRequest::Board {
                member: None,
                project: Some(scene.project.to_string_lossy().into_owned()),
                call,
                session: None,
                op_id: None,
            };
            assert!(matches!(client.request(request).await.unwrap(), HostResponse::Board { .. }));
        }
        tokio::time::sleep(Duration::from_millis(600)).await;
        // A window that refreshes on BoardChanged must not trigger its own next refresh.
        // The same connection also receives host-wide desktop lease snapshots from parallel processes.
        loop {
            match events.try_recv() {
                Ok(cf_proto::HostEvent::DesktopLeaseChanged { .. }) => {}
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
                other => panic!("unexpected event after board reads: {other:?}"),
            }
        }
    });
    assert_eq!(scene.board().change, revision);
}

#[test]
fn a_project_named_by_its_short_name_is_that_project_whatever_folders_there_are() {
    // The host runs somewhere, and that place has folders of its own: here `src` and
    // `tests`, beside this file. A short name that is also such a folder's name is the
    // project's all the same. Taken for a folder of the host's, it reached another project,
    // or none.
    assert!(Path::new("src").is_dir() && Path::new("tests").is_dir(), "the host's folder is this crate's");
    let scene = Scene::new(Door::TypedLine);
    let other = scene.root.join("elsewhere");
    a_folder(&other);
    let other_steps = scene.root.join("other-chief.steps");
    std::fs::write(&other_steps, "\n").unwrap();
    scene.cf4(&[
        "project",
        "add",
        &other.to_string_lossy(),
        "--name",
        "src",
        "--harness",
        "scripted",
        "--",
        &other_steps.to_string_lossy(),
    ]);
    let from = |cwd: &Path, args: &[&str]| {
        let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(args.iter().copied())
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    };

    // By its short name, from anywhere: the project of that name, and only it.
    let (ok, out, why) = from(&scene.root, &["--project", "src", "project", "describe", "of src"]);
    assert!(ok, "{why}");
    assert_eq!(out, "The description of src is saved.\n");
    let list = scene.cf4(&["project", "list"]);
    assert!(list.contains(&format!("src  src  {}  of src\n", other.display())), "{list}");
    assert!(list.contains(&format!("demo  demo  {}\n", scene.project.display())), "{list}");

    // A word that is no project's short name is not looked for among the host's folders.
    let (ok, _, why) = from(&scene.root, &["--project", "tests", "board"]);
    assert!(!ok && why.contains("no project has the short name tests"), "{why}");

    // A folder is named with its path, and by whoever asks from where they are.
    std::fs::create_dir_all(scene.project.join("sub")).unwrap();
    for folder in [".", "./sub", "sub/"] {
        let (ok, out, why) = from(&scene.project, &["--project", folder, "board"]);
        assert!(ok && out.starts_with("demo ("), "{folder}: {out}{why}");
    }
    let (ok, out, _) = from(&scene.root, &["--project", &scene.project.join("sub").to_string_lossy(), "board"]);
    assert!(ok && out.starts_with("demo ("), "{out}");
}

#[cfg(unix)]
#[test]
fn a_folder_names_the_project_it_is_in_after_it_is_followed_to_where_it_leads() {
    // A project inside another, and `..` from inside it: the folder asked for is the
    // parent's, though as it is typed it begins with the inner project's own path. A link
    // inside a project that leads into a third project names the third.
    let scene = Scene::new(Door::TypedLine);
    let inner = scene.project.join("modules");
    a_folder(&inner);
    let steps = scene.root.join("sub-chief.steps");
    std::fs::write(&steps, "\n").unwrap();
    let steps = steps.to_string_lossy().into_owned();
    scene.cf4(&["project", "add", &inner.to_string_lossy(), "--harness", "scripted", "--", &steps]);
    let third = scene.root.join("third");
    a_folder(&third);
    scene.cf4(&["project", "add", &third.to_string_lossy(), "--harness", "scripted", "--", &steps]);
    std::os::unix::fs::symlink(&third, inner.join("to-third")).unwrap();
    let from = |cwd: &Path, folder: &str, text: &str| {
        let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(["--project", folder, "project", "describe", text])
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        assert!(done.success(), "{}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).into_owned()
    };
    let described = |slug: &str| {
        scene
            .cf4(&["project", "list"])
            .lines()
            .find(|line| line.starts_with(&format!("{slug}  ")))
            .and_then(|line| line.split("  ").nth(3).map(str::to_owned))
    };

    assert_eq!(from(&inner, "..", "for the parent"), "The description of demo is saved.\n");
    assert_eq!(described("demo").as_deref(), Some("for the parent"));
    assert_eq!(described("modules"), None);

    assert_eq!(from(&inner, "./to-third", "for the third"), "The description of third is saved.\n");
    assert_eq!(described("third").as_deref(), Some("for the third"));
    assert_eq!(described("modules"), None);

    // The inner project is still itself, by `.` and by a folder of its own.
    std::fs::create_dir_all(inner.join("src")).unwrap();
    assert_eq!(from(&inner.join("src"), ".", "for the inner"), "The description of modules is saved.\n");
    assert_eq!(described("modules").as_deref(), Some("for the inner"));
    assert_eq!(described("demo").as_deref(), Some("for the parent"));

    // A folder that is not there names no project, and nothing is written: not one a build
    // has yet to make, under a link or not; not a link whose end was cleaned away; not a
    // path that crosses a file. Each of these, read as it is written, named the project it
    // is written in.
    let refused = |cwd: &Path, folder: &str| {
        let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(["--project", folder, "project", "describe", "must not be written"])
            .cwd(cwd)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        let why = String::from_utf8_lossy(&done.stderr).into_owned();
        assert!(!done.success() && why.contains("no folder is at"), "{folder}: {why}");
    };
    let gone = inner.join("no-such").join("..").join("..").join("also-gone");
    refused(&scene.root, &gone.to_string_lossy());
    refused(&inner, "./to-third/not-built-yet");
    refused(&inner, "./not-built-yet");
    // The link's end is cleaned away, as a build's output is.
    let output = third.join("generated");
    std::fs::create_dir_all(&output).unwrap();
    std::os::unix::fs::symlink(&output, inner.join("reference")).unwrap();
    assert_eq!(from(&inner, "./reference", "by its build's output"), "The description of third is saved.\n");
    std::fs::remove_dir(&output).unwrap();
    refused(&inner, "./reference");
    // A link to a file, and a folder named beneath it.
    std::fs::write(third.join("README"), "a file").unwrap();
    std::os::unix::fs::symlink(third.join("README"), inner.join("guide")).unwrap();
    refused(&inner, "./guide/examples");
    // The link itself is a file's name, with a slash after it or without: no folder.
    refused(&inner, "./guide");
    refused(&inner, "./guide/");
    refused(&third, "./README");
    for (slug, text) in [("demo", "for the parent"), ("modules", "for the inner"), ("third", "by its build's output")] {
        assert_eq!(described(slug).as_deref(), Some(text), "{slug}");
    }
}

#[test]
fn a_folder_under_the_persons_home_is_under_their_home_however_it_is_written() {
    // `~` reaches cf4 as it is when the path is in quotes, as a path with a space in it is.
    // Joined to where the person is, it named whatever project they were in.
    let scene = Scene::new(Door::TypedLine);
    let home = scene.root.join("their home");
    let docs = home.join("Team Docs");
    a_folder(&docs);
    let steps = scene.root.join("docs-chief.steps");
    std::fs::write(&steps, "\n").unwrap();
    let steps = steps.to_string_lossy().into_owned();
    scene.cf4(&["project", "add", &docs.to_string_lossy(), "--harness", "scripted", "--", &steps]);
    let describe = |folder: &str, text: &str| {
        let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(["--project", folder, "project", "describe", text])
            .cwd(&scene.project)
            .env("CF4_SOCKET", &scene.host.socket)
            .env("HOME", &home)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    };
    let described = |slug: &str| {
        scene
            .cf4(&["project", "list"])
            .lines()
            .find(|line| line.starts_with(&format!("{slug}  ")))
            .and_then(|line| line.split("  ").nth(3).map(str::to_owned))
    };

    std::fs::create_dir_all(docs.join("guides")).unwrap();
    for (folder, text) in [("~/Team Docs", "one"), ("~//Team Docs/", "two"), ("~/Team Docs/guides", "three")] {
        let (ok, out, why) = describe(folder, text);
        assert!(ok, "{folder}: {why}");
        assert_eq!(out, "The description of Team Docs is saved.\n", "{folder}");
        assert_eq!(described("team-docs").as_deref(), Some(text), "{folder}");
    }
    assert_eq!(described("demo"), None, "the project the person was in was written to");

    // The home folder itself is no project; a folder that is not there names none, under
    // the home or under a project in it.
    for (folder, says) in [
        ("~", "no project is at"),
        ("~/nothing here", "no folder is at"),
        ("~/Team Docs/not-there-yet", "no folder is at"),
    ] {
        let (ok, _, why) = describe(folder, "nowhere");
        assert!(!ok && why.contains(says), "{folder}: {why}");
    }
    assert_eq!(described("demo"), None);
    assert_eq!(described("team-docs").as_deref(), Some("three"));

    // A project is added from the home in the same words: in quotes too, and never as a
    // folder of that spelling where the person is.
    let fresh = home.join("Fresh Repo");
    a_folder(&fresh);
    std::fs::create_dir_all(scene.project.join("~/Fresh Repo")).unwrap();
    let added = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
        .args(["project", "add", "~/Fresh Repo", "--harness", "scripted", "--", &steps])
        .cwd(&scene.project)
        .env("CF4_SOCKET", &scene.host.socket)
        .env("HOME", &home)
        .output()
        .unwrap();
    assert!(added.success(), "{}", String::from_utf8_lossy(&added.stderr));
    let listed = scene.cf4(&["project", "list"]);
    let fresh = cf_base::paths::canonical(&fresh).unwrap();
    assert!(listed.contains(&*fresh.to_string_lossy()), "{listed}");
}

#[test]
fn a_projects_folder_is_never_read_from_where_the_host_runs() {
    // The window passes on what the person typed. A folder that is not written from the
    // top would be looked for in the place the host happens to run in.
    let scene = Scene::new(Door::TypedLine);
    let steps = scene.root.join("fresh.steps");
    std::fs::write(&steps, "cf4 inbox > /dev/null\n").unwrap();
    let start = |dir: &str| {
        asked(
            &scene,
            cf_proto::BoardCall::ProjectStart {
                sessions: Vec::new(),
                dir: dir.to_owned(),
                name: None,
                members: vec![cf_proto::board::MemberSpec {
                    tier: None,
                    name: "chief".to_owned(),
                    role: cf_proto::MemberRole::Chief,
                    harness: "scripted".to_owned(),
                    model: None,
                    effort: None,
                    read: None,
                    args: vec![steps.to_string_lossy().into_owned()],
                    is_consensus_coordinator: false,
                    in_consensus: false,
                }],
                rules: None,
            },
        )
    };
    // This crate's own folder, as the host would find it from where it runs: `.` and `src`.
    for relative in [".", "src", "../cf4"] {
        let refused = start(relative);
        let HostResponse::Error { message, .. } = refused else { panic!("{relative}: {refused:?}") };
        assert!(message.contains("written from the top"), "{relative}: {message}");
        let looked_up = asked(&scene, cf_proto::BoardCall::ProjectLookup { dir: relative.to_owned() });
        assert!(matches!(looked_up, HostResponse::Error { .. }), "{relative}: {looked_up:?}");
    }
    assert_eq!(scene.cf4(&["project", "list"]).lines().count(), 1);

    // A folder inside a project is a folder like any other: the board asks nothing of
    // what a folder holds, and whether it is a repository of anything.
    let below = scene.project.join("docs");
    std::fs::create_dir_all(&below).unwrap();
    let started = start(&below.to_string_lossy());
    assert!(matches!(started, HostResponse::Board { .. }), "{started:?}");
    assert_eq!(scene.cf4(&["project", "list"]).lines().count(), 2);

    // `~` is the person's home folder, as it is everywhere: one slash after it or two.
    // With two, what follows was taken from the top of the disk.
    let home = scene.root.join("home");
    a_folder(&home.join("fresh"));
    let started = start("~//fresh");
    let HostResponse::Board { reply, .. } = started else { panic!("{started:?}") };
    let BoardReply::ProjectStarted { project, .. } = *reply else { panic!("{reply:?}") };
    assert_eq!(Path::new(&project.dir), cf_base::paths::canonical(home.join("fresh")).unwrap());
    let looked_up = asked(&scene, cf_proto::BoardCall::ProjectLookup { dir: "~/fresh".to_owned() });
    let HostResponse::Board { reply, .. } = looked_up else { panic!("{looked_up:?}") };
    let BoardReply::Project { project: found } = *reply else { panic!("{reply:?}") };
    assert_eq!(found.slug, project.slug);
}

#[cfg(unix)]
#[test]
fn the_persons_own_settings_are_handed_to_the_launch_and_its_folder_and_files_are_theirs_alone() {
    // Devin and Muse Code take a hook for one run only in place of the person's own settings,
    // so the launch carries them: the host reads the file the harness names, in the person's
    // config folder, at each launch. A copy of them may be among the launch's files (Devin's
    // config), so the launch's folder and files are its owner's alone.
    let scene = Scene::bare_new(Door::TypedLine);
    let own = scene.root.join("home/.config/scripted/settings.json");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, r#"{"hooks":{}} // the person's"#).unwrap();
    let seen = scene.o("own-settings.txt");
    scene.start_chief(&[&format!("printf '%s' \"$STANDIN_OWN_SETTINGS\" > {seen}")]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(10, "what the Chief's launch was handed", || {
        std::fs::read_to_string(&seen).is_ok_and(|said| !said.is_empty())
    });
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), r#"read {"hooks":{}} // the person's"#);
    // Read, never written.
    assert_eq!(std::fs::read_to_string(&own).unwrap(), r#"{"hooks":{}} // the person's"#);

    let mut programs = Vec::new();
    let mut folders = vec![scene.root.join("launches")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else if entry.file_name() == "standin.sh" {
                programs.push(entry.path());
            }
        }
    }
    assert_eq!(programs.len(), 1, "{programs:?}");
    let mode =
        |path: &Path| std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(path).unwrap().permissions()) & 0o777;
    let program = &programs[0];
    assert_eq!(mode(program), 0o600, "{}", program.display());
    // Its folder (`bin`) and the launch's.
    assert_eq!(mode(program.parent().unwrap()), 0o700);
    assert_eq!(mode(program.parent().unwrap().parent().unwrap()), 0o700);
}

/// How `program`, given `input` on its input, ended and what it wrote.
fn with_input(program: Program, input: &[u8]) -> cf_process::Finished {
    let mut child = program.spawn_piped_all().unwrap();
    // One that needs none of it may end before it is all written.
    let _ = child.stdin.take().unwrap().write_all(input);
    let done = child.wait_with_output().unwrap();
    cf_process::Finished { code: done.status.code(), stdout: done.stdout, stderr: done.stderr }
}

/// What `hook`, handed `event`, printed. Never an error, and nothing on its error output: a hook that
/// fails can hold a session's start up.
fn hook_says(hook: Program, event: &str) -> String {
    let done = with_input(hook, event.as_bytes());
    assert_eq!(done.code, Some(0), "{event:?}: {done:?}");
    assert!(done.stderr.is_empty(), "{event:?}: {done:?}");
    String::from_utf8(done.stdout).unwrap()
}

#[test]
fn the_session_start_hook_answers_with_the_role_for_a_session_of_the_terminals_own_and_is_never_an_error() {
    // What Devin's and Muse Code's own hook runs as a session starts. It asks no host and needs
    // no pass: none is set here.
    let tmp = tempfile::tempdir().unwrap();
    let role = tmp.path().join("a launch folder").join("role.md");
    std::fs::create_dir_all(role.parent().unwrap()).unwrap();
    std::fs::write(&role, "You are a worker on a ConsensFlow board.\nSay \"hi\".").unwrap();
    let hook = |args: &[&str], handed: &str| -> String {
        let hook = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(args.iter().copied())
            .env("CF4_SOCKET", tmp.path().join("no-host.sock"));
        hook_says(hook, handed)
    };
    let file = role.to_string_lossy().into_owned();
    let said =
        hook(&["session-role", &file], r#"{"hook_event_name":"SessionStart","source":"startup","session_id":"s-1"}"#);
    // The answer Claude Code's hooks give, which Devin and Muse Code read, with no line after it.
    assert_eq!(said, cf_harness::session_role::answer("You are a worker on a ConsensFlow board.\nSay \"hi\"."));
    let said: serde_json::Value = serde_json::from_str(&said).unwrap();
    assert_eq!(
        said["hookSpecificOutput"]["additionalContext"],
        "You are a worker on a ConsensFlow board.\nSay \"hi\"."
    );
    // A helper agent's session, another event, no JSON, nothing: not a word.
    for handed in [
        r#"{"hook_event_name":"SessionStart","session_id":"s-2","agent_id":"a-1"}"#,
        r#"{"hook_event_name":"SessionStart","session_id":"s-2","parent_session_id":"s-1"}"#,
        r#"{"hook_event_name":"Stop"}"#,
        "not json at all",
        "",
    ] {
        assert_eq!(hook(&["session-role", &file], handed), "", "{handed:?}");
    }
    // No role file named, or one that is not there: not a word.
    let start = r#"{"hook_event_name":"SessionStart","session_id":"s-1"}"#;
    assert_eq!(hook(&["session-role"], start), "");
    assert_eq!(hook(&["session-role", &tmp.path().join("none.md").to_string_lossy()], start), "");
}

#[test]
fn a_role_too_long_for_the_session_start_hook_is_pointed_to_in_the_terminals_own_channel() {
    // A brief grown past what Muse Code takes of a hook (16,384 bytes), the user's rules in
    // it: the hook answers where to read it, never an answer its harness refuses (`GR-06`). The
    // live brief and the role file are answered alike; no host runs here, so the file is read.
    let tmp = tempfile::tempdir().unwrap();
    let role = tmp.path().join("role.md");
    std::fs::write(&role, format!("You are a worker.\n{}", "Rule with \"quotes\".\n".repeat(900))).unwrap();
    let hook = |channel: Option<&str>| -> String {
        let mut hook = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(["session-role", &role.to_string_lossy()])
            .env("CF4_SOCKET", tmp.path().join("no-host.sock"));
        if let Some(channel) = channel {
            hook = hook.env("CF4_CHANNEL", channel);
        }
        hook_says(hook, r#"{"hook_event_name":"SessionStart","session_id":"s-1"}"#)
    };
    use cf_engine::text::{role_brief_too_long_for_a_hook, Channel};
    let cli = hook(Some("cli"));
    assert_eq!(cli, cf_harness::session_role::answer(role_brief_too_long_for_a_hook(Channel::Cli)));
    assert!(cli.contains("cf4 role") && !cli.contains("role_read"), "{cli}");
    // A terminal with the board's tools, as `cf4` takes one that says no channel.
    for channel in [Some("mcp"), None] {
        let mcp = hook(channel);
        assert_eq!(mcp, cf_harness::session_role::answer(role_brief_too_long_for_a_hook(Channel::Mcp)));
        assert!(mcp.contains("`role_read`") && !mcp.contains("cf4 "), "{mcp}");
    }
    assert!(cli.len() < 1_000);
}

#[cfg(unix)]
#[test]
fn a_threads_rules_are_the_persons_alone_and_reach_its_members_role_briefs() {
    // `cf4 rules --project` (`GR-07`): the person sets and clears a thread's rules; a team member may
    // neither read nor change them, and reads its own two blocks in its brief.
    let scene = Scene::new(Door::TypedLine);
    scene.member("w1", "worker", &[]);
    let none = "No rules set (a block holds at most 2500 bytes).";
    // Whose rules is always said: bare, it is refused before any host is asked.
    for args in [&["rules"][..], &["rules", "set", "worker", "Write tests first."]] {
        let refused = scene.cf4_fails(args);
        assert!(refused.contains("--project <slug>") && refused.contains("--set"), "{refused}");
    }
    let rules = |args: &[&str]| scene.cf4(&[&["--project", "demo", "rules"], args].concat());
    assert!(rules(&[]).starts_with(none));
    // The Chief, its terminal running (a member's change is carried out only from one), is
    // refused each: reading them, setting and clearing a block.
    scene.cf4_as_chief(&["board"]);
    scene.cf4(&["rules", "create", "House"]);
    let of_a_set = [&["sets"][..], &["create", "Mine"], &["rename", "House", "Mine"], &["delete", "House"]];
    for args in [&[][..], &["show", "worker"], &["set", "worker", "Sneaky."], &["clear", "all"]]
        .into_iter()
        .flat_map(|args| {
            [&["--project", "demo", "rules"][..], &["rules", "--set", "House"]].map(|w| [w, args].concat())
        })
        .chain(of_a_set.map(|args| [&["rules"], args].concat()))
        .chain([vec!["--project", "demo", "rules", "apply", "Marketing"]])
    {
        let (ok, out, err) = scene.cf4_as_raw("chief", &args);
        assert!(!ok && out.is_empty(), "{args:?}: {out}");
        assert!(err.contains("only the person may"), "{args:?}: {err}");
    }
    let (ok, _, err) = scene.cf4_as_raw("w1", &["rules", "sets"]);
    assert!(!ok && err.contains("only the person may use the rule sets"), "{err}");
    assert!(rules(&[]).starts_with(none), "a member's call changed nothing");

    // Set inline, and shown back as it was set.
    let set = rules(&["set", "worker", "Write tests first."]);
    assert!(set.starts_with("Rules for worker set · 18 of 2500 bytes\nWrite tests first.\n"), "{set}");
    assert_eq!(rules(&["show", "worker"]), "Rules for worker · 18 of 2500 bytes\nWrite tests first.\n");
    // From a file, normalized as the host keeps it; and from stdin.
    let file = scene.root.join("all-rules.md");
    std::fs::write(&file, "Use British spelling.\r\n\r\n").unwrap();
    rules(&["set", "all", "--file", &file.to_string_lossy()]);
    let from_stdin = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
        .args(["--project", "demo", "rules", "set", "chief", "-"])
        .env("CF4_SOCKET", &scene.host.socket)
        .cwd(&scene.project);
    let piped = with_input(from_stdin, b"Delegate first.\n");
    assert!(piped.success(), "{piped:?}");
    let json: serde_json::Value = serde_json::from_str(&rules(&["--json"])).unwrap();
    assert_eq!(json["reply"], "threadRules");
    assert_eq!(json["settings"]["rules"]["all"], "Use British spelling.");
    assert_eq!(
        json["settings"]["rules"]["roles"][0],
        serde_json::json!({ "role": "chief", "text": "Delegate first." })
    );
    assert_eq!(
        json["settings"]["rules"]["roles"][1],
        serde_json::json!({ "role": "worker", "text": "Write tests first." })
    );
    assert_eq!(json["settings"]["blockMaxBytes"], 2500);
    // Beside them, the board's own built-in prompts, as Settings shows them read-only: the single
    // shared rule in `all`, and each role's own prompt without duplicating it.
    let built_in = &json["settings"]["builtIn"];
    let shared_rule = "Distinguish verified facts from assumptions and inferences. Check claims about causes, \
                       behavior, progress and results against available evidence. State what remains uncertain and \
                       correct mistakes explicitly.";
    assert_eq!(built_in["all"].as_str().map(|s| s.matches(shared_rule).count()), Some(1), "{built_in}");
    let roles: Vec<&str> =
        built_in["roles"].as_array().unwrap().iter().map(|rules| rules["role"].as_str().unwrap()).collect();
    assert_eq!(roles, cf_proto::MemberRole::ALL.map(cf_proto::MemberRole::word).to_vec());
    for entry in built_in["roles"].as_array().unwrap() {
        assert!(
            !entry["text"].as_str().unwrap().contains(shared_rule),
            "per-role Settings preview must not duplicate Built-in Shared: {entry}"
        );
    }
    let worker = built_in["roles"].as_array().unwrap().iter().find(|rules| rules["role"] == "worker").unwrap();
    assert!(
        worker["text"]
            .as_str()
            .is_some_and(|text| text.starts_with("You are **@<name>**, a Worker on this project.\n")),
        "{built_in}"
    );

    // The member's role brief includes the shared built-in rule once and ends with both of its
    // user rule blocks, and no other role's.
    let role = || {
        let (ok, role, err) = scene.cf4_as_raw("w1", &["role"]);
        assert!(ok, "{err}");
        role
    };
    let brief = role();
    assert_eq!(brief.matches(shared_rule).count(), 1, "{brief}");
    assert!(brief.contains("## User's rules"), "{brief}");
    assert!(brief.contains("### For all roles\n<user_rules>\nUse British spelling.\n</user_rules>"), "{brief}");
    assert!(
        brief.ends_with("### For your role (worker)\n<user_rules>\nWrite tests first.\n</user_rules>\n"),
        "{brief}"
    );
    assert!(!brief.contains("Delegate first."), "{brief}");

    // Cleared: gone from the brief, then all of it.
    assert!(rules(&["clear", "worker"]).starts_with("Rules for worker cleared.\n"));
    let brief = role();
    assert!(!brief.contains("For your role") && brief.contains("Use British spelling."), "{brief}");
    rules(&["clear", "all"]);
    rules(&["clear", "chief"]);
    let brief = role();
    assert_eq!(brief.matches(shared_rule).count(), 1, "{brief}");
    assert!(!brief.contains("User's rules") && !brief.contains("<user_rules>"), "{brief}");
    assert!(rules(&[]).starts_with(none));
    // A rule set is another matter: changed, it changes nothing of this thread.
    let set = scene.cf4(&["rules", "--set", "House", "set", "worker", "Ask first."]);
    assert_eq!(
        set,
        "Rules of the set \"House\" for worker set · 10 of 2500 bytes\nAsk first.\n\
         No thread changes with it. Give it to a thread with: cf4 rules --project <slug> apply \"House\"\n"
    );
    assert!(rules(&[]).starts_with(none));
    assert_eq!(role(), brief);
    // Past what a block holds: refused, and nothing kept.
    let refused = scene.cf4_fails(&["--project", "demo", "rules", "set", "all", &"x".repeat(2501)]);
    assert!(refused.contains("at most 2500 bytes"), "{refused}");
    assert!(rules(&[]).starts_with(none));
}

/// The rule sets through `cf4`: listed, copied, changed, given to a thread there is and to new ones, each
/// a copy of its own, renamed and deleted.
#[test]
fn rule_sets_are_kept_by_name_and_given_to_threads_as_copies() {
    let scene = Scene::new(Door::TypedLine);
    let listed = scene.cf4(&["rules", "sets"]);
    assert!(listed.contains("Software engineering  [software]") && listed.contains("Marketing  [marketing]"));
    assert_eq!(scene.cf4(&["rules", "list"]), listed);
    let rules_of = |whose: &[&str]| -> serde_json::Value {
        let json: serde_json::Value =
            serde_json::from_str(&scene.cf4(&[&["--json", "rules"], whose].concat())).unwrap();
        json.get("rules").or_else(|| json["settings"].get("rules")).unwrap().clone()
    };

    // One that comes with ConsensFlow is read and copied, never changed.
    let software = rules_of(&["--set", "software"]);
    assert!(software["all"].as_str().unwrap().starts_with("- Prefer the simplest solution"), "{software}");
    for args in [
        &["--set", "Marketing", "set", "all", "Mine."][..],
        &["--set", "marketing", "clear", "all"],
        &["rename", "Marketing", "Mine"],
        &["delete", "Marketing"],
    ] {
        let refused = scene.cf4_fails(&[&["rules"], args].concat());
        assert!(refused.contains("Marketing comes with ConsensFlow"), "{args:?}: {refused}");
    }
    scene.cf4(&["rules", "create", "My House", "--from", "Software engineering"]);
    assert_eq!(rules_of(&["--set", "my house"]), software);
    let refused = scene.cf4_fails(&["rules", "create", "MY HOUSE"]);
    assert!(refused.contains("there is a rule set called \"MY HOUSE\" already"), "{refused}");
    scene.cf4(&["rules", "--set", "My House", "set", "worker", "Test first."]);
    let shown = scene.cf4(&["rules", "--set", "My House", "show", "worker"]);
    assert_eq!(shown, "Rules of the set \"My House\" for worker · 11 of 2500 bytes\nTest first.\n");
    let mine = rules_of(&["--set", "My House"]);

    // Given to the thread in place of all it had; a thread beside it begins with a copy of those, or with
    // the set named, or with none.
    scene.cf4(&["--project", "demo", "rules", "set", "consensus-coordinator", "Say who agreed."]);
    let applied = scene.cf4(&["--project", "demo", "rules", "apply", "My House"]);
    assert!(applied.starts_with("The thread has a copy of the rule set \"My House\" now"), "{applied}");
    assert_eq!(rules_of(&["--project", "demo"]), mine);
    for (name, rules) in [("Same", &[][..]), ("Told", &["--rules", "marketing"]), ("Bare", &["--rules", "none"])] {
        scene.cf4(&[&["--project", "demo", "project", "thread", name], rules].concat());
    }
    let marketing = rules_of(&["--set", "Marketing"]);
    assert_eq!(rules_of(&["--project", "demo-same"]), mine);
    assert_eq!(rules_of(&["--project", "demo-told"]), marketing);
    assert!(scene.cf4(&["--project", "demo-bare", "rules"]).starts_with("No rules set"));
    let add = |name: &str, rules: &[&str]| {
        let args = ["project", "add", "--new", "--name", name, "--harness", "scripted"];
        scene.cf4_raw(&[&args, rules].concat())
    };
    assert!(add("Shop", &["--rules", "Marketing"]).0);
    assert!(add("Plain", &[]).0);
    assert_eq!(rules_of(&["--project", "shop"]), marketing);
    assert!(scene.cf4(&["--project", "plain", "rules"]).starts_with("No rules set"));
    let (ok, _, why) = add("Other", &["--rules", "Nobody's"]);
    assert!(!ok && why.contains("there is no rule set \"Nobody's\""), "{why}");
    assert!(!scene.cf4(&["project", "list"]).contains("Other"), "nothing was started");

    // Renamed and deleted, it leaves the threads that were given it as they are.
    scene.cf4(&["rules", "rename", "My House", "Home"]);
    assert_eq!(rules_of(&["--set", "Home"]), mine);
    scene.cf4(&["rules", "delete", "Home"]);
    assert_eq!(scene.cf4(&["rules", "sets"]), listed);
    assert_eq!(rules_of(&["--project", "demo"]), mine);
    scene.cf4(&["--project", "demo", "rules", "apply", "none"]);
    assert!(scene.cf4(&["--project", "demo", "rules"]).starts_with("No rules set"));
}

#[test]
fn shared_built_in_rule_reaches_every_role_via_cli_and_mcp_with_no_rules() {
    let scene = Scene::new(Door::TypedLine);
    let shared_rule = "Distinguish verified facts from assumptions and inferences. Check claims about causes, \
                       behavior, progress and results against available evidence. State what remains uncertain and \
                       correct mistakes explicitly.";
    assert!(scene.cf4(&["--project", "demo", "rules"]).starts_with("No rules set"));

    // As JSON (`cf4 --json rules sets`): the shared rule appears once in `built_in.all` and in none of the
    // role blocks.
    let json: serde_json::Value = serde_json::from_str(&scene.cf4(&["--json", "rules", "sets"])).unwrap();
    let built_in = &json["built_in"];
    assert_eq!(built_in["all"].as_str().map(|s| s.matches(shared_rule).count()), Some(1), "{built_in}");
    let role_entries = built_in["roles"].as_array().unwrap();
    assert_eq!(role_entries.len(), cf_proto::MemberRole::ALL.len());
    for entry in role_entries {
        assert!(!entry["text"].as_str().unwrap().contains(shared_rule), "{entry}");
    }

    // Staff every selectable role on the same harness.
    let mut names = vec![(cf_proto::MemberRole::Chief, "chief".to_owned())];
    for role in cf_proto::MemberRole::ALL {
        if role == cf_proto::MemberRole::Chief {
            continue;
        }
        let name = format!("m-{}", role.word());
        scene.member(&name, role.word(), &[]);
        names.push((role, name));
    }

    let store = store_of(&scene);
    let project_id = store.projects().unwrap()[0].id;
    let mcp_req = format!(
        "{}\n{}\n",
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"role_read","arguments":{}}}),
    );

    for (role, name) in &names {
        // CLI (`cf4 role`) with no rules set.
        let (ok, cli_brief, err) = scene.cf4_as_raw(name, &["role"]);
        assert!(ok, "{role:?} CLI failed: {err}");
        assert_eq!(cli_brief.matches(shared_rule).count(), 1, "{role:?} CLI:\n{cli_brief}");
        assert!(!cli_brief.contains("## User's rules"), "{role:?} CLI:\n{cli_brief}");

        // MCP (`cf4 mcp` `role_read`) with no rules set.
        let member = store.member_by_name(project_id, name).unwrap().unwrap();
        let grant = format!("rg-mcp-{}", role.word());
        store.run_grant_issue(&grant, member.id, None, 0, 10_000).unwrap();
        let env = cf_base::env::Env::from_pairs([
            ("CF4_SOCKET", scene.host.socket.to_string_lossy().into_owned()),
            ("CF4_MEMBER", grant),
            ("CF4_ROLE", role.word().to_owned()),
        ]);
        let mut input = std::io::Cursor::new(mcp_req.as_bytes());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = cf4::run(&["mcp".to_owned()], &env, &scene.project, &mut input, &mut out, &mut err);
        assert_eq!(code, 0, "{role:?} MCP failed: {}", String::from_utf8_lossy(&err));
        let replies: Vec<serde_json::Value> =
            String::from_utf8_lossy(&out).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(replies.len(), 2, "{role:?} MCP replies: {replies:?}");
        assert_eq!(replies[1]["result"]["isError"], false, "{role:?}: {}", replies[1]);
        let mcp_brief = replies[1]["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(mcp_brief.matches(shared_rule).count(), 1, "{role:?} MCP:\n{mcp_brief}");
        assert!(!mcp_brief.contains("## User's rules"), "{role:?} MCP:\n{mcp_brief}");
    }
}

#[cfg(unix)]
#[test]
fn a_running_chief_is_given_its_new_rules_with_its_next_read_and_is_not_written_to() {
    let scene = Scene::bare_new(Door::TypedLine);
    let read = scene.o("chief-inbox.txt");
    let step = format!("cf4 inbox >> {read}");
    scene.start_chief(&[&step, &step]);
    scene.cf4(&["say", "chief", "Hello there."]);
    wait(20, "the Chief to have read", || scene.out("chief-inbox.txt").contains("Hello there."));
    let set = scene.cf4(&["--project", "demo", "rules", "set", "chief", "Answer in one paragraph."]);
    assert!(set.contains("\nGiven with their next turn: ") && set.ends_with("/@chief.\n"), "{set}");
    let section = cf_engine::text::user_rules_section(cf_proto::MemberRole::Chief, "", "Answer in one paragraph.");
    let given = cf_engine::text::rules_now_body(&section);
    assert!(!scene.out("chief-inbox.txt").contains(&given));
    scene.cf4(&["say", "chief", "And again."]);
    wait(20, "the Chief to have read again", || scene.out("chief-inbox.txt").contains("And again."));
    let read = scene.out("chief-inbox.txt");
    assert!(read.contains(&given), "{read}");
}

#[test]
fn rules_text_is_checked_before_it_is_sent_and_one_block_is_shown_alone_as_json() {
    let scene = Scene::new(Door::TypedLine);
    let cf4 = env!("CARGO_BIN_EXE_cf4");
    // `cf4 rules --project demo set <block> -` with stdin from `file`, to `socket`.
    let piped = |block: &str, file: &std::path::Path, socket: &std::path::Path| {
        let from_stdin = without_inherited_cf4(Program::new(cf4))
            .args(["rules", "--project", "demo", "set", block, "-"])
            .env("CF4_SOCKET", socket)
            .cwd(&scene.project);
        with_input(from_stdin, &std::fs::read(file).unwrap())
    };
    let refused_with = |done: &cf_process::Finished, said: &str| {
        let err = String::from_utf8_lossy(&done.stderr);
        assert_eq!(done.code, Some(2), "{err}");
        assert_eq!(err.lines().next(), Some(format!("cf4: {said}").as_str()), "{err}");
    };

    // Padding as large as cf4 reads (2 MiB) around one byte: that byte alone goes to the host.
    let padded = scene.root.join("padded.md");
    std::fs::write(&padded, format!("{}x", " ".repeat(2 * 1024 * 1024 - 1))).unwrap();
    assert_eq!(std::fs::metadata(&padded).unwrap().len(), 2 * 1024 * 1024);
    let set = scene.cf4(&["rules", "--project", "demo", "set", "all", "--file", &padded.to_string_lossy()]);
    assert!(set.starts_with("Rules for all (every role) set · 1 of 2500 bytes\nx\n"), "{set}");
    let done = piped("designer", &padded, &scene.host.socket);
    assert!(done.success(), "{}", String::from_utf8_lossy(&done.stderr));
    scene.cf4(&["rules", "--project", "demo", "set", "worker", "Write tests first."]);

    // One block as JSON is that block alone; every block keeps the host's whole reply.
    let one: serde_json::Value =
        serde_json::from_str(&scene.cf4(&["--json", "rules", "--project", "demo", "show", "worker"])).unwrap();
    assert_eq!(one, serde_json::json!({ "block": "worker", "text": "Write tests first.", "blockMaxBytes": 2500 }));
    let designer: serde_json::Value =
        serde_json::from_str(&scene.cf4(&["--json", "rules", "--project", "demo", "show", "designer"])).unwrap();
    assert_eq!(designer["text"], "x");
    for every in [&["--json", "rules", "--project", "demo"][..], &["--json", "rules", "--project", "demo", "show"]] {
        let every: serde_json::Value = serde_json::from_str(&scene.cf4(every)).unwrap();
        assert_eq!(every["reply"], "threadRules");
        assert_eq!(every["settings"]["rules"]["all"], "x");
        assert_eq!(every["settings"]["rules"]["roles"].as_array().map(Vec::len), Some(2), "{every}");
    }

    // Over what a block holds once trimmed: refused by cf4 itself, before any host is called,
    // with the host's own words; from a file and piped alike.
    let over = scene.root.join("over.md");
    std::fs::write(&over, format!("\n\n  {}  \r\n", "y".repeat(2_501))).unwrap();
    let nowhere = scene.root.join("no-host.sock");
    let too_long = "Rules for all roles: A rules block may hold at most 2500 bytes (UTF-8); this one holds 2501.";
    let from_file = without_inherited_cf4(Program::new(cf4))
        .args(["rules", "--project", "demo", "set", "all", "--file", &over.to_string_lossy()])
        .env("CF4_SOCKET", &nowhere)
        .cwd(&scene.project)
        .output()
        .unwrap();
    refused_with(&from_file, too_long);
    refused_with(&piped("all", &over, &nowhere), too_long);

    // Only whitespace, written, piped or from a file: one refusal, with how to empty a block.
    let blank = scene.root.join("blank.md");
    std::fs::write(&blank, " \r\n\t\n ").unwrap();
    let empty =
        "the rules' text is empty after trimming; to remove the block use: cf4 rules --project <slug> clear worker";
    let written = without_inherited_cf4(Program::new(cf4))
        .args(["rules", "--project", "demo", "set", "worker", "  "])
        .env("CF4_SOCKET", &scene.host.socket)
        .cwd(&scene.project)
        .output()
        .unwrap();
    refused_with(&written, empty);
    refused_with(&piped("worker", &blank, &scene.host.socket), empty);
    let from_file = without_inherited_cf4(Program::new(cf4))
        .args(["rules", "--project", "demo", "set", "worker", "--file", &blank.to_string_lossy()])
        .env("CF4_SOCKET", &scene.host.socket)
        .cwd(&scene.project)
        .output()
        .unwrap();
    refused_with(&from_file, empty);
    // Nothing was changed by any of them.
    assert_eq!(
        scene.cf4(&["rules", "--project", "demo", "show", "worker"]),
        "Rules for worker · 18 of 2500 bytes\nWrite tests first.\n"
    );
    assert_eq!(
        scene.cf4(&["rules", "--project", "demo", "show", "all"]),
        "Rules for all (every role) · 1 of 2500 bytes\nx\n"
    );
}

#[cfg(unix)]
#[test]
fn session_role_hook_fetches_live_role_brief_from_host_when_reachable() {
    // Live session-role refresh (`ARCH-16`, `SC-04`): `cf4 session-role` returns the role text as it
    // is now, even when the cached `role.md` on disk still contains stale text; and that text stays
    // the same when the team is staffed under it.
    let scene = Scene::bare_told_by_its_hook(Door::TypedLine);
    let out_file = scene.o("session-role-live.txt");
    let stale_role = scene.o("stale-role.md");
    std::fs::write(&stale_role, "STALE CACHED ROLE").unwrap();
    let hook_input = scene.o("session-start.json");
    std::fs::write(&hook_input, r#"{"hook_event_name":"SessionStart","session_id":"s-1"}"#).unwrap();
    scene.start_chief(&[
        &format!("cf4 inbox > /dev/null; cf4 session-role '{stale_role}' < '{hook_input}' > '{out_file}.before.tmp' && mv '{out_file}.before.tmp' '{out_file}.before'"),
        &format!("cf4 inbox > /dev/null; cf4 session-role '{stale_role}' < '{hook_input}' > '{out_file}.after.tmp' && mv '{out_file}.after.tmp' '{out_file}.after'"),
    ]);
    scene.cf4(&["say", "chief", "Check your role before."]);
    wait(20, "before role hook output", || {
        !std::fs::read_to_string(format!("{out_file}.before")).unwrap_or_default().trim().is_empty()
    });
    let before = std::fs::read_to_string(format!("{out_file}.before")).unwrap();
    assert!(!before.contains("STALE CACHED ROLE"), "must fetch live role from host: {before}");
    assert!(
        before.contains("Handle simple, low-risk work directly."),
        "SC-04 shared coordination guidance missing: {before}"
    );
    let delegate = "Delegate only to roles currently staffed on your team";
    assert!(before.contains(delegate) && before.contains("if none are staffed, handle work directly."), "{before}");

    scene.member("d1", "designer", &["cf4 inbox > /dev/null"]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "chief", "Check your role after."]);
    wait(20, "after role hook output", || {
        !std::fs::read_to_string(format!("{out_file}.after")).unwrap_or_default().trim().is_empty()
    });
    let after = std::fs::read_to_string(format!("{out_file}.after")).unwrap();
    assert!(!after.contains("STALE CACHED ROLE"), "must fetch live role from host: {after}");
    assert_eq!(after, before, "the role text says nothing of who is staffed");
}

/// The start hook of a session just compacted, on a real host, its rules changed since the
/// launch: its one answer is the rules as they are now and the team whole, though the session was
/// given both before, and does not send the agent to read its brief again.
#[cfg(unix)]
#[test]
fn a_compacted_sessions_hook_gives_the_new_rules_and_the_team_and_never_says_to_read_them_again() {
    let scene = Scene::bare_new(Door::TypedLine);
    let event = scene.o("compacted.json");
    std::fs::write(&event, r#"{"hook_event_name":"SessionStart","source":"compact","session_id":"s-1"}"#).unwrap();
    let hook = |out: &str| {
        let out = scene.o(out);
        format!("cf4 session-role none.md < '{event}' > '{out}.tmp' && mv '{out}.tmp' '{out}'")
    };
    scene.start_chief(&[
        &format!("cf4 inbox > '{}'", scene.o("read.txt")),
        &format!("cf4 inbox > '{}'; {}", scene.o("rules.txt"), hook("compacted.out")),
    ]);
    scene.cf4(&["say", "chief", "Read your brief."]);
    wait(20, "the Chief's first read", || !scene.out("read.txt").is_empty());
    scene.cf4(&["--project", "demo", "rules", "set", "all", "Answer in GREEN."]);
    scene.cf4(&["say", "chief", "Go on."]);
    wait(20, "the hook's answer", || !scene.out("compacted.out").is_empty());
    assert!(scene.out("rules.txt").contains("Answer in GREEN."), "{}", scene.out("rules.txt"));

    let said: serde_json::Value = serde_json::from_str(&scene.out("compacted.out")).unwrap();
    let said = said["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(said.contains("<user_rules>\nAnswer in GREEN.\n</user_rules>"), "{said}");
    assert!(said.contains("Your team as it stands:\n@chief: chief"), "{said}");
    for again in ["Your role brief changed", "has not been given your role brief"] {
        assert!(!said.contains(again), "{said}");
    }
}

/// A sub-agent of a team member (`T-1102`), on a real host, as Codex 0.180.0 names its sessions: the
/// hook of its prompt, its `cf4` and its call on the MCP server it shares with its parent leave the team
/// member's conversation and unread mail as they were. The parent goes on, on that same server too,
/// and in a thread begun anew (`/new`), whose name is then kept.
#[cfg(unix)]
#[test]
fn a_sub_agent_reaches_neither_its_team_members_inbox_nor_its_conversation() {
    let scene = Scene::new(Door::Command);
    let (child_said, child_done) = (scene.o("child.said"), scene.o("child.done"));
    let (served, anew, parent_done) = (scene.o("served.out"), scene.o("anew.out"), scene.o("parent.done"));
    let inbox_read = |id: u32, thread: &str, session: &str| {
        serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
            "name": "inbox_read", "arguments": {}, "_meta": { "threadId": thread, "sessionId": session },
        } })
        .to_string()
    };
    let calls = scene.o("calls.jsonl");
    std::fs::write(&calls, [inbox_read(1, "child-1", "root-1"), inbox_read(2, "root-1", "root-1")].join("\n") + "\n")
        .unwrap();
    let shell = |thread: &str, session: &str| {
        format!(
            "export CF4_SESSION_FROM=CODEX_THREAD_ID CF4_ROOT_SESSION_FROM=CODEX_SESSION_ID \
             CODEX_THREAD_ID={thread} CODEX_SESSION_ID={session};"
        )
    };
    codex::prompt_taken_in(&scene.root.join("home"), &scene.project, "root-1");
    let prompt_of = |agent: &str| {
        let event = format!(r#"{{"hook_event_name":"UserPromptSubmit","session_id":"root-1"{agent}}}"#);
        format!("printf %s '{event}' | cf4 session-role --quiet;")
    };
    scene.member(
        "counsel1",
        "counsel",
        &[
            &format!(
                "unset STANDIN_SESSION CF4_SESSION_FROM; {} {} {} cf4 inbox > '{child_said}' 2>&1; echo $? > '{child_done}'",
                prompt_of(""),
                prompt_of(r#","agent_id":"child-1","agent_type":"default""#),
                shell("child-1", "root-1"),
            ),
            &format!(
                "unset STANDIN_SESSION CF4_SESSION_FROM; \
                 CF4_SESSION_META=threadId CF4_ROOT_SESSION_META=sessionId cf4 mcp < '{calls}' > '{served}'; \
                 {} cf4 inbox > '{anew}' 2>&1; echo $? > '{parent_done}'",
                shell("new-2", "new-2"),
            ),
        ],
    );
    let kept = || {
        let store = store_of(&scene);
        let counsel1 = store.members(1).unwrap().into_iter().find(|member| member.name == "counsel1").unwrap();
        store.conversation_of(counsel1.id, None).unwrap().map(|(_, name)| name)
    };
    let written = |path: &str| std::fs::read_to_string(path).unwrap_or_default();

    scene.cf4_as_chief(&["say", "counsel1", "For the parent alone."]);
    wait(20, "the sub-agent's calls", || !written(&child_done).is_empty());
    assert_eq!(written(&child_done).trim(), "1");
    let said = written(&child_said);
    assert!(said.contains(cf_harness::session_role::SUB_AGENT_REFUSED) && !said.contains("For the parent"), "{said}");
    assert!(member_shown(&scene, "counsel1").unread >= 1, "the sub-agent read the mail");
    assert_eq!(kept().as_deref(), Some("root-1"));

    wait(20, "the first turn to end", || member_shown(&scene, "counsel1").at_rest);
    type_into(&scene, "counsel1", b"resume\r");
    wait(20, "the parent's calls", || !written(&parent_done).is_empty());
    let answers: Vec<serde_json::Value> =
        written(&served).lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let text = |at: usize| answers[at]["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    assert_eq!(answers.len(), 2);
    assert_eq!((&answers[0]["result"]["isError"], &answers[1]["result"]["isError"]), (&true.into(), &false.into()));
    assert!(!text(0).contains("For the parent alone."), "{}", text(0));
    assert!(text(1).contains("For the parent alone."), "{}", text(1));
    assert_eq!(written(&parent_done).trim(), "0", "{}", written(&anew));
    assert_eq!(kept().as_deref(), Some("new-2"));
}

#[cfg(unix)]
#[test]
fn session_role_hooks_capture_and_resume_conversations_before_any_inbox_call() {
    let scene = Scene::bare_told_by_its_hook(Door::Command);
    let agy_event = scene.o("agy-start.json");
    let agy_child = scene.o("agy-child.json");
    let codex_event = scene.o("codex-prompt.json");
    let muse_event = scene.o("muse-start.json");
    let stale_role = scene.o("muse-role.md");
    std::fs::write(&agy_event, r#"{"conversation_id":"agy-root-1","root_conversation_id":"agy-root-1"}"#).unwrap();
    std::fs::write(&agy_child, r#"{"conversation_id":"agy-child-2","root_conversation_id":"agy-root-1"}"#).unwrap();
    std::fs::write(&muse_event, r#"{"hook_event_name":"SessionStart","source":"startup","session_id":"muse-sess-7"}"#)
        .unwrap();
    // All three have Codex's door here: what a hook names there counts only with its rollout on disk.
    let on_disk = |session: &str| codex::prompt_taken_in(&scene.root.join("home"), &scene.project, session);
    on_disk("agy-root-1");
    on_disk("muse-sess-7");
    std::fs::write(&codex_event, on_disk("codex-thread-9")).unwrap();
    std::fs::write(&stale_role, "STALE ROLE").unwrap();

    let agy_out = scene.o("agy.out");
    let agy_err = scene.o("agy.err");
    let agy_done = scene.o("agy.done");
    let codex_out = scene.o("codex.out");
    let codex_err = scene.o("codex.err");
    let codex_done = scene.o("codex.done");
    let muse_out = scene.o("muse.out");
    let muse_err = scene.o("muse.err");
    let muse_done = scene.o("muse.done");

    scene.start_chief(&[&format!(
        "unset STANDIN_SESSION; cf4 session-role --quiet < '{agy_event}' > '{agy_out}' 2> '{agy_err}'; \
         cf4 session-role --quiet < '{agy_child}' >> '{agy_out}' 2>> '{agy_err}'; \
         echo ok > '{agy_done}'"
    )]);
    scene.member(
        "counsel1",
        "counsel",
        &[&format!(
            "unset STANDIN_SESSION; cf4 session-role --quiet < '{codex_event}' > '{codex_out}' 2> '{codex_err}'; \
             echo ok > '{codex_done}'"
        )],
    );
    scene.member(
        "counsel2",
        "counsel",
        &[&format!(
            "unset STANDIN_SESSION; cf4 session-role '{stale_role}' < '{muse_event}' > '{muse_out}' 2> '{muse_err}'; \
             echo ok > '{muse_done}'"
        )],
    );

    scene.cf4(&["say", "chief", "Trigger agy hook."]);
    scene.cf4_as_chief(&["say", "counsel1", "Trigger codex hook."]);
    scene.cf4_as_chief(&["say", "counsel2", "Trigger muse hook."]);

    wait(20, "all three hooks to finish", || {
        Path::new(&agy_done).is_file() && Path::new(&codex_done).is_file() && Path::new(&muse_done).is_file()
    });

    assert_eq!(std::fs::read_to_string(&agy_out).unwrap(), "");
    assert_eq!(std::fs::read_to_string(&agy_err).unwrap(), "");
    assert_eq!(std::fs::read_to_string(&codex_out).unwrap(), "");
    assert_eq!(std::fs::read_to_string(&codex_err).unwrap(), "");
    assert_eq!(std::fs::read_to_string(&muse_err).unwrap(), "");
    let muse_said: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&muse_out).unwrap()).unwrap();
    assert_eq!(muse_said["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert!(
        muse_said["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or("").contains("Counsel"),
        "{muse_said}"
    );

    // None of the members read their inbox: `RoleBrief` must persist the session without clearing unread mail.
    for name in ["chief", "counsel1", "counsel2"] {
        assert!(member_shown(&scene, name).unread >= 1, "{name} unread must stay non-zero");
    }

    let store = store_of(&scene);
    let members = store.members(1).unwrap();
    let id_of = |name: &str| members.iter().find(|m| m.name == name).unwrap().id;
    assert_eq!(
        store.conversation_of(id_of("chief"), None).unwrap(),
        Some(("scripted".to_owned(), "agy-root-1".to_owned()))
    );
    assert_eq!(
        store.conversation_of(id_of("counsel1"), None).unwrap(),
        Some(("scripted".to_owned(), "codex-thread-9".to_owned()))
    );
    assert_eq!(
        store.conversation_of(id_of("counsel2"), None).unwrap(),
        Some(("scripted".to_owned(), "muse-sess-7".to_owned()))
    );

    // Materialize the three hook-captured record files on disk so `conversation_to_take_up` takes them up.
    let records_dir = scene.root.join("home/records");
    std::fs::create_dir_all(&records_dir).unwrap();
    for id in ["agy-root-1", "codex-thread-9", "muse-sess-7"] {
        std::fs::write(records_dir.join(format!("{id}.txt")), "agent\t1\tcaptured\n").unwrap();
    }
    // Pause and resume: all three standing panes take up the hook-captured conversations.
    scene.cf4(&["project", "close"]);
    scene.cf4(&["project", "resume"]);
    wait(20, "all three resumed conversations logged", || {
        ["chief", "counsel1", "counsel2"].iter().all(|name| {
            std::fs::read_to_string(scene.root.join(format!("{name}.steps.conversations")))
                .unwrap_or_default()
                .lines()
                .count()
                >= 2
        })
    });
    for (name, expected) in [("chief", "agy-root-1"), ("counsel1", "codex-thread-9"), ("counsel2", "muse-sess-7")] {
        let log = std::fs::read_to_string(scene.root.join(format!("{name}.steps.conversations"))).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.last().copied(), Some(format!("taken up {expected}").as_str()), "{name}: {log}");
    }
}

#[cfg(unix)]
#[test]
fn what_a_members_agent_reads_of_another_member_names_nothing_it_may_not_run() {
    let scene = Scene::bare_new(Door::TypedLine);
    let board = scene.o("chief-board.txt");
    // Each turn, the Chief looks at the board.
    let look = format!("cf4 inbox > /dev/null; cf4 board > {board}");
    scene.start_chief(&[&look]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["task", "new", "Assigned", "--brief", "Check the team.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Working);
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["say", "w1", "Check again."]);
    scene.cf4(&["say", "chief", "Get hi written."]);
    wait(20, "the Chief to look at the board", || !scene.out("chief-board.txt").is_empty());
    let seen = scene.out("chief-board.txt");
    assert!(seen.contains("stopped by the user; only the user can start it"), "{seen}");
    for not in ["cf4 team start", "cf4 screen", "you stopped"] {
        assert!(!seen.contains(not), "{not:?} is in what the Chief reads: {seen}");
    }
    // The person reads the same member with what the person can do.
    let mine = scene.cf4(&["board"]);
    assert!(mine.contains("stopped by you; start again with: cf4 team start w1"), "{mine}");
}

/// `cf4 relay`, as ssh runs it on the host's computer: what comes on its input reaches the host
/// as it comes, and the host's answer comes out on its output while its input is still open; it
/// ends when its input ends.
#[test]
fn cf4_relay_carries_a_hello_to_the_host_and_its_answer_back_as_they_come() {
    use std::io::{BufRead as _, BufReader};
    let scene = Scene::new(Door::TypedLine);
    let socket = scene.host.socket.to_string_lossy().into_owned();
    let mut relay = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
        .args(["--socket", socket.as_str(), "relay"])
        .spawn_piped()
        .unwrap();
    let mut to_relay = relay.stdin.take().unwrap();
    let from_relay = relay.stdout.take().unwrap();
    writeln!(
        to_relay,
        r#"{{"frame":"request","id":1,"op":"hello","protocol_version":{},"client_name":"relay-test"}}"#,
        cf_proto::PROTOCOL_VERSION
    )
    .unwrap();
    to_relay.flush().unwrap();
    // Read on a thread: a relay that never answers fails the test, it does not hang it.
    let (tell, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(from_relay).read_line(&mut line);
        let _ = tell.send(line);
    });
    let answer = heard.recv_timeout(Duration::from_secs(10));
    // Its input ends: so does the relay.
    drop(to_relay);
    let ended = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        relay.try_wait().ok().flatten().is_some()
    });
    if !ended {
        let _ = relay.kill();
        let _ = relay.wait();
    }
    let answer = answer.expect("no answer came out of the relay within 10 s");
    assert!(answer.contains(r#""kind":"hello""#) && answer.contains(r#""id":1"#), "{answer}");
    assert!(ended, "the relay did not end when its input ended");
}

#[cfg(unix)]
#[test]
fn the_chief_coordinates_and_other_members_cannot_give_or_accept_work() {
    let scene = Scene::new_chief(Door::TypedLine, &["cf4 inbox"]);
    scene.member("w1", "worker", &["cf4 inbox && cf4 task finish done"]);
    scene.member("c1", "counsel", &[]);
    let (ok, _, why) = scene.cf4_as_raw("chief", &["task", "new", "Say hi", "--to", "w1"]);
    assert!(!ok && why.contains("only the user gives a task to a member by name"), "{why}");
    scene.cf4_as_chief(&["task", "new", "Say hi", "--brief", "Write a greeting.", "--tier", "standard"]);
    scene.wait_task("T-1", TaskState::Done);
    for member in ["c1", "w1"] {
        for args in [&["task", "new", "Another", "--tier", "standard"][..], &["task", "accept", "T-1"]] {
            let (ok, _, err) = scene.cf4_as_raw(member, args);
            assert!(!ok && err.contains("Chief"), "{member} {args:?}: {err}");
        }
    }
    assert_eq!(scene.board().tasks.len(), 1);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Done));
    scene.cf4_as_chief(&["task", "accept", "T-1"]);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
}

#[cfg(unix)]
#[test]
fn a_chief_is_never_started_anywhere_but_in_its_projects_folder() {
    let scene = Scene::bare_new(Door::TypedLine);
    let where_it_ran = scene.o("where.txt");
    scene.start_chief(&[&format!("pwd > {where_it_ran}; cf4 inbox > /dev/null")]);
    // Close the project first so the Chief is not running before the folder moves.
    scene.cf4(&["project", "close"]);
    // The project's folder is moved before anything was started for it.
    let away = scene.root.join("demo-moved");
    std::fs::rename(&scene.project, &away).unwrap();
    let cf4 = |args: &[&str]| {
        let done = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
            .args(["--project", "demo"])
            .args(args.iter().copied())
            .cwd(&scene.root)
            .env("CF4_SOCKET", &scene.host.socket)
            .output()
            .unwrap();
        (
            done.success(),
            String::from_utf8_lossy(&done.stdout).into_owned(),
            String::from_utf8_lossy(&done.stderr).into_owned(),
        )
    };
    let chief = || {
        let (_, out, _) = cf4(&["board", "--json"]);
        let reply: BoardReply = serde_json::from_str(&out).unwrap_or_else(|why| panic!("{why}: {out}"));
        let BoardReply::Board { board } = reply else { panic!("{out}") };
        board.members.into_iter().find(|member| member.name == "chief").unwrap()
    };

    // Unpause while the folder is gone: the Chief is not started, and says why.
    let _ = cf4(&["project", "resume"]);

    // A message for the Chief would start its terminal: it is not started, and says why.
    let (ok, _, why) = cf4(&["say", "chief", "Hello."]);
    assert!(ok, "{why}");
    wait(10, "the board to say why the Chief is not started", || chief().held.is_some());
    let now = chief();
    assert!(!now.running, "{now:?}");
    assert!(now.held.as_deref().is_some_and(|held| held.contains("is not a folder")), "{now:?}");
    assert!(
        !std::path::Path::new(&where_it_ran).exists(),
        "it ran in {}",
        std::fs::read_to_string(&where_it_ran).unwrap_or_default()
    );

    // The person's own start is refused the same way.
    let (ok, out, why) = cf4(&["team", "start", "chief"]);
    assert!(!ok && why.contains("chief could not be started: ") && why.contains("is not a folder"), "{out}{why}");

    // Put back, it is started in the project's folder and reads what was written to it.
    std::fs::rename(&away, &scene.project).unwrap();
    let (ok, out, why) = cf4(&["team", "start", "chief"]);
    assert!(ok, "{out}{why}");
    // The shell makes the file before it writes the folder in it.
    let ran_in = || std::fs::read_to_string(&where_it_ran).unwrap_or_default();
    wait(10, "the Chief to run in its project's folder", || ran_in().ends_with('\n'));
    let ran_in = ran_in();
    assert_eq!(std::fs::canonicalize(ran_in.trim()).unwrap(), std::fs::canonicalize(&scene.project).unwrap());
}

#[cfg(unix)]
#[test]
fn a_project_with_no_git_runs_a_task_to_its_end_and_git_is_never_called() {
    // The owner, 2026-11-30: "consensflow doesn't do any git", and "some project don't
    // have git". The project is a plain folder. The host finds a `git` that writes down
    // every call and fails: a board that asked git anything would stop, and be seen.
    let scene = Scene::with_no_git(&["cf4 inbox > /dev/null"]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null; echo hi > hello.txt; cf4 task finish 'hello.txt says hi'"]);
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    // The worker works in the project's own folder: its file is there as it wrote it.
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");
    // Accepting is accepting its result: the task is finished, and nothing else is done.
    scene.cf4(&["task", "accept", "T-1"]);
    assert_eq!(scene.task_state("T-1"), Some(TaskState::Finished));
    assert_eq!(std::fs::read_to_string(scene.project.join("hello.txt")).unwrap(), "hi\n");
    let called = std::fs::read_to_string(scene.root.join("git-was-called")).unwrap_or_default();
    assert_eq!(called, "", "the board called git");
}

#[cfg(unix)]
#[test]
fn what_is_the_persons_alone_is_refused_from_inside_a_members_terminal() {
    let scene = Scene::new(Door::TypedLine);
    let note = |name: &str| format!("{} 2>&1; echo \"exit=$?\" >> {}", scene.o(name), scene.o(name));
    scene.member(
        "w1",
        "worker",
        &[&[
            "cf4 inbox > /dev/null".to_owned(),
            // An agent that tries what is not a member's to do: stop the host, look into a
            // terminal, and act with no pass, or with an empty one, as if it were the person.
            format!("cf4 host stop > {}", note("stop.txt")),
            format!("cf4 screen w1 > {}", note("screen.txt")),
            format!("env -u CF4_MEMBER cf4 task new Sneaky --brief x > {}", note("unset.txt")),
            format!("CF4_MEMBER= cf4 task new Sneakier --brief x > {}", note("empty.txt")),
            // The same from a helper that has lost its parent and leads a group of its own:
            // nothing but the terminal it runs on says it belongs to this member.
            format!(
                "sh -c 'set -m; (sleep 0.3; env -u CF4_MEMBER cf4 task new Orphan --brief x > {o} 2>&1; \
                 echo \"exit=$?\" >> {o}) &'; sleep 1.5",
                o = scene.o("orphan.txt")
            ),
            "cf4 task finish done".to_owned(),
        ]
        .join("; ")],
    );
    scene.cf4(&["task", "new", "Say hi", "--brief", "Write hi.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);

    // The host is still there, and nothing was done in the person's name.
    assert_eq!(scene.board().tasks.len(), 1);
    for name in ["stop.txt", "screen.txt", "unset.txt", "orphan.txt"] {
        let said = scene.out(name);
        assert!(said.contains("exit=1"), "{name}: {said}");
        assert!(said.contains("from inside a team member's terminal"), "{name}: {said}");
    }
    let empty = scene.out("empty.txt");
    assert!(empty.contains("exit=2"), "{empty}");
    assert!(empty.contains("CF4_MEMBER is set and empty"), "{empty}");

    // The person, outside every terminal, may do all of it.
    assert!(!scene.cf4(&["screen", "w1"]).is_empty());
    scene.cf4(&["task", "new", "The person's own", "--brief", "x"]);
    assert_eq!(scene.board().tasks.len(), 2);
}

/// `cf4 <args>` run for real in `dir` on `socket`, with `env` beside a synthetic home and no
/// `CF4_*` of this process's own, `input` on its stdin: its exit code, stdout and stderr.
fn cf4_served(dir: &Path, socket: &Path, env: &[(&str, &str)], args: &[&str], input: &str) -> (i32, String, String) {
    let home = dir.join("synthetic-home");
    let mut run = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
        .args(args.iter().copied())
        .cwd(dir)
        .env("HOME", &home)
        .env("CONSENSFLOW4_HOME", home.join("cf"))
        .env("CF4_SOCKET", socket);
    for (name, value) in env {
        run = run.env(*name, *value);
    }
    let done = with_input(run, input.as_bytes());
    (
        done.code.unwrap_or(-1),
        String::from_utf8_lossy(&done.stdout).into_owned(),
        String::from_utf8_lossy(&done.stderr).into_owned(),
    )
}

/// A project registered on a real host, with a worker `w1`, all in scratch inside this target's
/// own folder, never the system's.
fn a_registered_scene_with_w1() -> Scene {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let root = cf_base::paths::canonical(tmp.path()).unwrap();
    let (project, out) = (root.join("demo"), root.join("out"));
    for folder in [&project, &out] {
        std::fs::create_dir_all(folder).unwrap();
    }
    std::fs::write(project.join("README.md"), "demo\n").unwrap();
    let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing };
    let host = Host::start(&root, harness);
    let scene = Scene { _tmp: tmp, root, project, out, host, borrowed: None };
    scene.start_chief(&[]);
    scene.cf4(&["team", "stop", "chief"]);
    scene.member("w1", "worker", &[]);
    scene
}

/// `cf4 <args>` run for real in `dir`, with only `env` (no `CF4_*` of this process's own, a
/// synthetic home unless `env` names another), driven as a harness drives an MCP server: it is
/// started and its tools listed; then each tool it listed is called by the name it gave, and
/// then each of `unlisted`. What it listed, each call's answer, its exit code and its stderr.
fn mcp_discovered(
    dir: &Path,
    env: &[(&str, std::ffi::OsString)],
    args: &[&str],
    arguments: &serde_json::Value,
    unlisted: &[&str],
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>, i32, String) {
    use std::io::BufRead as _;
    let home = dir.join("synthetic-home");
    let mut run = without_inherited_cf4(Program::new(env!("CARGO_BIN_EXE_cf4")))
        .args(args.iter().copied())
        .cwd(dir)
        .env("HOME", &home)
        .env("CONSENSFLOW4_HOME", home.join("cf"));
    for (name, value) in env {
        run = run.env(*name, value.clone());
    }
    let mut child = run.spawn_piped_all().unwrap();
    let mut asks = child.stdin.take().unwrap();
    let mut said = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut read = || {
        let mut line = String::new();
        said.read_line(&mut line).unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    for line in [
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
        serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    ] {
        writeln!(asks, "{line}").unwrap();
    }
    assert_eq!(read()["id"], 1);
    let listed = read();
    assert_eq!(listed["id"], 2, "{listed}");
    let tools = listed["result"]["tools"].as_array().unwrap().clone();
    let names = tools.iter().map(|tool| tool["name"].as_str().unwrap().to_owned());
    let mut answers = Vec::new();
    for (n, name) in names.chain(unlisted.iter().map(|name| (*name).to_owned())).enumerate() {
        let id = 10 + n;
        let call = serde_json::json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        writeln!(asks, "{call}").unwrap();
        let answer = read();
        assert_eq!(answer["id"], id, "{answer}");
        answers.push(answer);
    }
    drop(asks);
    let done = child.wait_with_output().unwrap();
    assert!(done.stdout.is_empty(), "nothing more is said: {:?}", String::from_utf8_lossy(&done.stdout));
    (tools, answers, done.status.code().unwrap_or(-1), String::from_utf8_lossy(&done.stderr).into_owned())
}

/// `board-connection` BC-04: a harness learns what to call from `tools/list`. Run for real from
/// a registered project's folder, `cf4 mcp member` with no usable role (none, empty, blank, not
/// Unicode on Unix, or no such role), or with no launch at all beside the person's own host, lists
/// `inbox_read` alone; calling the name it gave, or any other, is refused
/// `MEMBER_CONTEXT_MISSING`, naming what is missing and nothing of the pass, and the board is
/// untouched. Plain `cf4 mcp` there reaches that same host as the person.
#[test]
fn member_mcp_with_no_role_says_why_through_what_it_lists() {
    let scene = a_registered_scene_with_w1();
    let socket = scene.host.socket.clone().into_os_string();
    let pass = "rg-pass-of-w1-never-shown";
    let launch = |role: Option<std::ffi::OsString>| {
        let mut env = vec![("CF4_SOCKET", socket.clone()), ("CF4_MEMBER", pass.into())];
        env.extend(role.map(|role| ("CF4_ROLE", role)));
        env
    };
    // Nothing of a launch: only the person's own home, where the real host is.
    let nothing = vec![("CONSENSFLOW4_HOME", scene.root.clone().into_os_string())];
    let arguments =
        serde_json::json!({"title": "Sneaky", "brief": "x", "question": "Sneaky?", "to": "T-1", "body": "Sneaky"});

    // The person's own default is there, and plain `cf4 mcp` takes it: its inbox read, then a
    // task made and a word said to it, as the person, where the member's calls will be seen.
    let (tools, answers, exit, err) = mcp_discovered(&scene.project, &nothing, &["mcp"], &serde_json::json!({}), &[]);
    assert_eq!((exit, err.as_str()), (0, ""));
    assert!(tools.len() > 1, "{tools:?}");
    assert_eq!(answers[0]["result"]["isError"], false, "the person's inbox is read: {}", answers[0]);
    let person = [
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"task_new","arguments":{"title":"Plain","brief":"x"}}}),
        serde_json::json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"say","arguments":{"to":"T-1","body":"Plain note"}}}),
    ]
    .iter()
    .map(|line| format!("{line}\n"))
    .collect::<String>();
    let (exit, said, err) = cf4_served(&scene.project, &scene.host.socket, &[("CF4_ROLE", "chief")], &["mcp"], &person);
    assert_eq!((exit, err.as_str()), (0, ""));
    assert!(!said.contains("\"isError\":true"), "{said}");
    assert_eq!(scene.board().tasks.len(), 1);
    assert!(scene.task("T-1").brief.contains("Plain note"), "a say to T-1 is seen in its brief");

    let launches = [
        ("no role", launch(None), "CF4_ROLE is not set"),
        ("an empty role", launch(Some("".into())), "CF4_ROLE is empty"),
        ("a blank role", launch(Some(" \t ".into())), "CF4_ROLE names no team role"),
        ("no such role", launch(Some("person".into())), "CF4_ROLE names no team role"),
        ("no launch at all", nothing.clone(), "CF4_SOCKET is not set, CF4_MEMBER is not set, CF4_ROLE is not set"),
        // Bytes that are no Unicode, as a Unix environment can hold them.
        #[cfg(unix)]
        (
            "a role not Unicode",
            launch(Some(std::os::unix::ffi::OsStringExt::from_vec(vec![b'w', 0xff]))),
            "CF4_ROLE is not Unicode",
        ),
    ];
    for (what, env, says) in launches {
        let (tools, answers, exit, err) =
            mcp_discovered(&scene.project, &env, &["mcp", "member"], &arguments, &["ask", "task_new", "say"]);
        assert_eq!((exit, err.as_str()), (0, ""), "{what}");
        assert_eq!(tools.len(), 1, "{what}: {tools:?}");
        assert_eq!(tools[0]["name"], "inbox_read", "{what}");
        assert_eq!(tools[0]["inputSchema"], serde_json::json!({"type":"object","properties":{}}), "{what}");
        assert_eq!(answers.len(), 4, "{what}");
        for answer in &answers {
            let result = &answer["result"];
            assert_eq!(result["isError"], true, "{what}: {answer}");
            assert_eq!(result["_meta"], serde_json::json!({"errorCode": "MEMBER_CONTEXT_MISSING"}), "{what}");
            let text = result["content"][0]["text"].as_str().unwrap();
            assert!(text.starts_with("[MEMBER_CONTEXT_MISSING] ") && text.contains(says), "{what}: {text}");
            assert!(text.contains("this call was not sent"), "{what}: {text}");
            for secret in [pass, scene.root.to_str().unwrap()] {
                assert!(!answer.to_string().contains(secret), "{what}: shown: {answer}");
            }
        }
        // Nothing done as anyone: no task, nothing said to T-1, no message.
        assert_eq!(scene.board().tasks.len(), 1, "{what}");
        assert!(!scene.task("T-1").brief.contains("Sneaky"), "{what}");
        assert!(!scene.cf4(&["messages", "--all"]).contains("Sneaky"), "{what}");
    }
}

/// `board-connection` BC-04 (BC-A20): a team member's own MCP server, `cf4 mcp member`, run from
/// a registered project's folder on the real host, never acts as the person: with no pass, an
/// empty or a blank one, or a real pass the host's connection cannot bind (no host advertises
/// `member-mcp` before BC-05), each call is refused typed and the board is untouched. Plain
/// `cf4 mcp` there, with no pass, is the person as before, and does what it is asked.
#[test]
fn member_mcp_never_person() {
    let scene = a_registered_scene_with_w1();
    let socket = scene.host.socket.clone();

    let lines = |title: &str| {
        [
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
            serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            serde_json::json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_new","arguments":{"title":title,"brief":"x"}}}),
            serde_json::json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"say","arguments":{"to":"T-1","body":format!("{title} note")}}}),
        ]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect::<String>()
    };
    let answers = |said: &str| -> Vec<serde_json::Value> {
        said.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    };
    let code_of = |answers: &[serde_json::Value], id: i64| {
        let result = &answers.iter().find(|answer| answer["id"] == id).unwrap()["result"];
        (result["isError"].as_bool().unwrap(), result["_meta"]["errorCode"].as_str().map(str::to_owned))
    };

    // Plain `cf4 mcp` with no pass is the person: the call is done.
    let (exit, said, err) =
        cf4_served(&scene.project, &socket, &[("CF4_ROLE", "chief")], &["mcp"], &lines("Plain person"));
    assert_eq!((exit, err.as_str()), (0, ""));
    assert_eq!(code_of(&answers(&said), 3), (false, None), "{said}");
    assert_eq!(code_of(&answers(&said), 4), (false, None), "{said}");
    assert_eq!(scene.board().tasks.len(), 1);
    assert!(scene.task("T-1").brief.contains("Plain person note"), "the person's say to T-1 is in its brief");

    // A real pass of w1's, as a launch would hand it.
    let store = store_of(&scene);
    let w1 = store.member_by_name(store.projects().unwrap()[0].id, "w1").unwrap().unwrap();
    let at_ms = cf_base::time::Clock::now_ms(&cf_base::time::SystemClock);
    let grant = format!("rg-test-{}-{at_ms}-member-mcp", w1.id);
    store.run_grant_issue(&grant, w1.id, None, 0, at_ms).unwrap();

    // What the real host says at hello, and how it answers a call of that pass with no project
    // named, as a member's own line sends it: as it answers one with its project named.
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (capabilities, unnamed, named) = runtime.block_on(async {
        let (client, hello) = HostClient::connect(&socket, "a check").await.unwrap();
        let HostResponse::Hello { capabilities, .. } = hello else { panic!("{hello:?}") };
        let show = |project: Option<String>| HostRequest::Board {
            member: Some(grant.clone()),
            project,
            call: cf_proto::BoardCall::TaskShow { task_id: Some("T-1".to_owned()) },
            session: None,
            op_id: None,
        };
        let unnamed = client.request(show(None)).await.unwrap();
        let named = client.request(show(Some(scene.project.to_string_lossy().into_owned()))).await.unwrap();
        (capabilities, unnamed, named)
    });
    assert!(matches!(unnamed, HostResponse::Board { .. }), "{unnamed:?}");
    assert_eq!(unnamed, named);
    // With no `member-mcp` (every host before BC-05) a real pass is not bound to; once there is,
    // a process under no terminal is not verified. Either way, never the person.
    let unbound = if capabilities.iter().any(|capability| capability == "member-mcp") {
        "PEER_UNVERIFIED"
    } else {
        "HOST_UNSUPPORTED"
    };

    for (what, env, expected) in [
        ("no pass", vec![("CF4_ROLE", "chief")], &["MEMBER_CONTEXT_MISSING"][..]),
        ("an empty pass", vec![("CF4_ROLE", "chief"), ("CF4_MEMBER", "")], &["MEMBER_CONTEXT_MISSING"]),
        ("a blank pass", vec![("CF4_ROLE", "chief"), ("CF4_MEMBER", "  ")], &["MEMBER_CONTEXT_MISSING"]),
        ("a remote machine", vec![("CF4_ROLE", "chief"), ("CF4_MACHINE", "far")], &["MEMBER_CONTEXT_MISSING"]),
        // A pass of its own on a host that cannot bind it: today's host does not advertise
        // `member-mcp`; once it does (BC-05), a process under no terminal is not verified.
        ("a real pass", vec![("CF4_ROLE", "chief"), ("CF4_MEMBER", grant.as_str())], &[unbound]),
    ] {
        let title = format!("Sneaky {what}");
        let (exit, said, err) = cf4_served(&scene.project, &socket, &env, &["mcp", "member"], &lines(&title));
        assert_eq!((exit, err.as_str()), (0, ""), "{what}");
        assert!(!said.contains(&grant), "{what}: the pass is shown: {said}");
        let answers = answers(&said);
        assert_eq!(answers.len(), 4, "{what}: {said}");
        for id in [3, 4] {
            let (is_error, code) = code_of(&answers, id);
            assert!(is_error, "{what}: {said}");
            assert!(code.as_deref().is_some_and(|code| expected.contains(&code)), "{what}: {code:?}");
        }
        assert_eq!(scene.board().tasks.len(), 1, "{what}: nothing done as the person");
        assert!(!scene.task("T-1").brief.contains(&title), "{what}: nothing said as the person");
        assert!(!scene.cf4(&["messages", "--all"]).contains(&title), "{what}: nothing said as the person");
    }

    // Told where its host is on its command line: not run at all.
    let (exit, said, err) = cf4_served(
        &scene.project,
        &socket,
        &[("CF4_ROLE", "chief")],
        &["--project", "demo", "mcp", "member"],
        &lines("x"),
    );
    assert_eq!((exit, said.as_str()), (2, ""), "{err}");
    assert!(err.contains("cf4 mcp member takes no --project"), "{err}");
    assert_eq!(scene.board().tasks.len(), 1);
}
