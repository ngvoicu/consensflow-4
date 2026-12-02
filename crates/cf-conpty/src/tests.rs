use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use super::*;

/// A package of the shape Microsoft's is, with stand-in bytes for the two files.
fn a_package() -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (inside, bytes) in [
        ("Microsoft.Windows.Console.ConPTY.nuspec", &b"<package/>"[..]),
        ("runtimes/win-x64/native/conpty.dll", b"the dll"),
        ("build/native/runtimes/x64/OpenConsole.exe", b"the host"),
        ("runtimes/win-arm64/native/conpty.dll", b"another dll"),
    ] {
        zip.start_file(inside, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// A cache and a folder for the files, in a temporary folder.
struct Scene {
    cache: PathBuf,
    into: PathBuf,
    dir: tempfile::TempDir,
}

impl Scene {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self { cache: dir.path().join("cache"), into: dir.path().join("out").join("bin"), dir }
    }

    /// `prepare` with `seed` and a fetch that writes `served` (and counts its calls).
    fn prepare(
        &self,
        package: &Package<'_>,
        seed: Option<&Path>,
        served: &[u8],
        fetched: &mut u32,
    ) -> (Result<(), Error>, String) {
        let mut fetch = |_: &str, to: &Path| -> Result<(), String> {
            *fetched += 1;
            fs::write(to, served).map_err(|e| e.to_string())
        };
        let mut sources = Sources { seed, fetch: &mut fetch };
        let mut out = Vec::new();
        let result = prepare(package, &self.cache, &self.into, &mut sources, &mut out);
        (result, String::from_utf8(out).unwrap())
    }
}

#[test]
fn the_pin_is_consensflow_3s_the_package_microsoft_published() {
    assert_eq!(PINNED.version, "1.25.260930003");
    assert_eq!(PINNED.sha256, "02b07b349af66d801159bdf9e440d4a1ce78bb951f37fc8609731665afdae7ee");
    assert_eq!(
        PINNED.url(),
        "https://api.nuget.org/v3-flatcontainer/microsoft.windows.console.conpty/1.25.260930003/microsoft.windows.console.conpty.1.25.260930003.nupkg"
    );
    assert!(LICENCE.1.contains("Copyright (c) Microsoft Corporation") && LICENCE.1.contains("MIT License"));
}

#[test]
fn the_pinned_package_gives_the_two_files_and_the_licence() {
    let scene = Scene::new();
    let bytes = a_package();
    let pin = sha256(&bytes);
    let package = Package { version: "9.9.9", sha256: &pin };
    let mut fetched = 0;
    let (result, said) = scene.prepare(&package, None, &bytes, &mut fetched);
    result.unwrap();
    assert_eq!(fetched, 1, "{said}");
    assert_eq!(fs::read(scene.into.join("conpty.dll")).unwrap(), b"the dll");
    assert_eq!(fs::read(scene.into.join("OpenConsole.exe")).unwrap(), b"the host");
    assert!(fs::read_to_string(scene.into.join("OpenConsole-LICENSE.txt")).unwrap().contains("MIT License"));
    // Kept: the next use takes nothing again, and leaves the files as they are.
    let (result, said) = scene.prepare(&package, None, b"never", &mut fetched);
    result.unwrap();
    assert_eq!(fetched, 1);
    assert!(said.contains("(as it was)"), "{said}");
}

#[test]
fn a_package_cut_short_or_changed_in_the_cache_is_taken_again_and_never_used() {
    let bytes = a_package();
    let pin = sha256(&bytes);
    let package = Package { version: "9.9.9", sha256: &pin };
    for spoiled in [bytes[..bytes.len() / 2].to_vec(), {
        let mut changed = bytes.clone();
        let at = changed.len() / 3;
        changed[at] ^= 0xff;
        changed
    }] {
        let scene = Scene::new();
        fs::create_dir_all(&scene.cache).unwrap();
        fs::write(scene.cache.join(package.archive()), &spoiled).unwrap();
        let mut fetched = 0;
        let (result, said) = scene.prepare(&package, None, &bytes, &mut fetched);
        result.unwrap();
        assert_eq!(fetched, 1, "the spoiled one is taken again: {said}");
        assert_eq!(fs::read(scene.cache.join(package.archive())).unwrap(), bytes);
        assert_eq!(fs::read(scene.into.join("conpty.dll")).unwrap(), b"the dll");
    }
}

#[test]
fn a_package_taken_that_is_not_the_pinned_one_is_refused_and_nothing_is_written() {
    let bytes = a_package();
    let pin = sha256(&bytes);
    let package = Package { version: "9.9.9", sha256: &pin };
    let mut changed = bytes.clone();
    let at = changed.len() / 3;
    changed[at] ^= 0xff;
    for served in [bytes[..bytes.len() - 10].to_vec(), changed] {
        let scene = Scene::new();
        let mut fetched = 0;
        let (result, _) = scene.prepare(&package, None, &served, &mut fetched);
        assert!(matches!(result, Err(Error::NotThePackage { .. })), "{result:?}");
        // Not kept, and nothing unpacked.
        assert!(!scene.cache.join(package.archive()).exists());
        assert!(!scene.into.exists());
    }
}

#[test]
fn a_seed_is_used_only_when_it_is_the_pinned_package() {
    let bytes = a_package();
    let pin = sha256(&bytes);
    let package = Package { version: "9.9.9", sha256: &pin };
    // The right one: copied, and nothing fetched.
    let scene = Scene::new();
    let seed = scene.dir.path().join("seed.nupkg");
    fs::write(&seed, &bytes).unwrap();
    let mut fetched = 0;
    let (result, said) = scene.prepare(&package, Some(&seed), b"never", &mut fetched);
    result.unwrap();
    assert_eq!(fetched, 0, "{said}");
    assert_eq!(fs::read(scene.into.join("OpenConsole.exe")).unwrap(), b"the host");
    // A wrong one: passed over, and the package fetched.
    let scene = Scene::new();
    let seed = scene.dir.path().join("seed.nupkg");
    fs::write(&seed, &bytes[..100]).unwrap();
    let mut fetched = 0;
    let (result, said) = scene.prepare(&package, Some(&seed), &bytes, &mut fetched);
    result.unwrap();
    assert_eq!(fetched, 1, "{said}");
}

#[test]
fn a_pinned_package_without_one_of_the_files_leaves_nothing() {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("runtimes/win-x64/native/conpty.dll", SimpleFileOptions::default()).unwrap();
    zip.write_all(b"the dll").unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let pin = sha256(&bytes);
    let package = Package { version: "9.9.9", sha256: &pin };
    let scene = Scene::new();
    let mut fetched = 0;
    let (result, _) = scene.prepare(&package, None, &bytes, &mut fetched);
    assert!(
        matches!(result, Err(Error::NotInThePackage { inside: "build/native/runtimes/x64/OpenConsole.exe", .. })),
        "{result:?}"
    );
    assert!(!scene.into.exists());
}
