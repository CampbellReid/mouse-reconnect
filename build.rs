use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=installer/paused.ico");
    println!("cargo:rerun-if-changed=installer/searching.ico");
    println!("cargo:rerun-if-changed=installer/connected.ico");
    println!("cargo:rerun-if-env-changed=RC");
    let resource = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("mouse.res");
    let script = resource.with_extension("rc");
    let directory = env::current_dir().unwrap().join("installer");
    let assets = [
        (101, "paused.ico"),
        (102, "searching.ico"),
        (103, "connected.ico"),
    ]
    .map(|(id, name)| {
        let path = directory
            .join(name)
            .display()
            .to_string()
            .replace('\\', "\\\\");
        format!("{id} ICON \"{path}\"\n")
    });
    fs::write(&script, assets.concat()).unwrap();
    let sdk = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .map(|p| p.join("Windows Kits/10/bin"));
    let compiler = env::var_os("RC")
        .map(PathBuf::from)
        .or_else(|| {
            sdk.and_then(|p| fs::read_dir(p).ok())
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok())
                .map(|e| e.path().join("x64/rc.exe"))
                .filter(|p| p.is_file())
                .max()
        })
        .unwrap_or_else(|| PathBuf::from("rc.exe"));
    let status = Command::new(compiler)
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg(&script)
        .status()
        .expect("Windows SDK resource compiler (rc.exe) is required");
    assert!(status.success(), "Windows icon resource compilation failed");
    println!(
        "cargo:rustc-link-arg-bin=MousePairWatch={}",
        resource.display()
    );
}
