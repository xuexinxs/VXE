use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const ICONS: [(u16, &str); 3] = [(1, "icon.ico"), (2, "app_light.ico"), (3, "app_dark.ico")];

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    assert!(
        target_env == "msvc" || target_env == "gnu",
        "VXE icon resources require a Windows MSVC or GNU target"
    );

    for var in [
        "RC",
        "PATH",
        "WindowsSdkDir",
        "WindowsSDKVersion",
        "WindowsSdkVerBinPath",
        "WindowsSdkBinPath",
        "ProgramFiles(x86)",
        "ProgramFiles",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest dir"));
    let source = manifest.join("../../src/assets/windows-icons");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output dir"));
    let mut script = String::new();
    // Keep only ASCII relative names inside the RC file so rc.exe need not
    // interpret the checkout path using its legacy source-file code page.
    // Group 1 is GPUI's default; groups 2 and 3 are used by vxe-win.
    for (id, name) in ICONS {
        use std::fmt::Write as _;
        let icon = source.join(name);
        println!("cargo:rerun-if-changed={}", icon.display());
        fs::copy(&icon, out.join(name))
            .unwrap_or_else(|error| panic!("copying {}: {error}", icon.display()));
        writeln!(script, "{id} ICON \"{name}\"").expect("writing to a String cannot fail");
    }
    fs::write(out.join("vxe-icons.rc"), script).expect("write resource script to OUT_DIR");

    // MSVC uses rc.exe; GNU targets use windres (binutils).
    let (tool, args, output) = if target_env == "msvc" {
        (
            find_rc(),
            vec![
                "/nologo".to_owned(),
                "/fo".to_owned(),
                "vxe-icons.res".to_owned(),
                "vxe-icons.rc".to_owned(),
            ],
            "vxe-icons.res",
        )
    } else {
        (
            find_windres(),
            vec![
                "--input".to_owned(),
                "vxe-icons.rc".to_owned(),
                "--output".to_owned(),
                "vxe-icons.o".to_owned(),
                "--output-format=coff".to_owned(),
            ],
            "vxe-icons.o",
        )
    };
    let result = Command::new(&tool)
        .current_dir(&out)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("running {}: {error}", tool.display()));
    assert!(
        result.status.success(),
        "{} failed ({}):\n{}{}",
        tool.display(),
        result.status,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );
    println!(
        "cargo:rustc-link-arg-bin=VXE={}",
        out.join(output).display()
    );
}

fn find_windres() -> PathBuf {
    if let Some(tool) = env::var_os("WINDRES") {
        let tool = PathBuf::from(tool);
        return if tool.components().count() == 1 {
            find_on_path(&tool)
                .unwrap_or_else(|| panic!("WINDRES={} is not on PATH", tool.display()))
        } else {
            fs::canonicalize(&tool)
                .unwrap_or_else(|error| panic!("WINDRES={}: {error}", tool.display()))
        };
    }
    find_on_path(Path::new("windres.exe"))
        .or_else(|| find_on_path(Path::new("windres")))
        .unwrap_or_else(|| panic!("windres not found; install MinGW or set WINDRES"))
}

fn find_rc() -> PathBuf {
    if let Some(rc) = env::var_os("RC") {
        let rc = PathBuf::from(rc);
        return if rc.components().count() == 1 {
            find_on_path(&rc).unwrap_or_else(|| panic!("RC={} is not on PATH", rc.display()))
        } else {
            // Resolve relative overrides before Command changes into OUT_DIR.
            fs::canonicalize(&rc).unwrap_or_else(|error| panic!("RC={}: {error}", rc.display()))
        };
    }
    if let Some(rc) = find_on_path(Path::new("rc.exe")) {
        return rc;
    }

    if let Some(bin) = env::var_os("WindowsSdkVerBinPath")
        && let Some(rc) = rc_in_bin(Path::new(&bin))
    {
        return rc;
    }
    let sdk_bins = env::var_os("WindowsSdkBinPath")
        .map(PathBuf::from)
        .into_iter()
        .chain(env::var_os("WindowsSdkDir").map(|dir| PathBuf::from(dir).join("bin")))
        .chain(
            ["ProgramFiles(x86)", "ProgramFiles"]
                .into_iter()
                .filter_map(|var| {
                    env::var_os(var).map(|dir| PathBuf::from(dir).join("Windows Kits/10/bin"))
                }),
        );
    for bin in sdk_bins {
        if let Ok(version) = env::var("WindowsSDKVersion")
            && let Some(rc) = rc_in_bin(&bin.join(version.trim_end_matches(['\\', '/'])))
        {
            return rc;
        }
        // A plain Cargo invocation may not have run vcvars. Choose the newest
        // installed SDK that actually contains a resource compiler for the host.
        let newest = fs::read_dir(&bin)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let parts: Vec<u32> = entry
                    .file_name()
                    .to_str()?
                    .split('.')
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .ok()?;
                Some((parts, rc_in_bin(&entry.path())?))
            })
            .max_by(|(left, _), (right, _)| left.cmp(right));
        if let Some((_, rc)) = newest {
            return rc;
        }
        if let Some(rc) = rc_in_bin(&bin) {
            return rc;
        }
    }
    panic!("Windows SDK rc.exe not found; run vcvars, install the SDK, or set RC to rc.exe");
}

fn find_on_path(exe: &Path) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter_map(|dir| fs::canonicalize(dir.join(exe)).ok())
        .find(|path| path.is_file())
}

fn rc_in_bin(bin: &Path) -> Option<PathBuf> {
    let host_arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => "x86",
    };
    [host_arch, "x86"]
        .into_iter()
        .map(|arch| bin.join(arch).join("rc.exe"))
        .find(|rc| rc.is_file())
}
