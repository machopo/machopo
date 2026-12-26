//! A release of a fork of ours: which file of it a target links, downloaded
//! and checked.

use std::path::Path;
use std::process::Command;

use sha2::{Digest, Sha256};

/// What `<fork>.txt` says.
pub struct Release {
    fork: String,
    tag: String,
    /// Each file's SHA-256, in hex, and its name.
    files: Vec<(String, String)>,
}

impl Release {
    pub fn parse(fork: &str, list: &str) -> Result<Self, String> {
        let (mut tag, mut files) = (None, Vec::new());
        for line in list.lines().filter(|line| !line.starts_with('#')) {
            match line.split_whitespace().collect::<Vec<_>>()[..] {
                [] => {}
                ["tag", name] => tag = Some(name.to_owned()),
                [hash, name] if hash.len() == 64 => files.push((hash.to_owned(), name.to_owned())),
                _ => return Err(format!("{fork}.txt: what is `{line}`?")),
            }
        }
        let tag = tag.ok_or_else(|| format!("{fork}.txt names no tag"))?;
        Ok(Self {
            fork: fork.to_owned(),
            tag,
            files,
        })
    }

    pub fn fork(&self) -> &str {
        &self.fork
    }

    /// Where the fork's releases are.
    pub fn url(&self) -> String {
        format!("https://github.com/machopo/{}/releases/download", self.fork)
    }

    /// The build `target` links: for a fuzzer the one with the checks and the
    /// coverage in it (`-fuzz`), where there is one.
    pub fn build(&self, target: &str, fuzzing: bool) -> String {
        let checked = format!("{target}-fuzz");
        let is_there = |(_, name): &(_, String)| *name == self.file_name(&checked);
        if fuzzing && self.files.iter().any(is_there) {
            checked
        } else {
            target.to_owned()
        }
    }

    /// The archive of `target` (or what `build` says for it), whose hash is
    /// the one in `<fork>.txt`: `cache`'s, or else downloaded from
    /// `releases` and kept there.
    pub fn archive(&self, target: &str, releases: &str, cache: &Path) -> Result<Vec<u8>, String> {
        let wanted = self.file_name(target);
        let Some((hash, name)) = self.files.iter().find(|(_, name)| *name == wanted) else {
            return Err(format!(
                "there is none built for {target}. Build one with machopo/build.py of \
                 github.com/machopo/{} and set {}_DIR to the folder it leaves",
                self.fork,
                self.fork.to_uppercase()
            ));
        };
        let folder = cache.join(&self.tag);
        let kept = folder.join(name);
        // What is kept but isn't the file (cut short, or changed) is
        // downloaded again.
        if let Ok(archive) = std::fs::read(&kept)
            && sha256(&archive) == *hash
        {
            return Ok(archive);
        }
        std::fs::create_dir_all(&folder)
            .map_err(|error| format!("{}: {error}", folder.display()))?;
        // Under a name of its own, as other builds may be at the same.
        let partial = folder.join(format!("{name}.{}", std::process::id()));
        let archive = download(&format!("{releases}/{}/{name}", self.tag), &partial, hash);
        if archive.is_ok() {
            // Not kept, it is only downloaded again.
            let _ = std::fs::rename(&partial, &kept);
        }
        let _ = std::fs::remove_file(&partial);
        archive
    }

    fn file_name(&self, build: &str) -> String {
        format!("{}-{build}.tar.gz", self.fork)
    }
}

fn download(url: &str, to: &Path, hash: &str) -> Result<Vec<u8>, String> {
    let status = Command::new("curl")
        .args([
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--proto-redir",
            "=https",
        ])
        .args(["--retry", "3", "--connect-timeout", "30", "--output"])
        .arg(to)
        .arg(url)
        .status()
        .map_err(|error| format!("curl, to download {url}: {error}"))?;
    if !status.success() {
        return Err(format!("curl couldn't download {url} ({status})"));
    }
    let archive = std::fs::read(to).map_err(|error| format!("{}: {error}", to.display()))?;
    let found = sha256(&archive);
    if found != hash {
        return Err(format!(
            "{url} isn't the file that was listed: its SHA-256 is {found}, not {hash}"
        ));
    }
    Ok(archive)
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Unpacks `archive` to `folder`, in place of what was there.
pub fn unpack(archive: &[u8], folder: &Path) -> Result<(), String> {
    if folder.exists() {
        std::fs::remove_dir_all(folder)
            .map_err(|error| format!("{}: {error}", folder.display()))?;
    }
    tar::Archive::new(flate2::read::GzDecoder::new(archive))
        .unpack(folder)
        .map_err(|error| format!("{}: {error}", folder.display()))
}

/// The system's libraries that the build in `folder` links (`link.txt`).
pub fn system_libraries(folder: &Path) -> Result<Vec<String>, String> {
    let list = folder.join("link.txt");
    let list =
        std::fs::read_to_string(&list).map_err(|error| format!("{}: {error}", list.display()))?;
    Ok(list.split_whitespace().map(str::to_owned).collect())
}
