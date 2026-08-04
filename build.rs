use std::env;
use std::path::PathBuf;
use std::process::Command;

fn command(program: &str) -> Command {
    Command::new(env::var(program).unwrap_or_else(|_| program.to_lowercase()))
}

fn main() {
    println!("cargo:rerun-if-changed=src/platform/icon/png_rows.c");

    let output = PathBuf::from(env::var("OUT_DIR").expect("Cargo must set OUT_DIR"));
    let object = output.join("png_rows.o");
    let library = output.join("libwayface_png_rows.a");

    let cflags = Command::new("pkg-config")
        .args(["--cflags", "libpng"])
        .output()
        .expect("pkg-config must be available to build the PNG row decoder");
    if !cflags.status.success() {
        panic!("pkg-config could not find libpng");
    }

    let mut compiler = command("CC");
    compiler
        .args([
            "-std=c11",
            "-fPIC",
            "-c",
            "src/platform/icon/png_rows.c",
            "-o",
        ])
        .arg(&object);
    compiler.args(
        String::from_utf8(cflags.stdout)
            .expect("pkg-config returned non-UTF-8 C flags")
            .split_whitespace(),
    );
    assert!(
        compiler
            .status()
            .expect("C compiler must be available to build the PNG row decoder")
            .success()
    );

    assert!(
        command("AR")
            .args(["crs"])
            .arg(&library)
            .arg(&object)
            .status()
            .expect("archiver must be available to build the PNG row decoder")
            .success()
    );
    println!("cargo:rustc-link-search=native={}", output.display());
    println!("cargo:rustc-link-lib=static=wayface_png_rows");
}
