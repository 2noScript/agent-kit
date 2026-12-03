use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

use crate::{capture, npm, python, run as command, smoke, Result};

const PACKAGE: &str = "@2noscript/agent-kit";

pub fn run() -> Result {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    if let Ok(tag) = std::env::var("AGKIT_SDK_TAG") {
        let version = version(root)?;
        if tag != format!("v{version}") {
            return Err(format!("Release tag {tag} does not match Cargo version {version}").into());
        }
    }
    let output = root.join("target/sdk");
    let host = host_target()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [sdk, command] if sdk == "sdk" && command == "build" => {
            build_wheel(root, &output, &host)?;
            build_crate(root, &output)?;
            build_npm(root, &output, &output.join("wheels"))?;
        }
        [sdk, command, target] if sdk == "sdk" && command == "wheel" => {
            build_wheel(root, &output, target)?;
        }
        [sdk, command] if sdk == "sdk" && command == "bundle" => {
            build_crate(root, &output)?;
            build_npm(root, &output, &output.join("wheels"))?;
        }
        [sdk, command, wheels] if sdk == "sdk" && command == "bundle" => {
            build_crate(root, &output)?;
            build_npm(root, &output, &PathBuf::from(wheels).canonicalize()?)?;
        }
        [sdk, command] if sdk == "sdk" && command == "smoke" => {
            let wheels = wheels_in(&output.join("wheels"))?;
            let wheel = wheels
                .get(&host)
                .ok_or("Build a wheel for this host first")?;
            let archive = single_file(&output.join("packages"), "tgz")?;
            smoke::run(wheel, &archive)?;
        }
        _ => {
            return Err(
                "Usage: cargo run -p xtask -- sdk <build|wheel TARGET|bundle [WHEEL_DIR]|smoke>"
                    .into(),
            )
        }
    }
    Ok(())
}

fn host_target() -> Result<String> {
    let output = capture(Command::new("rustc").arg("-vV"))?;
    output
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| "Could not determine the Rust host target".into())
}

fn build_wheel(root: &Path, output: &Path, target: &str) -> Result {
    library_name(target)?;
    let wheel_dir = output.join("wheels").join(target);
    reset_dir(&wheel_dir)?;
    let mut builder = Command::new("maturin");
    builder
        .current_dir(root)
        .args([
            "build",
            "--release",
            "--locked",
            "--target",
            target,
            "--out",
        ])
        .arg(&wheel_dir);
    if let Some(compatibility) = std::env::var_os("AGKIT_SDK_COMPATIBILITY") {
        builder.arg("--compatibility").arg(compatibility);
    }
    command(&mut builder)?;
    println!("{}", single_file(&wheel_dir, "whl")?.display());
    Ok(())
}

fn build_crate(root: &Path, output: &Path) -> Result {
    command(Command::new("cargo").current_dir(root).args([
        "package",
        "--locked",
        "--allow-dirty",
        "--no-verify",
        "-p",
        "agent-kit",
    ]))?;
    let version = version(root)?;
    let name = format!("agent-kit-{version}.crate");
    let source = root.join("target/package").join(&name);
    let destination = output.join("crates");
    fs::create_dir_all(&destination)?;
    fs::copy(source, destination.join(name))?;
    Ok(())
}

fn version(root: &Path) -> Result<String> {
    let output = capture(Command::new("cargo").current_dir(root).args([
        "metadata",
        "--locked",
        "--no-deps",
        "--format-version",
        "1",
    ]))?;
    let metadata: Value = serde_json::from_str(&output)?;
    metadata["packages"]
        .as_array()
        .and_then(|packages| {
            packages
                .iter()
                .find(|package| package["name"] == "agent-kit")
        })
        .and_then(|package| package["version"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| "Could not read the agent-kit version from Cargo".into())
}

fn build_npm(root: &Path, output: &Path, wheel_root: &Path) -> Result {
    let wheels = wheels_in(wheel_root)?;
    let version = version(root)?;
    let wheel_prefix = format!("agent_kit-{version}-");
    for wheel in wheels.values() {
        if !wheel
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&wheel_prefix)
        {
            return Err(format!(
                "Wheel {} does not match Cargo version {version}",
                wheel.display()
            )
            .into());
        }
    }
    let stage = output.join("npm");
    fs::create_dir_all(&stage)?;
    let templates = root.join("bindings/typescript");
    for file in ["package.json", "package-lock.json", "tsconfig.json"] {
        fs::copy(templates.join(file), stage.join(file))?;
    }
    fs::copy(root.join("LICENSE"), stage.join("LICENSE"))?;
    let tools = stage.join("node_modules");
    let cli = tools.join("uniffi-bindgen-react-native/bin/cli.cjs");
    let installed = tools.join(".agent-kit-lock.json");
    let lock = fs::read(stage.join("package-lock.json"))?;
    if fs::read(&installed).ok().as_deref() != Some(lock.as_slice()) || !cli.is_file() {
        command(
            npm()
                .current_dir(&stage)
                .args(["ci", "--no-fund", "--no-audit"]),
        )?;
        fs::write(installed, lock)?;
    }

    let mut package: Value = serde_json::from_slice(&fs::read(stage.join("package.json"))?)?;
    let mut first_library = None;
    reset_dir(&stage.join("native"))?;
    for (target, wheel) in wheels {
        let (library, marker) = stage_library(&stage, &target, &wheel)?;
        package["exports"][format!("./native/{target}/package.json")] = marker.into();
        first_library.get_or_insert(library);
    }
    let library = first_library.ok_or("No wheels to package")?;
    let generated = stage.join("src");
    reset_dir(&generated)?;
    command(
        Command::new("node")
            .current_dir(root)
            .arg(cli)
            .args(["generate", "napi", "bindings", "--library"])
            .arg(library)
            .arg("--ts-dir")
            .arg(&generated)
            .args([
                "--lib-package-base",
                &format!("{PACKAGE}/native/"),
                "--no-format",
            ]),
    )?;
    fix_module_paths(&generated)?;
    reset_dir(&stage.join("dist"))?;
    command(Command::new("node").current_dir(&stage).args([
        "node_modules/typescript/bin/tsc",
        "--project",
        "tsconfig.json",
    ]))?;

    package["version"] = version.into();
    fs::write(
        stage.join("package.json"),
        serde_json::to_vec_pretty(&package)?,
    )?;
    let packages = output.join("packages");
    reset_dir(&packages)?;
    command(
        npm()
            .current_dir(&stage)
            .arg("pack")
            .arg("--pack-destination")
            .arg(&packages),
    )?;
    println!("{}", single_file(&packages, "tgz")?.display());
    Ok(())
}

fn wheels_in(directory: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let mut wheels = BTreeMap::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let dir = entry
                .file_name()
                .into_string()
                .map_err(|_| "Invalid wheel directory")?;
            let target = dir.strip_prefix("sdk-wheel-").unwrap_or(&dir);
            library_name(target)?;
            if wheels
                .insert(target.to_owned(), single_file(&entry.path(), "whl")?)
                .is_some()
            {
                return Err(format!("Duplicate wheel for {target}").into());
            }
        }
    }
    if wheels.is_empty() {
        return Err("No wheel artifacts found".into());
    }
    Ok(wheels)
}

fn stage_library(stage: &Path, target: &str, wheel: &Path) -> Result<(PathBuf, String)> {
    let wheel_contents = tempfile::tempdir()?;
    command(
        python()
            .args(["-m", "zipfile", "-e"])
            .arg(wheel)
            .arg(wheel_contents.path()),
    )?;
    let dest = stage.join("native").join(target);
    let mut libraries = Vec::new();
    copy_libraries(
        wheel_contents.path(),
        &dest,
        library_name(target)?,
        &mut libraries,
    )?;
    let [library] = libraries.as_slice() else {
        return Err(format!("Expected one Agent Kit library in {}", wheel.display()).into());
    };
    let marker = library.parent().unwrap().join("package.json");
    fs::write(&marker, b"{\"private\":true}\n")?;
    let marker = marker
        .strip_prefix(stage)?
        .to_string_lossy()
        .replace('\\', "/");
    Ok((library.clone(), format!("./{marker}")))
}

fn copy_libraries(source: &Path, dest: &Path, name: &str, found: &mut Vec<PathBuf>) -> Result {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let file = entry.file_name();
        let target = dest.join(&file);
        if entry.file_type()?.is_dir() {
            copy_libraries(&entry.path(), &target, name, found)?;
        } else if matches!(
            target.extension().and_then(|ext| ext.to_str()),
            Some("so" | "dll" | "dylib")
        ) || file.to_string_lossy().contains(".so.")
        {
            fs::create_dir_all(dest)?;
            fs::copy(entry.path(), &target)?;
            if file == name {
                found.push(target);
            }
        }
    }
    Ok(())
}

fn library_name(target: &str) -> Result<&'static str> {
    match target {
        "aarch64-apple-darwin" | "x86_64-apple-darwin" => Ok("libagent_kit.dylib"),
        "aarch64-unknown-linux-gnu" | "x86_64-unknown-linux-gnu" => Ok("libagent_kit.so"),
        "x86_64-pc-windows-msvc" => Ok("agent_kit.dll"),
        _ => Err(format!("Unsupported SDK target {target}").into()),
    }
}

fn fix_module_paths(directory: &Path) -> Result {
    let sources = fs::read_dir(directory)?.collect::<std::io::Result<Vec<_>>>()?;
    for entry in &sources {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "ts") {
            let mut source = fs::read_to_string(&path)?;
            for other in &sources {
                let file = other.path();
                if file.extension().is_some_and(|ext| ext == "ts") {
                    let stem = file.file_stem().unwrap().to_string_lossy();
                    for quote in ['\'', '"'] {
                        source = source.replace(
                            &format!("{quote}./{stem}{quote}"),
                            &format!("{quote}./{stem}.js{quote}"),
                        );
                    }
                }
            }
            fs::write(&path, source)?;
        }
    }
    Ok(())
}

fn single_file(directory: &Path, extension: &str) -> Result<PathBuf> {
    let files: Vec<_> = fs::read_dir(directory)?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == extension))
        .collect();
    match files.as_slice() {
        [file] => Ok(file.to_owned()),
        _ => Err(format!("Expected one .{extension} file in {}", directory.display()).into()),
    }
}

fn reset_dir(path: &Path) -> Result {
    if path.exists() {
        fs::remove_dir_all(path)?;
    }
    fs::create_dir_all(path)?;
    Ok(())
}
