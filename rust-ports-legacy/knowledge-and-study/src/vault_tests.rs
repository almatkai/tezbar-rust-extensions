use super::*;
use serde_json::json;
use std::{cell::RefCell, fs};

type Hook = (&'static str, Box<dyn FnOnce()>);
thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

pub(super) fn checkpoint(step: &str) {
    HOOK.with(|hook| {
        if hook.borrow().as_ref().is_some_and(|(at, _)| *at == step) {
            let (_, run) = hook.take().unwrap();
            run();
        }
    });
}

fn at(step: &'static str, run: impl FnOnce() + 'static) {
    HOOK.with(|hook| assert!(hook.replace(Some((step, Box::new(run)))).is_none()));
}

const CONTENT: &str =
    "---\ntitle: Sample\nsource: https://example.test/bookmark\nread: false\n---\nSample notes\n";

struct DisposableVault {
    root: PathBuf,
    note: PathBuf,
    vault: Vault,
    selected: Bookmark,
}

impl DisposableVault {
    fn new() -> Self {
        let template = cstr(std::env::temp_dir().join("tezbar-bookmarks-test.XXXXXX")).unwrap();
        let mut bytes = template.into_bytes_with_nul();
        let path = unsafe { libc::mkdtemp(bytes.as_mut_ptr().cast()) };
        assert!(!path.is_null());
        let root = PathBuf::from(OsString::from_vec(
            CStr::from_bytes_until_nul(&bytes)
                .unwrap()
                .to_bytes()
                .to_vec(),
        ));
        let folder = root.join("Bookmarks");
        fs::create_dir(&folder).unwrap();
        let note = folder.join("Sample.md");
        fs::write(&note, CONTENT).unwrap();
        let vault = Vault::open(&json!({"vaultPath": root})).unwrap();
        let selected = vault.scan().unwrap().pop().unwrap();
        Self {
            root,
            note,
            vault,
            selected,
        }
    }

    fn assert_recovery(&self, error: &str) {
        let parent = self.note.parent().unwrap();
        let recovery: Vec<_> = fs::read_dir(parent)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .as_bytes()
                    .starts_with(STAGING_PREFIX.as_bytes())
            })
            .collect();
        let [stage] = recovery.as_slice() else {
            panic!("Expected one recovery directory")
        };
        assert_eq!(fs::metadata(stage).unwrap().mode() & 0o777, 0o700);
        let selected = stage.join("selected");
        let info = fs::metadata(&selected).unwrap();
        assert_eq!(
            (info.dev(), info.ino()),
            (self.selected.identity.device, self.selected.identity.inode)
        );
        assert_eq!(fs::read_to_string(&selected).unwrap(), CONTENT);
        assert!(
            error.contains(&format!(
                "Selected bookmark preserved and verified at {}",
                selected.canonicalize().unwrap().display()
            )),
            "{error}"
        );
        assert_eq!(fs::read_dir(stage).unwrap().count(), 1);
    }
}

impl Drop for DisposableVault {
    fn drop(&mut self) {
        HOOK.with(|hook| hook.take());
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn replace_with_same_bytes(note: &Path) -> u64 {
    let sibling = note.with_extension("replacement");
    fs::write(&sibling, fs::read(note).unwrap()).unwrap();
    let inode = fs::metadata(&sibling).unwrap().ino();
    assert_ne!(inode, fs::metadata(note).unwrap().ino());
    fs::rename(sibling, note).unwrap();
    inode
}

#[test]
fn same_bytes_with_a_different_inode_reject_edit_flag_and_trash() {
    let fixture = DisposableVault::new();
    let inode = replace_with_same_bytes(&fixture.note);
    let result = fixture.vault.save(
        &json!({"title": "Change", "url": "https://example.test/bookmark"}),
        Some(&fixture.selected),
    );
    assert_eq!(result.err().unwrap(), STALE);
    assert_eq!(
        fixture.vault.flag(&fixture.selected, "read").unwrap_err(),
        STALE
    );
    assert_eq!(fixture.vault.trash(&fixture.selected).unwrap_err(), STALE);
    assert_eq!(fs::metadata(&fixture.note).unwrap().ino(), inode);
    assert!(!fixture.root.join(".trash").exists());
}

#[test]
fn substitution_between_precheck_and_isolation_is_left_for_recovery() {
    let fixture = DisposableVault::new();
    let note = fixture.note.clone();
    let parked = fixture.root.join("parked");
    let verify_parked = parked.clone();
    at("before-isolate", move || {
        fs::rename(&note, parked).unwrap();
        fs::write(note, CONTENT).unwrap();
    });
    let error = fixture.vault.trash(&fixture.selected).unwrap_err();
    assert!(error.contains("Recovery could not be verified"), "{error}");
    assert!(!fixture.note.exists());
    let stage = fs::read_dir(fixture.note.parent().unwrap())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(fs::read_to_string(stage.join("selected")).unwrap(), CONTENT);
    assert_ne!(
        fs::metadata(stage.join("selected")).unwrap().ino(),
        fixture.selected.identity.inode
    );
    assert_eq!(
        fs::metadata(verify_parked).unwrap().ino(),
        fixture.selected.identity.inode
    );
    assert_eq!(
        fs::read_dir(fixture.root.join(".trash")).unwrap().count(),
        0
    );
    assert_eq!(
        fs::read_dir(fixture.note.parent().unwrap())
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn unrelated_post_isolation_replacement_is_never_restored() {
    let fixture = DisposableVault::new();
    let parent = fixture.note.parent().unwrap().to_path_buf();
    let parked = fixture.root.join("parked-selected");
    let expected_location = parked.clone();
    at("after-isolate", move || {
        let stage = fs::read_dir(parent)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let selected = stage.join("selected");
        fs::rename(&selected, parked).unwrap();
        fs::write(selected, "unrelated").unwrap();
    });

    let error = fixture.vault.trash(&fixture.selected).unwrap_err();
    assert!(error.contains("Recovery could not be verified"), "{error}");
    assert!(!fixture.note.exists());
    assert_eq!(
        fs::metadata(expected_location).unwrap().ino(),
        fixture.selected.identity.inode
    );
    let stage = fs::read_dir(fixture.note.parent().unwrap())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read_to_string(stage.join("selected")).unwrap(),
        "unrelated"
    );
}

#[test]
fn edit_never_clobbers_a_replacement_after_the_selected_file_moves() {
    let fixture = DisposableVault::new();
    let note = fixture.note.clone();
    at("after-isolate", move || fs::write(note, CONTENT).unwrap());
    let error = fixture.vault.flag(&fixture.selected, "read").unwrap_err();
    assert!(error.contains("filename already exists"), "{error}");
    fixture.assert_recovery(&error);
    assert_ne!(
        fs::metadata(&fixture.note).unwrap().ino(),
        fixture.selected.identity.inode
    );
    assert_eq!(fixture.vault.scan().unwrap().len(), 1);
}

#[test]
fn replacing_the_staging_directory_name_cannot_redirect_an_edit() {
    let fixture = DisposableVault::new();
    let parent = fixture.note.parent().unwrap().to_path_buf();
    let parked = fixture.root.join("parked-staging");
    let moved_stage = parked.clone();
    at("after-isolate", move || {
        let [stage] = fs::read_dir(parent)
            .unwrap()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let stage = stage.unwrap().path();
        fs::rename(&stage, parked).unwrap();
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("selected"), "Decoy").unwrap();
    });
    fixture.vault.flag(&fixture.selected, "read").unwrap();
    assert!(fs::read_to_string(&fixture.note)
        .unwrap()
        .contains("read: true"));
    assert_eq!(fs::read_dir(moved_stage).unwrap().count(), 0);
    let decoys = fs::read_dir(fixture.note.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    let [decoy] = decoys.as_slice() else {
        panic!("Expected one decoy directory")
    };
    assert_eq!(fs::read_to_string(decoy.join("selected")).unwrap(), "Decoy");
}

#[test]
fn post_publish_same_byte_replacement_cannot_be_reported_as_an_edit() {
    let fixture = DisposableVault::new();
    let note = fixture.note.clone();
    at("after-publish", move || {
        replace_with_same_bytes(&note);
    });
    let error = fixture.vault.flag(&fixture.selected, "read").unwrap_err();
    assert!(
        error.contains("Could not verify the published bookmark"),
        "{error}"
    );
    fixture.assert_recovery(&error);
    assert!(fs::read_to_string(&fixture.note)
        .unwrap()
        .contains("read: true"));
}

#[test]
fn trash_destination_replacement_restores_and_verifies_the_original() {
    let fixture = DisposableVault::new();
    let trash = fixture.root.join(".trash");
    at("after-transfer", move || {
        let [trashed] = fs::read_dir(trash)
            .unwrap()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        replace_with_same_bytes(&trashed.unwrap().path());
    });
    let error = fixture.vault.trash(&fixture.selected).unwrap_err();
    assert!(
        error.contains("Selected bookmark restored and verified"),
        "{error}"
    );
    assert_eq!(
        fs::metadata(&fixture.note).unwrap().ino(),
        fixture.selected.identity.inode
    );
    assert_eq!(fs::metadata(&fixture.note).unwrap().nlink(), 1);
    assert_eq!(fs::read_to_string(&fixture.note).unwrap(), CONTENT);
    assert_eq!(
        fs::read_dir(fixture.root.join(".trash")).unwrap().count(),
        1
    );
}

#[test]
fn trash_conflict_at_both_filenames_preserves_the_verified_original_in_staging() {
    let fixture = DisposableVault::new();
    let trash = fixture.root.join(".trash");
    let note = fixture.note.clone();
    at("after-transfer", move || {
        let [trashed] = fs::read_dir(trash)
            .unwrap()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        replace_with_same_bytes(&trashed.unwrap().path());
        fs::write(note, CONTENT).unwrap();
    });
    let error = fixture.vault.trash(&fixture.selected).unwrap_err();
    fixture.assert_recovery(&error);
    assert_ne!(
        fs::metadata(&fixture.note).unwrap().ino(),
        fixture.selected.identity.inode
    );
}
