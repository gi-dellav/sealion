use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_sealionjs")
}

fn temp_path(name: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "sealionjs_cli_{}_{}_{}",
        std::process::id(),
        n,
        name
    ))
}

fn write_source(source: &str) -> PathBuf {
    let path = temp_path("input.js");
    fs::write(&path, source).unwrap();
    path
}

#[test]
fn runs_script_by_default() {
    let input = write_source("1 + 2;");
    let status = Command::new(bin()).arg(&input).status().unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(3));
}

#[test]
fn emits_and_runs_executable() {
    let input = write_source("function add(a, b) { return a + b; } add(4, 5);");
    let output = temp_path("program");
    let status = Command::new(bin())
        .arg("--output")
        .arg(&output)
        .arg(&input)
        .status()
        .unwrap();
    assert!(status.success());

    let run = Command::new(&output).status().unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&output);
    assert_eq!(run.code(), Some(9));
}

#[test]
fn emits_object_file() {
    let input = write_source("while (0) {}");
    let object = temp_path("program.o");
    let status = Command::new(bin())
        .arg("--object")
        .arg(&object)
        .arg(&input)
        .status()
        .unwrap();
    let bytes = fs::read(&object).unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&object);
    assert!(status.success());
    assert!(!bytes.is_empty());
}

#[test]
fn prints_ir_without_running() {
    let input = write_source("var x = 1; x;");
    let output = Command::new(bin())
        .arg("--emit-ir")
        .arg("--no-run")
        .arg(&input)
        .output()
        .unwrap();
    let _ = fs::remove_file(&input);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("__script"));
    assert!(stdout.contains("f64const"));
}

#[test]
fn runs_break_continue_and_undefined() {
    let input = write_source(
        "var i = 0; var s = 0;
         while (i < 5) { i = i + 1; if (i === 3) { continue; } if (i > 4) { break; } s = s + i; }
         if (s === undefined) { s = 0; }
         void null;
         s;",
    );
    let status = Command::new(bin()).arg(&input).status().unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(7));
}

#[test]
fn reports_errors() {
    let input = write_source("var = ;");
    let output = Command::new(bin()).arg(&input).output().unwrap();
    let _ = fs::remove_file(&input);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("sealionjs:"));
}

#[test]
fn runs_0_3_0_operators() {
    let input = write_source("var x = 1 ? (6 & 3) : 9; x |= 4; ~0 === -1 ? x : 0;");
    let status = Command::new(bin()).arg(&input).status().unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(6));
}

#[test]
fn runs_0_4_0_blocks_and_arrows() {
    let input = write_source("let x = 1; { let x = 2; } var inc = (n) => n + x; inc(3);");
    let status = Command::new(bin()).arg(&input).status().unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(4));
}

#[test]
fn runs_0_6_0_for_and_switch() {
    let input = write_source(
        "const limit = 4;
         var s = 0;
         for (let i = 0; i < limit; i++) { if (i === 2) { continue; } s = s + i; }
         switch (s) { case 4: s = s + 1; break; default: s = 0; }
         s;",
    );
    let status = Command::new(bin()).arg(&input).status().unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(5));
}

#[test]
fn rejects_const_reassignment() {
    let input = write_source("const c = 1; c = 2;");
    let output = Command::new(bin()).arg(&input).output().unwrap();
    let _ = fs::remove_file(&input);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("constant"));
}

#[test]
fn transpiles_typescript() {
    let input = temp_path("input.ts");
    fs::write(
        &input,
        "const add = (a: number, b: number): number => a + b;\nadd(2, 3);",
    )
    .unwrap();
    let status = Command::new(bin()).arg("-t").arg(&input).status().unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(5));
}

#[test]
fn accepts_es2026_transform() {
    let input = write_source("let x = 2 * 3; x;");
    let status = Command::new(bin())
        .arg("--es2026")
        .arg(&input)
        .status()
        .unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(6));
}

#[test]
fn supports_opt_level_flags() {
    for level in ["none", "speed", "speed_and_size"] {
        let input = write_source("1 + 2 * 3;");
        let status = Command::new(bin())
            .arg("--opt-level")
            .arg(level)
            .arg(&input)
            .status()
            .unwrap();
        let _ = fs::remove_file(&input);
        assert_eq!(status.code(), Some(7), "opt level {level}");
    }
}

#[test]
fn supports_short_opt_level_flag() {
    let input = write_source("1 + 2 * 3;");
    let status = Command::new(bin())
        .arg("-O")
        .arg("none")
        .arg(&input)
        .status()
        .unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(7));
}

#[test]
fn supports_cranelift_codegen_toggles() {
    let input = write_source("var x = 1; x + 2;");
    let status = Command::new(bin())
        .arg("--no-alias-analysis")
        .arg("--no-verifier")
        .arg("--preserve-frame-pointers")
        .arg(&input)
        .status()
        .unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(3));
}

#[test]
fn emits_object_without_unwind_info() {
    let input = write_source("while (0) {}");
    let object = temp_path("program.o");
    let status = Command::new(bin())
        .arg("--object")
        .arg(&object)
        .arg("--no-unwind-info")
        .arg(&input)
        .status()
        .unwrap();
    let bytes = fs::read(&object).unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&object);
    assert!(status.success());
    assert!(!bytes.is_empty());
}

#[test]
fn emits_non_pic_object() {
    let input = write_source("while (0) {}");
    let object = temp_path("program.o");
    let status = Command::new(bin())
        .arg("--object")
        .arg(&object)
        .arg("--no-pic")
        .arg(&input)
        .status()
        .unwrap();
    let bytes = fs::read(&object).unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&object);
    assert!(status.success());
    assert!(!bytes.is_empty());
}

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[test]
fn supports_explicit_target_and_cpu() {
    let input = write_source("1 + 2;");
    let status = Command::new(bin())
        .arg("--target")
        .arg("x86_64-unknown-linux-gnu")
        .arg("--target-cpu")
        .arg("x86-64")
        .arg(&input)
        .status()
        .unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(status.code(), Some(3));
}

#[test]
fn rejects_invalid_target() {
    let input = write_source("1;");
    let output = Command::new(bin())
        .arg("--target")
        .arg("not-a-target")
        .arg(&input)
        .output()
        .unwrap();
    let _ = fs::remove_file(&input);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("target triple"));
}

#[test]
fn rejects_invalid_target_cpu() {
    let input = write_source("1;");
    let output = Command::new(bin())
        .arg("--target-cpu")
        .arg("not-a-cpu")
        .arg(&input)
        .output()
        .unwrap();
    let _ = fs::remove_file(&input);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("target CPU"));
}

#[cfg(feature = "jit")]
#[test]
fn runs_in_process_jit_and_warns_on_ignored_flags() {
    let input = write_source("function f(a) { return a * 2; } f(21);");
    let output = Command::new(bin())
        .arg("--no-pic")
        .arg("--no-unwind-info")
        .arg(&input)
        .output()
        .unwrap();
    let _ = fs::remove_file(&input);
    assert_eq!(output.status.code(), Some(42));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--no-pic is ignored"));
    assert!(stderr.contains("--no-unwind-info is ignored"));
}

#[cfg(feature = "jit")]
#[test]
fn writes_and_runs_precompiled_artifact() {
    let input = write_source("function f(x) { return x * 2; } f(21);");
    let artifact = temp_path("program.art");

    let status = Command::new(bin())
        .arg("--artifact")
        .arg(&artifact)
        .arg(&input)
        .status()
        .unwrap();
    assert!(status.success());

    let run = Command::new(bin())
        .arg("--run-artifact")
        .arg(&artifact)
        .status()
        .unwrap();
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&artifact);
    assert_eq!(run.code(), Some(42));
}

/// A throw-away directory tree holding a small CommonJS project.
#[cfg(feature = "jit")]
struct Project {
    dir: PathBuf,
}

#[cfg(feature = "jit")]
impl Project {
    fn new(name: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sealionjs_cjs_{}_{}_{}",
            std::process::id(),
            n,
            name
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn write(&self, name: &str, source: &str) -> PathBuf {
        let path = self.dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, source).unwrap();
        path
    }
}

#[cfg(feature = "jit")]
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(feature = "jit")]
#[test]
fn requires_sibling_files_from_the_entry_file() {
    let project = Project::new("sibling");
    project.write("lib.js", "exports.twice = function (x) { return x * 2; };");
    let entry = project.write(
        "main.js",
        "var lib = require('./lib');\nconsole.log('value', lib.twice(21));\nlib.twice(21);",
    );
    let output = Command::new(bin()).arg(&entry).output().unwrap();
    assert_eq!(output.status.code(), Some(42));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "value 42\n");
}

#[cfg(feature = "jit")]
#[test]
fn requires_json_and_directory_modules() {
    let project = Project::new("json");
    project.write("data.json", "{\"answer\": 20}");
    project.write("lib/index.js", "module.exports = 1;");
    project.write("pkg/package.json", "{\"main\": \"start\"}");
    project.write("pkg/start.js", "module.exports = 1;");
    let entry = project.write(
        "main.js",
        "console.log(require('./data.json').answer + require('./lib') + require('./pkg'));",
    );
    let output = Command::new(bin()).arg(&entry).output().unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "22\n");
}

#[cfg(feature = "jit")]
#[test]
fn an_uncaught_missing_module_fails_with_a_message() {
    let project = Project::new("missing");
    let entry = project.write("main.js", "require('./absent');");
    let output = Command::new(bin()).arg(&entry).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Cannot find module './absent'"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "jit")]
#[test]
fn a_caught_missing_module_keeps_running() {
    let project = Project::new("caught");
    let entry = project.write(
        "main.js",
        "var code = 'none';\ntry { require('./absent'); } catch (e) { code = e.code; }\n\
         console.log(code);\ncode === 'MODULE_NOT_FOUND' ? 3 : 0;",
    );
    let output = Command::new(bin()).arg(&entry).output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "MODULE_NOT_FOUND\n"
    );
}

#[cfg(feature = "jit")]
#[test]
fn resolves_requires_relative_to_the_entry_file() {
    let project = Project::new("entry_dir");
    project.write("dep.js", "module.exports = __filename;");
    let entry = project.write(
        "main.js",
        "console.log(require('./dep'));\nrequire('./dep') === __dirname + '/dep.js' ? 1 : 0;",
    );
    // Run from another working directory: resolution must not depend on it.
    let output = Command::new(bin())
        .current_dir(std::env::temp_dir())
        .arg(&entry)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        entry.with_file_name("dep.js").display().to_string()
    );
}

#[cfg(feature = "jit")]
#[test]
fn runs_a_module_entry_from_a_precompiled_artifact() {
    let project = Project::new("artifact");
    project.write("dep.js", "module.exports = 21;");
    let entry = project.write("main.js", "require('./dep') * 2;");
    let artifact = project.write("main.art", "");
    let status = Command::new(bin())
        .arg("--artifact")
        .arg(&artifact)
        .arg(&entry)
        .status()
        .unwrap();
    assert!(status.success());

    let run = Command::new(bin())
        .arg("--run-artifact")
        .arg(&artifact)
        .status()
        .unwrap();
    assert_eq!(run.code(), Some(42));
}

#[cfg(feature = "jit")]
#[test]
fn a_shebang_entry_requires_its_dependencies() {
    let project = Project::new("shebang");
    project.write("dep.js", "module.exports = 7;");
    let entry = project.write("main.js", "#!/usr/bin/env sealionjs\nrequire('./dep');");
    let status = Command::new(bin()).arg(&entry).status().unwrap();
    assert_eq!(status.code(), Some(7));
}

#[cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]
#[test]
fn the_aot_backend_rejects_require() {
    let project = Project::new("aot");
    project.write("dep.js", "module.exports = 1;");
    let entry = project.write("main.js", "require('./dep');");
    let output = Command::new(bin())
        .arg("--output")
        .arg(project.dir.join("program"))
        .arg(&entry)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("dynamic runtime"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "jit")]
#[test]
fn reuses_the_artifact_cache_for_module_entries() {
    let project = Project::new("cache");
    project.write("dep.js", "module.exports = 21;");
    let entry = project.write("main.js", "require('./dep') * 2;");
    let cache = project.dir.join("cache");
    for run in 0..2 {
        let output = Command::new(bin())
            .env("XDG_CACHE_HOME", &cache)
            .arg(&entry)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(42), "run {run}");
    }
    let artifacts = fs::read_dir(cache.join("sealion").join("artifacts"))
        .unwrap()
        .count();
    assert_eq!(artifacts, 1);
}

#[cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]
#[test]
fn runs_an_mjs_entry_module() {
    let project = Project::new("esm_entry");
    project.write("dep.mjs", "export const answer = 42;");
    let entry = project.write(
        "main.mjs",
        "import { answer } from './dep.mjs';\nconsole.log(answer);",
    );
    let output = Command::new(bin()).arg(&entry).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
}

#[cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]
#[test]
fn an_mjs_entry_module_can_import_from_another_directory() {
    let project = Project::new("esm_cwd");
    project.write("lib/dep.mjs", "export const name = 'sealion';");
    let entry = project.write(
        "main.mjs",
        "import { name } from './lib/dep.mjs';\nconsole.log(name);",
    );
    // Run from another working directory: resolution must not depend on it.
    let output = Command::new(bin())
        .current_dir(std::env::temp_dir())
        .arg(&entry)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "sealion");
}

#[cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]
#[test]
fn a_js_entry_that_uses_module_syntax_runs_as_a_module() {
    let project = Project::new("esm_js_entry");
    project.write("dep.mjs", "export default 6;");
    let entry = project.write(
        "main.js",
        "import six from './dep.mjs';\nconsole.log(six * 7);",
    );
    let output = Command::new(bin()).arg(&entry).output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
}

#[cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]
#[test]
fn an_unresolvable_import_fails_the_program() {
    let project = Project::new("esm_missing");
    let entry = project.write("main.mjs", "import './nope.mjs';");
    let output = Command::new(bin()).arg(&entry).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Cannot find module"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]
#[test]
fn an_es_module_entry_exits_zero_despite_its_completion_value() {
    let project = Project::new("esm_exit");
    let entry = project.write("main.mjs", "export const a = 1;\n7;");
    let status = Command::new(bin()).arg(&entry).status().unwrap();
    assert_eq!(status.code(), Some(0));
}

#[cfg(all(feature = "jit", target_os = "linux", target_arch = "x86_64"))]
#[test]
fn the_aot_backend_rejects_es_modules() {
    let project = Project::new("esm_aot");
    project.write("dep.mjs", "export const a = 1;");
    let entry = project.write("main.mjs", "import { a } from './dep.mjs';");
    let output = Command::new(bin())
        .arg("--output")
        .arg(project.dir.join("program"))
        .arg(&entry)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("dynamic runtime"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
