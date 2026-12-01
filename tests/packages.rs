//! The public example packages load with their configured workloads and templates.

use std::path::Path;

use commonkernel::package::Package;

fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn every_package_loads_with_its_workloads_and_templates() {
    for name in ["examples", "workday"] {
        let p = Package::load(&repo().join("packages").join(name)).unwrap();
        assert_eq!(p.name, name);
        assert!(!p.workloads().is_empty(), "{name} has workloads");
        for w in p.workloads() {
            commonkernel::workload::Workload::load_dir(&p.dir.join("workloads").join(&w))
                .unwrap_or_else(|e| panic!("{name}/{w}: {e:#}"));
        }
        for (id, t) in p.templates().unwrap() {
            // Templates name keys by role, never by where they are on someone's machine.
            assert!(
                !t.run_args
                    .iter()
                    .any(|a| a.contains("/Users/") || a.starts_with("op://")),
                "{name}/{id} carries a machine-specific path"
            );
        }
    }
}
