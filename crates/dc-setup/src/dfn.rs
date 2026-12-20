//! Optional DeepFilterNet module download during setup (`shadowcord-dfn.dll`).
//!
//! Uses Windows' built-in `curl.exe` (zero extra dependencies, zero `unsafe`) and verifies
//! SHA-256 with `sha2` before moving the DLL into `%LOCALAPPDATA%\shadowcord\modules\`.

use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DFN_DLL_NAME: &str = "shadowcord-dfn.dll";
const DFN_SHA_NAME: &str = "shadowcord-dfn.dll.sha256";
const REPO_URLS: [&str; 2] = [
    "https://github.com/SHADXWBXRN244/shadowcord/releases/latest/download",
    "https://github.com/SHADXWBXRN244/shadowcord/releases/download/nightly",
];

fn module_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(|root| PathBuf::from(root).join("shadowcord").join("modules"))
}

fn curl_download(url: &str, dest: &PathBuf) -> bool {
    Command::new("curl.exe")
        .args(["-fsSL", "--connect-timeout", "15", "-o"])
        .arg(dest)
        .arg(url)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

fn parse_sha256(text: &str) -> Option<String> {
    let hex = text.split_whitespace().next()?.trim().to_ascii_lowercase();
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

fn file_sha256_hex(path: &PathBuf) -> io::Result<String> {
    let bytes = fs::read(path)?;
    let digest = Sha256::digest(&bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Downloads and SHA-256-verifies `shadowcord-dfn.dll`. Non-fatal: returns `Ok(())` on success
/// or an error message if no release asset could be fetched/verified.
pub fn download_optional_module() -> Result<(), String> {
    let dir = module_dir().ok_or_else(|| "LOCALAPPDATA is not set".to_owned())?;
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create modules dir: {e}"))?;
    let dll_tmp = dir.join("shadowcord-dfn.dll.tmp");
    let sha_tmp = dir.join("shadowcord-dfn.dll.sha256.tmp");
    let dll_dest = dir.join(DFN_DLL_NAME);

    for base in REPO_URLS {
        let sha_url = format!("{base}/{DFN_SHA_NAME}");
        let dll_url = format!("{base}/{DFN_DLL_NAME}");
        if !curl_download(&sha_url, &sha_tmp) {
            continue;
        }
        let Ok(sha_text) = fs::read_to_string(&sha_tmp) else {
            let _ = fs::remove_file(&sha_tmp);
            continue;
        };
        let _ = fs::remove_file(&sha_tmp);
        let Some(expected) = parse_sha256(&sha_text) else {
            continue;
        };
        if !curl_download(&dll_url, &dll_tmp) {
            let _ = fs::remove_file(&dll_tmp);
            continue;
        }
        match file_sha256_hex(&dll_tmp) {
            Ok(actual) if actual == expected => {
                let _ = fs::remove_file(&dll_dest);
                fs::rename(&dll_tmp, &dll_dest)
                    .map_err(|e| format!("cannot install {DFN_DLL_NAME}: {e}"))?;
                return Ok(());
            }
            _ => {
                let _ = fs::remove_file(&dll_tmp);
            }
        }
    }
    Err("DeepFilterNet module download failed or checksum mismatch".to_owned())
}
