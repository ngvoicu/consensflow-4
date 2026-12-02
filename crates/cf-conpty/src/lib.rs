//! Microsoft's console host for ConsensFlow's terminals on Windows: `conpty.dll` and
//! `OpenConsole.exe`, built from the Windows Terminal repository (microsoft/terminal, MIT) and
//! published by Microsoft on NuGet as `Microsoft.Windows.Console.ConPTY`.
//!
//! Windows' own console host answers a program's question for the terminal's description
//! (DA1) itself and drops the terminal's answer to the status question Claude Code, Muse Code
//! and `agy` ask, so those report nothing through it (`proofs/CF4-W4/status-reply.md`).
//! Microsoft's current one passes both through. portable-pty loads a `conpty.dll` found
//! beside the program that opens the terminals, so the two files go beside `cf-host.exe`, with
//! Microsoft's licence. This is how ConsensFlow 3 ships them (its `cargo xtask conpty`), as VS
//! Code and WezTerm do; the pin is ConsensFlow 3's.
//!
//! The package is pinned by version and SHA-256, and checked before anything in it is used,
//! each time it is used. One in the cache that is not the pinned package (cut short, changed)
//! is removed and taken again; one just taken that is not is refused.

use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use zip::result::ZipError;
use zip::ZipArchive;

/// A version of the package, and its SHA-256 as nuget.org serves it (the `.nupkg`, signed by
/// Microsoft).
#[derive(Debug, Clone, Copy)]
pub struct Package<'a> {
    pub version: &'a str,
    pub sha256: &'a str,
}

/// The package ConsensFlow ships: ConsensFlow 3's pin.
pub const PINNED: Package<'static> =
    Package { version: "1.25.260930003", sha256: "02b07b349af66d801159bdf9e440d4a1ce78bb951f37fc8609731665afdae7ee" };

/// What is taken of it, for x64 Windows: where the package keeps each, and its name beside the
/// host.
pub const FILES: [(&str, &str); 2] = [
    ("runtimes/win-x64/native/conpty.dll", "conpty.dll"),
    ("build/native/runtimes/x64/OpenConsole.exe", "OpenConsole.exe"),
];

/// Microsoft's licence, written beside the two files.
pub const LICENCE: (&str, &str) = ("OpenConsole-LICENSE.txt", include_str!("../OpenConsole-LICENSE.txt"));

impl Package<'_> {
    pub fn name(&self) -> String {
        format!("microsoft.windows.console.conpty.{}", self.version)
    }

    /// The package's file.
    pub fn archive(&self) -> String {
        format!("{}.nupkg", self.name())
    }

    /// Where nuget.org serves it.
    pub fn url(&self) -> String {
        format!(
            "https://api.nuget.org/v3-flatcontainer/microsoft.windows.console.conpty/{}/{}",
            self.version,
            self.archive()
        )
    }
}

/// What went wrong, in words a person acts on.
#[derive(Debug)]
pub enum Error {
    Files {
        doing: &'static str,
        path: PathBuf,
        cause: io::Error,
    },
    /// The package taken is not the pinned one.
    NotThePackage {
        archive: PathBuf,
        actual: String,
        pinned: String,
    },
    /// The pinned package lacks a file it is expected to hold.
    NotInThePackage {
        archive: PathBuf,
        inside: &'static str,
    },
    Unzip {
        archive: PathBuf,
        cause: String,
    },
    /// Taking it from nuget.org failed.
    Fetch(String),
    Said(io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Files { doing, path, cause } => write!(f, "could not {doing} {}: {cause}", path.display()),
            Self::NotThePackage { archive, actual, pinned } => write!(
                f,
                "{} is not the pinned package: its SHA-256 is {actual}, and the pin is {pinned}. Nothing in it was used",
                archive.display()
            ),
            Self::NotInThePackage { archive, inside } => write!(f, "{} holds no {inside}", archive.display()),
            Self::Unzip { archive, cause } => write!(f, "{} could not be read as a zip: {cause}", archive.display()),
            Self::Fetch(why) => write!(f, "the package could not be taken from nuget.org: {why}"),
            Self::Said(cause) => write!(f, "could not say what was done: {cause}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(cause: io::Error) -> Self {
        Self::Said(cause)
    }
}

fn files<'a>(doing: &'static str, path: &'a Path) -> impl FnOnce(io::Error) -> Error + 'a {
    move |cause| Error::Files { doing, path: path.to_path_buf(), cause }
}

/// Where the package may come from when the cache lacks it: a copy already on this machine
/// (`seed`, used only when it is the pinned package), and otherwise nuget.org, through `fetch`
/// (the package's URL and the file to write it to).
pub struct Sources<'a> {
    pub seed: Option<&'a Path>,
    pub fetch: &'a mut dyn FnMut(&str, &Path) -> Result<(), String>,
}

/// Puts the console host's two files and Microsoft's licence into `into`, the package taken
/// and checked first when it is not in `cache`, and says each on `out`.
pub fn prepare(
    package: &Package<'_>,
    cache: &Path,
    into: &Path,
    sources: &mut Sources<'_>,
    out: &mut dyn Write,
) -> Result<(), Error> {
    fs::create_dir_all(cache).map_err(files("make", cache))?;
    let archive = cache.join(package.archive());
    let bytes = match kept(package, &archive)? {
        Some(bytes) => bytes,
        None => taken(package, &archive, sources, out)?,
    };
    // Checked again where it is used: what is unpacked is the pinned package and nothing else.
    let actual = sha256(&bytes);
    if actual != package.sha256 {
        return Err(Error::NotThePackage { archive, actual, pinned: package.sha256.to_owned() });
    }
    // All read before any is written: a package without one of them leaves nothing.
    let unzipped = unzip(&archive, &bytes)?;
    fs::create_dir_all(into).map_err(files("make", into))?;
    let licence = (LICENCE.0, LICENCE.1.as_bytes().to_vec());
    for (named, contents) in unzipped.into_iter().chain([licence]) {
        let path = into.join(named);
        // A file that holds these bytes already is left as it is: Windows does not write one
        // that is in use, and a host left running holds `conpty.dll` loaded.
        if fs::read(&path).is_ok_and(|held| held == contents) {
            writeln!(out, "conpty: {} (as it was)", path.display())?;
            continue;
        }
        fs::write(&path, contents).map_err(files("write", &path))?;
        writeln!(out, "conpty: {}", path.display())?;
    }
    Ok(())
}

/// The package in the cache, when it is there and is the pinned one. One that is not is
/// removed, to be taken again.
fn kept(package: &Package<'_>, archive: &Path) -> Result<Option<Vec<u8>>, Error> {
    let bytes = match fs::read(archive) {
        Ok(bytes) => bytes,
        Err(cause) if cause.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(cause) => return Err(files("read", archive)(cause)),
    };
    if sha256(&bytes) == package.sha256 {
        return Ok(Some(bytes));
    }
    fs::remove_file(archive).map_err(files("remove", archive))?;
    Ok(None)
}

/// Takes the package into the cache: the seed when it is the pinned package, otherwise from
/// nuget.org. One taken that is not the pinned package is removed and refused.
fn taken(
    package: &Package<'_>,
    archive: &Path,
    sources: &mut Sources<'_>,
    out: &mut dyn Write,
) -> Result<Vec<u8>, Error> {
    if let Some(seed) = sources.seed {
        match fs::read(seed) {
            Ok(bytes) if sha256(&bytes) == package.sha256 => {
                fs::write(archive, &bytes).map_err(files("write", archive))?;
                writeln!(out, "conpty: {} from {}, its SHA-256 the pin's", package.archive(), seed.display())?;
                return Ok(bytes);
            }
            Ok(_) => writeln!(out, "conpty: {} is not the pinned package, and is passed over", seed.display())?,
            Err(_) => {}
        }
    }
    let url = package.url();
    writeln!(out, "conpty: fetching {url}")?;
    // A fetch cut short is a file that fails the check below, and is taken again next time.
    let fetched = (sources.fetch)(&url, archive).map_err(Error::Fetch);
    let bytes = fetched.and_then(|()| fs::read(archive).map_err(files("read", archive)));
    let bytes = match bytes {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = fs::remove_file(archive);
            return Err(error);
        }
    };
    let actual = sha256(&bytes);
    if actual != package.sha256 {
        fs::remove_file(archive).map_err(files("remove", archive))?;
        return Err(Error::NotThePackage { archive: archive.to_path_buf(), actual, pinned: package.sha256.to_owned() });
    }
    Ok(bytes)
}

/// The SHA-256 of `bytes` in lower-case hex, as nuget.org shows one.
pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The files taken from the package `bytes`, each with its name beside the host.
fn unzip(archive: &Path, bytes: &[u8]) -> Result<Vec<(&'static str, Vec<u8>)>, Error> {
    let unreadable = |cause: String| Error::Unzip { archive: archive.to_path_buf(), cause };
    let mut zip = ZipArchive::new(Cursor::new(bytes)).map_err(|cause| unreadable(told(&cause)))?;
    FILES
        .iter()
        .map(|&(inside, named)| {
            let mut entry = zip.by_name(inside).map_err(|cause| match cause {
                ZipError::FileNotFound => Error::NotInThePackage { archive: archive.to_path_buf(), inside },
                other => unreadable(told(&other)),
            })?;
            let mut contents = Vec::new();
            entry.read_to_end(&mut contents).map_err(|cause| unreadable(format!("{inside}: {cause}")))?;
            Ok((named, contents))
        })
        .collect()
}

fn told(error: &ZipError) -> String {
    match error {
        ZipError::Io(cause) => cause.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests;
