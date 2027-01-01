use translations::{Error, Model, ModelBytes, Vocabulary};

const ES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../references/models/es-en");

#[test]
fn shareable() {
    fn threadsafe<T: Send + Sync>() {}
    threadsafe::<Model>();
}

#[test]
#[ignore = "requires the fixed Mozilla es-en files"]
fn inspect() {
    let a = Model::from_dir(ES).unwrap();
    let b = Model::from_bytes(ModelBytes::from_dir(ES).unwrap()).unwrap();
    let i = a.info();
    assert_eq!(i, b.info());
    assert_eq!(
        (
            i.format_version,
            i.entries,
            i.file_bytes,
            i.parameters,
            i.data_offset
        ),
        (1, 253, 31561787, 31248966, 16384)
    );
    assert_eq!((i.intgemm8, i.fp32, i.config_entries), (70, 182, 1));
    assert_eq!(
        (i.source_vocab, i.target_vocab, i.shared),
        (32000, 32000, true)
    );
    assert_eq!(
        (
            i.shortlist_first,
            i.shortlist_best,
            i.shortlist_offsets,
            i.shortlist_ids
        ),
        (50, 50, 32001, 1095048)
    );
    let mut bad = ModelBytes::from_dir(ES).unwrap();
    let key = b"dec-cell: ssru";
    let pos = bad
        .weights
        .windows(key.len())
        .position(|w| w == key)
        .unwrap();
    bad.weights[pos + key.len() - 1] = b'x';
    assert!(matches!(
        Model::from_bytes(bad),
        Err(Error::Unsupported("dec-cell"))
    ));
}

#[test]
#[ignore = "requires the fixed Mozilla es-en files"]
fn separate_vocabularies_can_index_tied_embeddings() {
    let mut bytes = ModelBytes::from_dir(ES).unwrap();
    let Vocabulary::Shared(source) = bytes.vocab else {
        panic!("expected one vocabulary");
    };
    // Two SPM objects are distinct in the native shortlist even for identical bytes.
    bytes.vocab = Vocabulary::Separate {
        target: source.clone(),
        source,
    };
    let model = Model::from_bytes(bytes).unwrap();
    assert!(!model.info().shared);
}

#[test]
fn rejects_ambiguous_or_incomplete_layouts() {
    use std::fs::{create_dir, remove_dir_all, write};
    let root = std::env::temp_dir().join(format!("translations-layout-{}", std::process::id()));
    create_dir(&root).unwrap();
    let open = || ModelBytes::from_dir(&root);
    assert!(matches!(open(), Err(Error::Missing(_))));
    write(root.join("model.esen.intgemm.alphas.bin.gz"), []).unwrap();
    assert!(matches!(open(), Err(Error::Unsupported(_))));
    write(root.join("model.esen.intgemm.alphas.bin"), []).unwrap();
    assert!(matches!(open(), Err(Error::Missing("shared vocabulary"))));
    write(root.join("vocab.esen.spm"), []).unwrap();
    assert!(matches!(open(), Err(Error::Missing("shortlist"))));
    write(root.join("srcvocab.esen.spm"), []).unwrap();
    assert!(matches!(open(), Err(Error::Ambiguous("vocabulary layout"))));
    write(root.join("vocab.daen.spm"), []).unwrap();
    assert!(matches!(open(), Err(Error::Ambiguous("model identifiers"))));
    remove_dir_all(root).unwrap();
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
#[test]
#[ignore = "requires the locked es-en model"]
fn checked_loading_consumes_the_verified_inode_and_honors_cancellation() {
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicBool, Ordering},
    };
    struct Check<'a> {
        files: Vec<PathBuf>,
        bytes: Vec<Vec<u8>>,
        read: usize,
        done: Vec<usize>,
        cancel: &'a AtomicBool,
        interrupt: bool,
    }
    impl translations::ModelVerifier for Check<'_> {
        fn size(&self, i: usize) -> Option<u64> {
            self.bytes.get(i).map(|b| b.len() as u64)
        }
        fn update(&mut self, block: &[u8]) {
            self.read += block.len();
            if self.interrupt {
                self.cancel.store(true, Ordering::Release);
            }
        }
        fn finish(&mut self, i: usize) -> bool {
            assert_eq!(std::mem::take(&mut self.read), self.bytes[i].len());
            self.done.push(i);
            if i == 0 {
                // Replace only a test directory entry. The backing inode is
                // never written to and its mapping remains alive via File.
                let new = self.files[i].with_extension("new");
                fs::write(&new, vec![0u8; self.bytes[i].len()]).unwrap();
                fs::rename(new, &self.files[i]).unwrap();
            }
            true
        }
    }
    for mapped in [false, true] {
        let dir =
            std::env::temp_dir().join(format!("checked-weights-{}-{mapped}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let files: Vec<_> = Model::resource_paths(ES)
            .unwrap()
            .iter()
            .map(|src| {
                let dest = dir.join(src.file_name().unwrap());
                fs::copy(src, &dest).unwrap();
                dest
            })
            .collect();
        let cancel = AtomicBool::new(false);
        let bytes = files.iter().map(|file| fs::read(file).unwrap()).collect();
        let mut check = Check {
            files,
            bytes,
            read: 0,
            done: vec![],
            cancel: &cancel,
            interrupt: true,
        };
        let load = |check: &mut Check<'_>| {
            if mapped {
                // SAFETY: isolated files stay immutable and accessible via held descriptors.
                unsafe { Model::from_mapped_dir_checked(&dir, &cancel, Some(check)) }
            } else {
                Model::from_dir_checked(&dir, &cancel, Some(check))
            }
        };
        assert!(matches!(load(&mut check), Err(Error::Cancelled)));
        assert!(check.done.is_empty());
        cancel.store(false, Ordering::Release);
        check.interrupt = false;
        check.read = 0;
        let model = load(&mut check).unwrap();
        assert_eq!(check.done, [0, 2, 1]);
        assert_eq!(
            model
                .translator()
                .unwrap()
                .translate("Hola, mundo.")
                .unwrap(),
            "Hi, world."
        );
        drop(model);
        assert!(Model::from_dir(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
