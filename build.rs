use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets");
    let gnu = env::var("CARGO_CFG_TARGET_ENV").unwrap() == "gnu";
    let out =
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(if gnu { "icon.o" } else { "app.res" });
    let mut cmd = if gnu {
        Command::new("windres")
    } else {
        Command::new("rc.exe")
    };
    cmd.current_dir("assets");
    if gnu {
        cmd.args(["app.rc", "-O", "coff", "-o"]).arg(&out);
    } else {
        cmd.arg("/fo").arg(&out).arg("app.rc");
    }
    assert!(
        cmd.status()
            .expect("Windows resource compiler required")
            .success()
    );
    println!("cargo:rustc-link-arg={}", out.display());
}
