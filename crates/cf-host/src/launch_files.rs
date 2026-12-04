//! What a launch reads of the person's and writes of its own: the person's own settings that a
//! harness carries along ([`cf_harness::Harness::own_settings`]), and the launch's folder and
//! files, which are its owner's alone, as a copy of those settings may be among them.

use std::io::Read as _;
use std::path::Path;

/// The most of the person's settings file read: past it, the launch carries none of it.
pub(crate) const OWN_SETTINGS_MOST: u64 = 1 << 20;

/// The person's own settings as read at a launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OwnRead {
    /// No file is named, or none is there.
    None,
    Read(String),
    /// It is there and could not be read whole as text.
    Unread,
}

impl OwnRead {
    pub(crate) fn of(file: Option<&Path>) -> Self {
        let Some(file) = file else {
            return Self::None;
        };
        let opened = match std::fs::File::open(file) {
            Ok(opened) => opened,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::None,
            Err(_) => return Self::Unread,
        };
        let mut bytes = Vec::new();
        match opened.take(OWN_SETTINGS_MOST + 1).read_to_end(&mut bytes) {
            Ok(read) if read as u64 <= OWN_SETTINGS_MOST => {}
            _ => return Self::Unread,
        }
        String::from_utf8(bytes).map_or(Self::Unread, Self::Read)
    }

    pub(crate) fn as_own(&self) -> cf_harness::OwnSettings<'_> {
        match self {
            Self::None => cf_harness::OwnSettings::None,
            Self::Read(text) => cf_harness::OwnSettings::Read(text),
            Self::Unread => cf_harness::OwnSettings::Unread,
        }
    }
}

/// A launch's folder, made afresh, and a folder of it for a file, each its owner's alone.
pub(crate) fn make_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    // A folder that was there already keeps its mode: the launch's is made private all the same.
    #[cfg(unix)]
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// A launch's file, its owner's alone.
pub(crate) fn write_file(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        make_folder(folder)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    // A file that was there already keeps its mode: it is made private all the same.
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    std::io::Write::write_all(&mut file, contents.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_persons_settings_are_read_whole_as_text_or_not_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.json");
        assert_eq!(OwnRead::of(None), OwnRead::None);
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::None);
        std::fs::write(&file, r#"{"hooks":{}}"#).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Read(r#"{"hooks":{}}"#.to_owned()));
        assert_eq!(OwnRead::of(Some(&file)).as_own(), cf_harness::OwnSettings::Read(r#"{"hooks":{}}"#));
        // Not text, past what is read, or a folder: none of it is carried.
        std::fs::write(&file, [0x7b, 0xff, 0x7d]).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Unread);
        std::fs::write(&file, " ".repeat(OWN_SETTINGS_MOST as usize + 1)).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Unread);
        assert_eq!(OwnRead::of(Some(tmp.path())), OwnRead::Unread);
        assert_eq!(OwnRead::Unread.as_own(), cf_harness::OwnSettings::Unread);
    }

    #[test]
    fn every_roles_text_fits_what_a_session_start_hook_may_print() {
        // Muse Code refuses a hook's output past 16,384 bytes, and a launch whose role would not
        // fit gives it with the first inbox instead: none does. Every role, with every role
        // held on the team (the longest the Chief's list of them makes it).
        use cf_proto::MemberRole::*;
        let all =
            [Chief, Lead, Worker, Frontend, Architect, Researcher, Advisor, Reviewer, Tester, Integrator, Designer];
        let mut longest = 0;
        for role in all {
            for own_hands in [true, false] {
                let brief = cf_engine::text::role_brief(role, own_hands, &all);
                let said = cf_harness::session_role::answer(&brief).len();
                assert!(said <= cf_harness::session_role::ANSWER_MOST, "{role:?} {own_hands}: {said}");
                longest = longest.max(said);
            }
        }
        eprintln!("the longest role's answer: {longest} bytes");
    }

    #[cfg(unix)]
    #[test]
    fn a_launchs_folders_and_files_are_its_owners_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let launch = tmp.path().join("launches/demo/w1");
        make_folder(&launch).unwrap();
        let file = launch.join("role/.agents/rules/consensflow-role.md");
        write_file(&file, "You are a worker.").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "You are a worker.");
        assert_eq!(mode(&file), 0o600);
        for folder in [&launch, &launch.join("role"), &launch.join("role/.agents/rules")] {
            assert_eq!(mode(folder), 0o700, "{}", folder.display());
        }
        // Written again over one that was open to others: its owner's alone.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_file(&file, "You are a lead.").unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "You are a lead.");
    }
}
