//! Embeds the compiled opencode sidecar (`sidecar/dist/modmate-sidecar[.exe]`, from `bun build.ts`)
//! into the binary, compressed, so modmate ships as one file. Without it the binary is built
//! without the sidecar and looks for one on disk, as before.

use flate2::{Compression, write::GzEncoder};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::PathBuf;

fn main() {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let name = if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        "modmate-sidecar.exe"
    } else {
        "modmate-sidecar"
    };
    let src = PathBuf::from("sidecar/dist").join(name);
    println!("cargo:rerun-if-changed={}", src.display());
    println!("cargo:rerun-if-env-changed=MODMATE_NO_SIDECAR");
    let bytes = if std::env::var_os("MODMATE_NO_SIDECAR").is_some() {
        Vec::new()
    } else {
        std::fs::read(&src).unwrap_or_default()
    };
    let (packed, id) = if bytes.is_empty() {
        (Vec::new(), String::new())
    } else {
        let mut gz = GzEncoder::new(Vec::new(), Compression::new(6));
        gz.write_all(&bytes).unwrap();
        let id: String = Sha256::digest(&bytes)
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        (gz.finish().unwrap(), id)
    };
    std::fs::write(out.join("sidecar.gz"), packed).unwrap();
    std::fs::write(out.join("sidecar.id"), id).unwrap();
}
