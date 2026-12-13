//! Signing keys: one per machine, and a per-repository list of keys a person has accepted.
use crate::core::{Repo, Res};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

pub struct Identity {
    key: SigningKey,
    pub public: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// What gets signed. The parent ties an entry to its place in the board's history.
pub fn message(parent: &str, event: &str) -> Vec<u8> {
    format!("crew-board-v1\n{parent}\n{event}").into_bytes()
}

pub fn verify(public: &str, message: &[u8], signature: &str) -> bool {
    let (Some(k), Some(s)) = (unhex::<32>(public), unhex::<64>(signature)) else { return false };
    VerifyingKey::from_bytes(&k).is_ok_and(|k| k.verify_strict(message, &Signature::from_bytes(&s)).is_ok())
}

fn home() -> Res<PathBuf> {
    if let Some(dir) = std::env::var_os("CREW_HOME") {
        return Ok(dir.into());
    }
    let base = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).ok_or("cannot find your home folder")?;
    Ok(PathBuf::from(base).join(".config").join("crew"))
}

impl Identity {
    pub fn from_seed(seed: [u8; 32]) -> Identity {
        let key = SigningKey::from_bytes(&seed);
        let public = hex(key.verifying_key().as_bytes());
        Identity { key, public }
    }

    /// This machine's key, created on first use and readable only by its owner.
    pub fn load() -> Res<Identity> {
        let dir = home()?;
        let path = dir.join("key");
        if !path.exists() {
            fs::create_dir_all(&dir).map_err(|e| format!("cannot use the key folder {}: {e}", dir.display()))?;
            let mut seed = [0u8; 32];
            getrandom::fill(&mut seed).map_err(|e| format!("no random numbers: {e}"))?;
            // write fully to a private file, then link it into place so two sessions agree on one key
            let tmp = dir.join(format!("key.{}", std::process::id()));
            let mut open = fs::OpenOptions::new();
            open.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
            open.open(&tmp).and_then(|mut f| f.write_all(hex(&seed).as_bytes())).map_err(|e| e.to_string())?;
            let linked = fs::hard_link(&tmp, &path);
            let _ = fs::remove_file(&tmp);
            if let Err(e) = linked {
                if !path.exists() {
                    return Err(format!("cannot save the key: {e}"));
                }
            }
        }
        let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let seed = unhex::<32>(text.trim()).ok_or_else(|| format!("{} is damaged", path.display()))?;
        Ok(Identity::from_seed(seed))
    }

    pub fn sign(&self, message: &[u8]) -> String {
        hex(&self.key.sign(message).to_bytes())
    }
}

/// Kept inside .git, so nothing committed to the repository can add a key.
fn file(repo: &Repo) -> Res<PathBuf> {
    Ok(repo.root.join(repo.g(&["rev-parse", "--git-common-dir"])?.trim()).join("crew-trusted"))
}

/// Keys a person accepted locally: public key to label.
pub fn trusted(repo: &Repo) -> Res<HashMap<String, String>> {
    Ok(fs::read_to_string(file(repo)?).unwrap_or_default().lines()
        .filter_map(|l| l.split_once(' ')).map(|(k, label)| (k.to_string(), label.to_string())).collect())
}

pub fn check(label: &str, key: &str) -> Res<()> {
    if unhex::<32>(key).is_none() {
        return Err("that is not a crew public key (64 hex characters)".into());
    }
    if label.is_empty() || label.len() > 30 || !label.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) {
        return Err("use a short name: letters, digits, _ . -".into());
    }
    Ok(())
}

/// Ask a person before accepting a key.
pub fn confirm(key: &str, question: &str, yes: bool) -> Res<()> {
    if unhex::<32>(key).is_none() {
        return Err("that is not a crew public key (64 hex characters)".into());
    }
    if yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        return Err("trusting a key is for a person to decide; run this yourself in a terminal".into());
    }
    print!("{question} [y/N] ");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer).map_err(|e| e.to_string())?;
    if answer.trim().eq_ignore_ascii_case("y") { Ok(()) } else { Err("not trusted".into()) }
}

pub fn trust(repo: &Repo, label: &str, key: &str, yes: bool) -> Res<()> {
    check(label, key)?;
    confirm(key, &format!("Trust '{label}'? Its sessions will be able to block files and message your agents."), yes)?;
    let path = file(repo)?;
    let mut lines: Vec<String> = fs::read_to_string(&path).unwrap_or_default().lines()
        .filter(|l| !l.starts_with(key) && l.split_once(' ').map(|x| x.1) != Some(label)).map(String::from).collect();
    lines.push(format!("{key} {label}"));
    fs::write(path, lines.join("\n") + "\n").map_err(|e| e.to_string())
}

pub fn untrust(repo: &Repo, label: &str) -> Res<()> {
    let path = file(repo)?;
    let text = fs::read_to_string(&path).unwrap_or_default();
    let kept: String = text.lines().filter(|l| l.split_once(' ').map(|x| x.1) != Some(label)).map(|l| format!("{l}\n")).collect();
    if kept.len() == text.len() {
        return Err(format!("no trusted key is called {label}"));
    }
    fs::write(path, kept).map_err(|e| e.to_string())
}
