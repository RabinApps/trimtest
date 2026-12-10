//! Android instrumented tests (`src/androidTest`, run by `connectedAndroidTest` on a device or emulator). The JVM
//! adapter's import resolution links them to the classes they use, but they are a separate kind: `gradle test` runs
//! unit tests only. Static graph only (no recording); the manifest, resources, assets, native code and build files
//! run everything.
use crate::jvm::{is_android_test, is_test_marker, Jvm};
use std::collections::BTreeMap;
use trimtest_core::adapter::under_root;
use trimtest_core::{Adapter, Command, Extracted, Index, Unit};

pub struct AndroidInstr {
    /// Gradle project that owns the sources; its import graph, wrapper and module paths are reused.
    pub jvm: Jvm,
}

impl Adapter for AndroidInstr {
    fn name(&self) -> String {
        if self.jvm.root.is_empty() {
            "android-instrumented".into()
        } else {
            format!("android-instrumented@{}", self.jvm.root)
        }
    }
    fn root(&self) -> &str {
        &self.jvm.root
    }
    fn owns(&self, rel: &str) -> bool {
        self.jvm.owns(rel)
    }
    fn fingerprint(&self, rel: &str, src: &str) -> String {
        self.jvm.fingerprint(rel, src)
    }
    fn extract(&self, rel: &str, src: &str) -> Extracted {
        let mut ex = self.jvm.extract(rel, src);
        ex.is_test = under_root(&self.jvm.root, rel) && is_android_test(rel) && is_test_marker(src, rel.ends_with(".kt"));
        ex
    }
    fn units(&self, _rel: &str, _src: &str) -> Option<Vec<Unit>> {
        None
    }
    fn resolve(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        self.jvm.resolve(from, spec, idx)
    }
    fn discovery_key(&self) -> String {
        self.jvm.discovery_key()
    }
    fn is_guess(&self, spec: &str) -> bool {
        self.jvm.is_guess(spec)
    }
    fn guesses_observe(&self) -> bool {
        self.jvm.guesses_observe()
    }
    fn resolve_named(&self, from: &str, spec: &str, idx: &Index) -> Vec<String> {
        self.jvm.resolve_named(from, spec, idx)
    }
    fn full_run_triggers(&self) -> Vec<String> {
        let mut t = self.jvm.full_run_triggers();
        // What gets installed on the device besides code: manifest, resources, assets, native libraries, shrinker rules.
        t.extend(
            ["AndroidManifest.xml", "src/*/res/", "src/*/assets/", "src/*/jniLibs/", "src/*/cpp/", "*.pro", "proguard-rules.pro", "google-services.json", "CMakeLists.txt", "*.cmake", "*.aidl"]
                .iter()
                .map(|s| s.to_string()),
        );
        t
    }
    fn run_commands(&self, tests: &[String], all: bool) -> Vec<Command> {
        let tool = if self.jvm.wrapper { "./gradlew" } else { "gradle" };
        let c = |argv: Vec<String>| Command { cwd: self.jvm.root.clone(), argv };
        if all {
            return vec![c(vec![tool.into(), "connectedAndroidTest".into()])];
        }
        // module -> classes (one Gradle call per module: the runner argument applies to the whole invocation).
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for t in tests {
            if let Some(tr) = self.jvm.test_ref(t) {
                groups.entry(tr.module).or_default().extend(tr.classes);
            }
        }
        groups
            .into_iter()
            .map(|(module, mut classes)| {
                classes.sort();
                classes.dedup();
                let task = if module.is_empty() { "connectedAndroidTest".to_string() } else { format!("{}:connectedAndroidTest", self.jvm.gradle_path(&module)) };
                c(vec![tool.into(), task, format!("-Pandroid.testInstrumentationRunnerArguments.class={}", classes.join(","))])
            })
            .collect()
    }
    fn unrunnable(&self, tests: &[String]) -> Vec<String> {
        let device = crate::mobile::device_available();
        tests.iter().filter(|t| !device || self.jvm.test_ref(t).is_none()).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(root: &str) -> AndroidInstr {
        AndroidInstr {
            jvm: Jvm {
                root: root.into(),
                gradle: true,
                wrapper: true,
                abs: Default::default(),
                project_dirs: Default::default(),
                files: Default::default(),
                opaque: Default::default(),
                own_agent: Default::default(),
            },
        }
    }

    const T: &str = "package app;\nimport org.junit.Test;\npublic class UtilTest { @Test public void t() {} }\n";

    #[test]
    fn only_android_test_sources_with_test_methods_are_tests() {
        let x = a("");
        assert!(x.extract("app/src/androidTest/java/app/UtilTest.java", T).is_test);
        assert!(!x.extract("app/src/androidTest/java/app/Helper.java", "package app;\npublic class Helper {}\n").is_test);
        assert!(!x.extract("app/src/test/java/app/UtilTest.java", T).is_test, "unit tests belong to gradle");
        assert!(!x.extract("app/src/main/java/app/Util.java", T).is_test);
        // and the JVM adapter no longer claims the instrumented ones
        assert!(!x.jvm.extract("app/src/androidTest/java/app/UtilTest.java", T).is_test);
        assert!(x.jvm.extract("app/src/test/java/app/UtilTest.java", T).is_test);
    }

    #[test]
    fn run_commands_group_classes_by_module() {
        let x = a("");
        let cmds = x.run_commands(&["app/src/androidTest/java/app/UtilTest.java".into(), "lib/src/androidTest/java/lib/Q.java".into()], false);
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].argv, ["./gradlew", ":app:connectedAndroidTest", "-Pandroid.testInstrumentationRunnerArguments.class=app.UtilTest"]);
        assert!(cmds[1].argv[1] == ":lib:connectedAndroidTest");
        assert_eq!(x.run_commands(&[], true)[0].argv, ["./gradlew", "connectedAndroidTest"]);
    }

    #[test]
    fn manifest_resources_and_build_files_are_full_run_triggers() {
        let t = a("").full_run_triggers();
        for f in [
            "app/src/main/AndroidManifest.xml",
            "app/src/main/res/layout/a.xml",
            "app/src/debug/res/values/s.xml",
            "app/src/main/assets/x.json",
            "app/src/main/jniLibs/arm64/x.so",
            "app/proguard-rules.pro",
            "app/build.gradle.kts",
            "gradle/libs.versions.toml",
            "app/google-services.json",
        ] {
            assert!(t.iter().any(|g| trimtest_core::glob::matches(g, f)), "{f} is not a trigger");
        }
        assert!(!t.iter().any(|g| trimtest_core::glob::matches(g, "app/src/main/java/app/Util.java")));
    }
}
