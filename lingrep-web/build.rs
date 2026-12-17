use std::{env, fs, path::PathBuf, process::Command};

fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=browser");
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join("browser");
    if output.try_exists()? {
        fs::remove_dir_all(&output)?;
    }
    let status = Command::new("tsc")
        .args(["--project", "browser", "--outDir"])
        .arg(output)
        .status()
        .expect("Install TypeScript (tsc) or run inside nix develop");
    if !status.success() {
        return Err(std::io::Error::other("TypeScript compilation failed"));
    }
    Ok(())
}
