use std::{collections::BTreeSet, path::Path, process::Command};
use translations_engine::*;

pub fn catalog(profile: &str, patch: &str) -> Vec<u8> {
    let script = format!(
        r#"
import catalog,json,sys,copy
m=json.loads(catalog.LOCK.read_bytes())["models"]
policy={{}}
revision=1
{patch}
sys.stdout.buffer.write(catalog.compile_catalog(m,sys.argv[1],revision,policy))
"#
    );
    let output = Command::new("python3")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/engine"))
        .args(["-B", "-c", &script, profile])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
pub fn installs(data: &[u8], root: &Path) -> Vec<Installation> {
    let mut seen = BTreeSet::new();
    Catalog::parse(data)
        .unwrap()
        .models()
        .filter(|m| seen.insert(m.key.content))
        .map(|m| Installation::verified(m.key.content, 1, root.join(m.package())))
        .collect()
}
pub fn engine(data: &[u8], installed: Vec<Installation>) -> TranslationEngine {
    TranslationEngine::open(
        EngineConfig::owned(),
        Inventory {
            catalog: data,
            installed,
        },
    )
    .unwrap()
}
pub fn plan(e: &TranslationEngine, o: &Options) -> RoutePlan {
    match e.resolve(o).unwrap() {
        Resolution::Ready(p) => p,
        other => panic!("{other:?}"),
    }
}
