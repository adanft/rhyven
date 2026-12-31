use super::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::os::unix::fs::symlink;

/// A folder of its own, and a trash that is nobody's.
struct Bench {
    root: PathBuf,
    answers: VecDeque<(Answer, bool)>,
    asked: Vec<Conflict>,
    /// Cancels once this much has been copied.
    cancel_at: Option<u64>,
    copied: u64,
    /// Cancels once it has been asked this many times.
    patience: Option<Cell<usize>>,
    trash_works: bool,
    trashed: usize,
}

impl Bench {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("rhyven-ops-{name}-{}", std::process::id()));
        remove_staged(&root);
        fs::create_dir_all(root.join("trash")).unwrap();
        fs::create_dir(root.join("into")).unwrap();
        Self {
            root,
            answers: VecDeque::new(),
            asked: Vec::new(),
            cancel_at: None,
            copied: 0,
            patience: None,
            trash_works: true,
            trashed: 0,
        }
    }

    fn at(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    fn write(&self, path: &str, contents: &str) -> PathBuf {
        let path = self.at(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }

    fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.at(path)).ok()
    }

    fn answering(mut self, answers: &[(Answer, bool)]) -> Self {
        self.answers = answers.iter().copied().collect();
        self
    }

    fn copy(&mut self, sources: &[&str]) -> Outcome {
        let sources = sources.iter().map(|source| self.at(source)).collect();
        let into = self.at("into");
        perform(Request::Copy { sources, into }, self)
    }

    fn moved(&mut self, sources: &[&str]) -> Outcome {
        let sources = sources.iter().map(|source| self.at(source)).collect();
        let into = self.at("into");
        perform(Request::Move { sources, into }, self)
    }

    /// Everything under the bench but the trash, so a test can say that nothing else changed.
    fn everything(&self) -> Vec<String> {
        fn walk(root: &Path, at: &Path, found: &mut Vec<String>) {
            for entry in fs::read_dir(at).into_iter().flatten().flatten() {
                let path = entry.path();
                let name = path.strip_prefix(root).unwrap().display().to_string();
                if name == "trash" {
                    continue;
                }
                let metadata = fs::symlink_metadata(&path).unwrap();
                found.push(if metadata.is_file() {
                    format!("{name}={}", fs::read_to_string(&path).unwrap_or_default())
                } else {
                    name
                });
                if metadata.is_dir() {
                    walk(root, &path, found);
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.root, &self.root, &mut found);
        found.sort();
        found
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        remove_staged(&self.root);
    }
}

impl Host for Bench {
    fn trash(&mut self, path: &Path) -> Result<Option<Trashed>, Reason> {
        if !self.trash_works {
            return Err(Reason::NoTrash);
        }
        self.trashed += 1;
        let file = self.at(&format!("trash/{}", self.trashed));
        fs::rename(path, &file)?;
        Ok(Some(Trashed::for_test(path, &file)))
    }

    fn ask(&mut self, conflict: Conflict) -> (Answer, bool) {
        self.asked.push(conflict);
        self.answers
            .pop_front()
            .expect("a question nobody expected")
    }

    fn progress(&mut self, progress: Progress) {
        self.copied = progress.done;
    }

    fn cancelled(&self) -> bool {
        let tired = self.patience.as_ref().is_some_and(|left| {
            left.set(left.get().saturating_sub(1));
            left.get() == 0
        });
        tired || self.cancel_at.is_some_and(|limit| self.copied >= limit)
    }
}

fn problems(outcome: &Outcome) -> Vec<(&str, &Reason)> {
    outcome
        .problems
        .iter()
        .map(|problem| (problem.name.as_str(), &problem.reason))
        .collect()
}

#[test]
fn a_copy_is_whole_and_keeps_links_dates_and_permissions() {
    let mut bench = Bench::new("copy");
    let script = bench.write("from/run.sh", "echo");
    fs::set_permissions(&script, Permissions::from_mode(0o750)).unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    File::options()
        .write(true)
        .open(&script)
        .unwrap()
        .set_modified(old)
        .unwrap();
    bench.write("from/deep/er/note", "hello");
    symlink("nowhere", bench.at("from/broken")).unwrap();
    symlink("deep", bench.at("from/link")).unwrap();
    fs::set_permissions(bench.at("from/deep/er"), Permissions::from_mode(0o555)).unwrap();

    let outcome = bench.copy(&["from"]);

    assert_eq!(problems(&outcome), []);
    assert_eq!(outcome.made, [bench.at("into/from")]);
    assert_eq!(
        bench.read("into/from/deep/er/note").as_deref(),
        Some("hello")
    );
    let copied = fs::metadata(bench.at("into/from/run.sh")).unwrap();
    assert_eq!(copied.permissions().mode() & 0o777, 0o750);
    assert_eq!(copied.modified().unwrap(), old);
    assert_eq!(
        fs::read_link(bench.at("into/from/broken")).unwrap(),
        Path::new("nowhere")
    );
    assert_eq!(
        fs::read_link(bench.at("into/from/link")).unwrap(),
        Path::new("deep")
    );
    assert!(bench.at("from/deep/er/note").exists());
}

#[test]
fn nothing_is_overwritten_and_what_was_replaced_can_come_back() {
    let mut bench = Bench::new("replace").answering(&[(Answer::Replace, false)]);
    bench.write("a.txt", "new");
    bench.write("into/a.txt", "old");
    let before = bench.everything();

    let outcome = bench.copy(&["a.txt"]);
    assert_eq!(bench.read("into/a.txt").as_deref(), Some("new"));
    assert_eq!(bench.read("trash/1").as_deref(), Some("old"));
    assert_eq!(
        bench.asked,
        [Conflict {
            name: "a.txt".into(),
            more: false,
            folders: false,
        }]
    );

    let undone = perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(problems(&undone), []);
    assert!(undone.reversal.is_empty());
    assert_eq!(bench.everything(), before);
}

#[test]
fn where_there_is_no_trash_nothing_is_replaced_or_removed() {
    let mut bench = Bench::new("no-trash").answering(&[(Answer::Replace, false); 2]);
    bench.trash_works = false;
    let file = bench.write("a.txt", "new");
    bench.write("into/a.txt", "old");
    let before = bench.everything();

    assert_eq!(
        problems(&bench.copy(&["a.txt"])),
        [("a.txt", &Reason::NoTrash)]
    );
    assert_eq!(
        problems(&bench.moved(&["a.txt"])),
        [("a.txt", &Reason::NoTrash)]
    );
    let outcome = perform(Request::Trash { paths: vec![file] }, &mut bench);
    assert_eq!(problems(&outcome), [("a.txt", &Reason::NoTrash)]);
    assert_eq!(bench.everything(), before);
}

#[test]
fn each_answer_does_what_it_says_and_one_can_stand_for_the_rest() {
    let mut bench =
        Bench::new("answers").answering(&[(Answer::Skip, false), (Answer::KeepBoth, true)]);
    for name in ["a.txt", "b.tar.gz", "c"] {
        bench.write(name, "new");
        bench.write(&format!("into/{name}"), "old");
    }
    let outcome = bench.copy(&["a.txt", "b.tar.gz", "c"]);
    assert_eq!(bench.asked.len(), 2, "the last was settled already");
    assert!(bench.asked[0].more);
    assert_eq!(
        outcome.made,
        [bench.at("into/b (2).tar.gz"), bench.at("into/c (2)")]
    );
    for name in ["a.txt", "b.tar.gz", "c"] {
        assert_eq!(bench.read(&format!("into/{name}")).as_deref(), Some("old"));
    }

    let mut bench = Bench::new("stop").answering(&[(Answer::Stop, false)]);
    for name in ["a", "b"] {
        bench.write(name, "new");
    }
    bench.write("into/a", "old");
    let outcome = bench.moved(&["a", "b"]);
    assert_eq!((outcome.made.len(), outcome.problems.len()), (0, 0));
    assert!(bench.at("b").exists());
}

#[test]
fn a_cancelled_copy_leaves_no_trace() {
    let mut bench = Bench::new("cancel");
    for index in 0..5 {
        bench.write(&format!("from/{index}"), "0123456789");
    }
    fs::create_dir(bench.at("from/sealed")).unwrap();
    fs::write(bench.at("from/sealed/x"), "0123456789").unwrap();
    fs::set_permissions(bench.at("from/sealed"), Permissions::from_mode(0o555)).unwrap();
    let before = bench.everything();
    for limit in [1, 25, 55] {
        bench.cancel_at = Some(limit);
        bench.copied = 0;
        let outcome = bench.copy(&["from"]);
        assert_eq!(outcome, Outcome::default(), "at {limit}");
        assert_eq!(bench.everything(), before, "at {limit}");
    }
}

#[test]
fn a_folder_with_nothing_to_copy_in_it_can_be_cancelled_too() {
    let mut bench = Bench::new("cancel-folders");
    for index in 0..20 {
        fs::create_dir_all(bench.at(&format!("from/{index}"))).unwrap();
    }
    let before = bench.everything();
    bench.patience = Some(Cell::new(8));
    assert_eq!(bench.copy(&["from"]), Outcome::default());
    assert_eq!(bench.everything(), before);
}

#[test]
fn undoing_a_copy_keeps_it_in_the_trash_and_without_one_keeps_it_where_it_is() {
    let mut bench = Bench::new("undo-copy");
    bench.write("a.txt", "a");
    let outcome = bench.copy(&["a.txt"]);
    // Worked on since: undoing must not be what loses it.
    bench.write("into/a.txt", "a day of work");

    bench.trash_works = false;
    let undone = perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(problems(&undone), [("a.txt", &Reason::NoTrash)]);
    assert_eq!(bench.read("into/a.txt").as_deref(), Some("a day of work"));

    bench.trash_works = true;
    let undone = perform(Request::Undo(undone.reversal), &mut bench);
    assert_eq!(problems(&undone), []);
    assert!(!bench.at("into/a.txt").exists());
    assert_eq!(bench.read("trash/1").as_deref(), Some("a day of work"));
}

#[test]
fn a_folder_cannot_go_into_itself_or_replace_the_one_it_is_in() {
    let mut bench = Bench::new("itself").answering(&[(Answer::Replace, false); 2]);
    bench.write("into/sub/x", "x");
    // `into` holds a folder of the same name as something further down inside it.
    bench.write("into/same/same", "inner");
    let before = bench.everything();
    for moving in [false, true] {
        let (into, source) = (bench.at("into/sub"), bench.at("into"));
        let sources = vec![source];
        let request = if moving {
            Request::Move { sources, into }
        } else {
            Request::Copy { sources, into }
        };
        assert_eq!(
            problems(&perform(request, &mut bench)),
            [("into", &Reason::IntoItself)]
        );
    }
    assert_eq!(
        problems(&bench.moved(&["into/same/same"])),
        [("same", &Reason::IntoItself)]
    );
    assert_eq!(
        problems(&bench.copy(&["into/same/same"])),
        [("same", &Reason::IntoItself)]
    );
    assert_eq!(bench.everything(), before);
}

#[test]
fn a_folder_reached_through_a_link_is_still_itself() {
    let mut bench = Bench::new("link-itself");
    bench.write("into/sub/x", "x");
    symlink(bench.at("into"), bench.at("alias")).unwrap();
    let request = Request::Move {
        sources: vec![bench.at("into")],
        into: bench.at("alias/sub"),
    };
    assert_eq!(
        problems(&perform(request, &mut bench)),
        [("into", &Reason::IntoItself)]
    );
    // The link itself is a small thing of its own, and goes wherever it is put.
    let outcome = bench.moved(&["alias"]);
    assert_eq!(problems(&outcome), []);
    assert!(
        fs::symlink_metadata(bench.at("into/alias"))
            .unwrap()
            .is_symlink()
    );
    assert!(bench.at("into/sub/x").exists());
}

#[test]
fn pasting_beside_the_original_makes_another_and_moving_there_does_nothing() {
    let mut bench = Bench::new("beside");
    bench.write("into/a.txt", "a");
    let outcome = bench.copy(&["into/a.txt"]);
    assert_eq!(outcome.made, [bench.at("into/a (2).txt")]);
    assert_eq!(bench.moved(&["into/a.txt"]), Outcome::default());
    assert!(bench.asked.is_empty());
}

#[test]
fn a_move_can_be_undone_unless_something_took_the_place() {
    let mut bench = Bench::new("move");
    bench.write("a.txt", "a");
    bench.write("folder/b", "b");
    let before = bench.everything();
    let outcome = bench.moved(&["a.txt", "folder"]);
    assert_eq!(bench.read("into/folder/b").as_deref(), Some("b"));
    assert!(!bench.at("a.txt").exists());

    bench.write("a.txt", "somebody else's");
    let undone = perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(problems(&undone), [("a.txt", &Reason::Exists)]);
    assert_eq!(bench.read("a.txt").as_deref(), Some("somebody else's"));
    assert!(bench.at("folder/b").exists(), "the rest went back");

    fs::remove_file(bench.at("a.txt")).unwrap();
    let undone = perform(Request::Undo(undone.reversal), &mut bench);
    assert!(undone.reversal.is_empty());
    assert_eq!(bench.everything(), before);
}

/// The way a move goes when a rename will not do. The memory disk stands in for another one; on a
/// machine where it is the same one there is nothing to show.
#[test]
fn moving_to_another_disk_takes_the_original_only_when_it_is_all_there() {
    let mut bench = Bench::new("other-disk");
    let other = PathBuf::from(format!("/dev/shm/rhyven-ops-{}", std::process::id()));
    fs::create_dir_all(&other).unwrap();
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
    let from = here.join(format!("rhyven-ops-{}", std::process::id()));
    remove_staged(&from);
    fs::create_dir_all(from.join("deep")).unwrap();
    fs::write(from.join("deep/x"), "x").unwrap();
    symlink("deep", from.join("link")).unwrap();
    let there = other.join(from.file_name().unwrap());
    if crosses_devices(&fs::metadata(&from).unwrap(), &other) {
        // Cancelled part way: still here, and nothing there.
        bench.cancel_at = Some(1);
        let request = Request::Move {
            sources: vec![from.clone()],
            into: other.clone(),
        };
        assert_eq!(perform(request.clone(), &mut bench), Outcome::default());
        assert!(from.join("deep/x").exists());
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);

        bench.cancel_at = None;

        // Something in it that cannot go: then none of it does.
        let socket = from.join("deep/socket");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let outcome = perform(request.clone(), &mut bench);
        assert_eq!(outcome.problems.len(), 1);
        assert_eq!(outcome.problems[0].reason, Reason::Special);
        assert!(outcome.made.is_empty() && from.join("deep/x").exists());
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
        drop(listener);
        fs::remove_file(socket).unwrap();

        let outcome = perform(request, &mut bench);
        assert_eq!(problems(&outcome), []);
        assert!(!is_there(&from));
        assert_eq!(fs::read_to_string(there.join("deep/x")).unwrap(), "x");
        assert_eq!(
            fs::read_link(there.join("link")).unwrap(),
            Path::new("deep")
        );

        let undone = perform(Request::Undo(outcome.reversal), &mut bench);
        assert_eq!(problems(&undone), []);
        assert!(!is_there(&there) && from.join("deep/x").exists());
    }
    remove_staged(&from);
    remove_staged(&other);
}

#[test]
fn an_original_that_changed_or_gained_something_keeps_it() {
    let bench = Bench::new("changed");
    bench.write("from/same", "same");
    bench.write("from/edited", "before");
    let mut copied = Vec::new();
    for name in ["from", "from/same", "from/edited"] {
        let path = bench.at(name);
        let metadata = fs::symlink_metadata(&path).unwrap();
        copied.push(Copied {
            directory: metadata.is_dir(),
            stamp: stamp(&metadata),
            path,
        });
    }
    bench.write("from/edited", "after the copy");
    bench.write("from/late", "arrived later");
    assert!(!remove_copied(&copied));
    assert_eq!(
        bench.everything(),
        [
            "from",
            "from/edited=after the copy",
            "from/late=arrived later",
            "into"
        ]
    );
}

#[test]
fn what_cannot_be_read_is_left_out_of_a_copy_and_reported() {
    let mut bench = Bench::new("unreadable");
    bench.write("from/ok", "ok");
    let socket = bench.at("from/socket");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let outcome = bench.copy(&["from"]);
    assert_eq!(problems(&outcome), [("socket", &Reason::Special)]);
    assert_eq!(bench.read("into/from/ok").as_deref(), Some("ok"));
    // Alone, there is nothing left to copy.
    let outcome = bench.copy(&["from/socket"]);
    assert_eq!(problems(&outcome), [("socket", &Reason::Special)]);
    assert!(outcome.made.is_empty());
}

#[test]
fn names_are_checked_and_never_taken_from_something_else() {
    let mut bench = Bench::new("names");
    let file = bench.write("a.txt", "a");
    bench.write("b.txt", "b");
    let before = bench.everything();
    for (name, reason) in [
        ("b.txt", Reason::Exists),
        ("", Reason::BadName),
        ("..", Reason::BadName),
        ("x/y", Reason::BadName),
    ] {
        let request = Request::Rename {
            path: file.clone(),
            name: name.into(),
        };
        assert_eq!(
            perform(request, &mut bench).problems[0].reason,
            reason,
            "{name:?}"
        );
        let request = Request::NewFolder {
            parent: bench.root.clone(),
            name: name.into(),
        };
        assert_eq!(
            perform(request, &mut bench).problems[0].reason,
            reason,
            "{name:?}"
        );
    }
    assert_eq!(bench.everything(), before);

    let request = Request::Rename {
        path: file,
        name: "A.txt".into(),
    };
    let outcome = perform(request, &mut bench);
    assert_eq!(outcome.made, [bench.at("A.txt")]);
    perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(bench.everything(), before);
}

#[test]
fn undoing_a_new_folder_leaves_it_once_something_is_in_it() {
    let mut bench = Bench::new("new-folder");
    let request = Request::NewFolder {
        parent: bench.root.clone(),
        name: "mine".into(),
    };
    let outcome = perform(request, &mut bench);
    bench.write("mine/work", "work");
    let undone = perform(Request::Undo(outcome.reversal.clone()), &mut bench);
    assert_eq!(problems(&undone), [("mine", &Reason::NotEmpty)]);
    assert_eq!(undone.reversal, outcome.reversal, "and can be tried again");
    assert_eq!(bench.read("mine/work").as_deref(), Some("work"));
}

#[test]
fn the_trash_gives_back_everything_it_was_given() {
    let mut bench = Bench::new("trash");
    let paths = vec![bench.write("a", "a"), bench.at("folder")];
    bench.write("folder/b", "b");
    let before = bench.everything();
    let outcome = perform(Request::Trash { paths }, &mut bench);
    assert_eq!(bench.everything(), ["into"]);
    let undone = perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(undone.made.len(), 2);
    assert_eq!(bench.everything(), before);
}

#[test]
fn the_worker_asks_waits_and_reports() {
    let bench = Bench::new("worker");
    bench.write("a.txt", "new");
    bench.write("into/a.txt", "old");
    let worker = OpsWorker::start().unwrap();
    worker.submit(Request::Copy {
        sources: vec![bench.at("a.txt")],
        into: bench.at("into"),
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut asked = 0;
    let outcome = loop {
        assert!(Instant::now() < deadline, "no outcome");
        let mut finished = None;
        for update in worker.drain() {
            match update {
                OpsUpdate::Conflict(conflict) => {
                    asked += 1;
                    assert_eq!(conflict.name, "a.txt");
                    worker.answer(Answer::KeepBoth, false);
                }
                OpsUpdate::Finished(outcome) => finished = Some(outcome),
                OpsUpdate::Progress(_) => {}
            }
        }
        if let Some(outcome) = finished {
            break outcome;
        }
        thread::sleep(Duration::from_millis(2));
    };
    assert_eq!((asked, outcome.made), (1, vec![bench.at("into/a (2).txt")]));

    // Closing while a question is open does not hang the thread or go ahead without an answer.
    worker.submit(Request::Move {
        sources: vec![bench.at("a.txt")],
        into: bench.at("into"),
    });
    thread::sleep(Duration::from_millis(50));
    worker.cancel();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !worker
        .drain()
        .iter()
        .any(|update| matches!(update, OpsUpdate::Finished(_)))
    {
        assert!(Instant::now() < deadline, "still waiting");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(bench.at("a.txt").exists());
}

/// Puts something in the bench's trash the way the desktop does, with a note.
fn trashed(bench: &Bench, name: &str, contents: &str, original: &str) -> Trashed {
    let folder = trash::Folder::for_test(bench.at("trash"));
    bench.write(&format!("trash/files/{name}"), contents);
    let note = format!("[Trash Info]\nPath={}\n", bench.at(original).display());
    bench.write(&format!("trash/info/{name}.trashinfo"), &note);
    folder.item(folder.files().join(name))
}

fn restore(bench: &mut Bench, items: Vec<Trashed>) -> Outcome {
    perform(Request::Restore { items }, bench)
}

#[test]
fn restoring_puts_a_thing_back_even_where_its_folder_is_gone_and_can_be_undone() {
    let mut bench = Bench::new("restore");
    let item = trashed(&bench, "a.2.txt", "a", "work/deep/a.txt");
    let outcome = restore(&mut bench, vec![item]);
    assert_eq!(problems(&outcome), []);
    assert_eq!(outcome.made, [bench.at("work/deep/a.txt")]);
    assert_eq!(bench.read("work/deep/a.txt").as_deref(), Some("a"));
    assert!(!bench.at("trash/files/a.2.txt").exists());
    assert!(!bench.at("trash/info/a.2.txt.trashinfo").exists());

    perform(Request::Undo(outcome.reversal), &mut bench);
    assert!(!bench.at("work/deep/a.txt").exists());
    assert_eq!(bench.read("trash/1").as_deref(), Some("a"), "in the trash");
}

#[test]
fn restoring_onto_a_taken_name_asks_and_loses_neither() {
    let mut bench = Bench::new("restore-taken").answering(&[
        (Answer::Skip, false),
        (Answer::KeepBoth, false),
        (Answer::Replace, false),
    ]);
    bench.write("a.txt", "new");
    let item = trashed(&bench, "a.txt", "old", "a.txt");
    restore(&mut bench, vec![item.clone()]);
    assert_eq!(bench.read("trash/files/a.txt").as_deref(), Some("old"));
    assert!(bench.at("trash/info/a.txt.trashinfo").exists(), "skipped");

    restore(&mut bench, vec![item]);
    assert_eq!(bench.read("a.txt").as_deref(), Some("new"));
    assert_eq!(bench.read("a (2).txt").as_deref(), Some("old"));

    let item = trashed(&bench, "a.txt", "older", "a.txt");
    restore(&mut bench, vec![item]);
    assert_eq!(bench.read("a.txt").as_deref(), Some("older"));
    assert_eq!(bench.read("trash/1").as_deref(), Some("new"));
}

#[test]
fn what_cannot_be_restored_says_why_and_stays() {
    let mut bench = Bench::new("restore-refused");
    let stray = trash::Folder::for_test(bench.at("trash"));
    bench.write("trash/files/stray", "s");
    let stray = stray.item(stray.files().join("stray"));
    let stale = trashed(&bench, "b.txt", "first", "b.txt");
    trashed(&bench, "b.txt", "second", "other.txt");
    let outcome = restore(&mut bench, vec![stray, stale]);
    assert_eq!(
        problems(&outcome),
        [("stray", &Reason::Unplaced), ("b.txt", &Reason::Missing)]
    );
    assert_eq!(bench.read("trash/files/stray").as_deref(), Some("s"));
    assert_eq!(bench.read("trash/files/b.txt").as_deref(), Some("second"));
    assert!(bench.everything().iter().all(|path| path == "into"));
}

#[test]
fn restoring_to_another_disk_copies_it_whole_before_it_leaves_the_trash() {
    let shared = Path::new("/dev/shm");
    let mut bench = Bench::new("restore-disk");
    let crosses = fs::metadata(shared)
        .is_ok_and(|shared| shared.dev() != fs::metadata(&bench.root).unwrap().dev());
    if !crosses {
        return;
    }
    let other = shared.join(format!("rhyven-ops-restore-{}", std::process::id()));
    remove_staged(&other);
    trashed(&bench, "folder/x", "x", "unused");
    let note = format!("[Trash Info]\nPath={}/folder\n", other.display());
    bench.write("trash/info/folder.trashinfo", &note);
    let folder = trash::Folder::for_test(bench.at("trash"));
    let item = folder.item(folder.files().join("folder"));

    bench.cancel_at = Some(1);
    let outcome = restore(&mut bench, vec![item.clone()]);
    assert_eq!(outcome, Outcome::default());
    assert!(bench.at("trash/files/folder/x").exists());
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);

    bench.cancel_at = None;
    let outcome = restore(&mut bench, vec![item]);
    assert_eq!(problems(&outcome), []);
    assert_eq!(fs::read_to_string(other.join("folder/x")).unwrap(), "x");
    assert!(!bench.at("trash/files/folder").exists());
    assert!(!bench.at("trash/info/folder.trashinfo").exists());
    remove_staged(&other);
}

#[test]
fn emptying_deletes_what_was_shown_and_nothing_it_leads_to() {
    let mut bench = Bench::new("empty");
    let precious = bench.write("precious/kept.txt", "kept");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(precious.parent().unwrap(), Permissions::from_mode(0o755)).unwrap();
    let items = vec![
        trashed(&bench, "a.txt", "a", "a.txt"),
        trashed(&bench, "locked/deep/b.txt", "b", "unused"),
    ];
    let folder = trash::Folder::for_test(bench.at("trash"));
    symlink(precious.parent().unwrap(), bench.at("trash/files/link")).unwrap();
    symlink(
        precious.parent().unwrap(),
        bench.at("trash/files/locked/link"),
    )
    .unwrap();
    for locked in ["trash/files/locked/deep", "trash/files/locked"] {
        fs::set_permissions(bench.at(locked), Permissions::from_mode(0o500)).unwrap();
    }
    let mut items: Vec<Trashed> = items.into_iter().take(1).collect();
    items.push(folder.item(folder.files().join("locked")));
    items.push(folder.item(folder.files().join("link")));
    // Arrived after the question was asked, one of them under a name that was asked about.
    trashed(&bench, "late.txt", "late", "late.txt");
    let replaced = trashed(&bench, "c.txt", "c", "c.txt");
    trashed(&bench, "c.txt", "another", "elsewhere/c.txt");
    items.push(replaced);

    let outcome = perform(Request::EmptyTrash { items }, &mut bench);
    assert_eq!(outcome, Outcome::default(), "and nothing to undo it with");
    assert_eq!(bench.copied, 4, "told how far along it was");
    let mut left: Vec<_> = fs::read_dir(bench.at("trash/files"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, ["c.txt", "late.txt"]);
    assert_eq!(bench.read("trash/files/c.txt").as_deref(), Some("another"));
    assert!(!bench.at("trash/info/a.txt.trashinfo").exists());
    assert_eq!(bench.read("precious/kept.txt").as_deref(), Some("kept"));
    assert_eq!(mode(&bench.at("precious")), 0o755, "not even unlocked");
}

#[test]
fn emptying_stops_between_two_things_when_told_to() {
    let mut bench = Bench::new("empty-stop");
    let items: Vec<Trashed> = ["1", "2", "3"]
        .into_iter()
        .map(|name| trashed(&bench, name, name, name))
        .collect();
    bench.cancel_at = Some(1);
    perform(Request::EmptyTrash { items }, &mut bench);
    assert!(!bench.at("trash/files/1").exists());
    assert!(bench.at("trash/files/2").exists() && bench.at("trash/info/2.trashinfo").exists());
}

#[test]
fn undoing_lets_go_of_what_has_left_the_trash() {
    let mut bench = Bench::new("undo-emptied");
    bench.write("a.txt", "a");
    let paths = vec![bench.at("a.txt")];
    let outcome = perform(Request::Trash { paths }, &mut bench);
    fs::remove_file(bench.at("trash/1")).unwrap();
    let undone = perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(problems(&undone), [("a.txt", &Reason::Missing)]);
    assert!(undone.reversal.is_empty(), "or it would be tried for ever");
}

#[test]
fn letting_go_moves_on_the_same_disk_and_copies_to_another() {
    let mut bench = Bench::new("drop");
    bench.write("a.txt", "a");
    let drop = |bench: &mut Bench, name: &str, into: PathBuf| {
        let sources = vec![bench.at(name)];
        perform(Request::Drop { sources, into }, bench)
    };
    let into = bench.at("into");
    let outcome = drop(&mut bench, "a.txt", into);
    assert_eq!(problems(&outcome), []);
    assert_eq!(bench.everything(), ["into", "into/a.txt=a"]);
    perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(bench.read("a.txt").as_deref(), Some("a"));

    let shared = Path::new("/dev/shm");
    let crosses = fs::metadata(shared)
        .is_ok_and(|shared| shared.dev() != fs::metadata(&bench.root).unwrap().dev());
    if !crosses {
        return;
    }
    let other = shared.join(format!("rhyven-ops-drop-{}", std::process::id()));
    remove_staged(&other);
    fs::create_dir(&other).unwrap();
    let outcome = drop(&mut bench, "a.txt", other.clone());
    assert_eq!(problems(&outcome), []);
    assert_eq!(bench.read("a.txt").as_deref(), Some("a"), "still here");
    assert_eq!(fs::read_to_string(other.join("a.txt")).unwrap(), "a");
    remove_staged(&other);
}

#[test]
fn permissions_change_only_what_they_say_and_come_back() {
    let mut bench = Bench::new("permit");
    let file = bench.write("run.sh", "x");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    fs::set_permissions(&file, Permissions::from_mode(0o4755)).unwrap();
    let permit = |bench: &mut Bench, path: &Path, permissions| {
        let path = path.to_owned();
        perform(Request::Permit { path, permissions }, bench)
    };
    let outcome = permit(&mut bench, &file, 0o7600);
    assert_eq!(mode(&file), 0o4600, "nothing but the nine bits");
    perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(mode(&file), 0o4755);

    let link = bench.at("link");
    symlink(&file, &link).unwrap();
    let outcome = permit(&mut bench, &link, 0o777);
    assert_eq!(problems(&outcome), [("link", &Reason::Special)]);
    assert_eq!(mode(&file), 0o4755, "nor what a link leads to");
}

/// Runs the real program, on archives made here.
fn archiver(arguments: &[&str], folder: &Path) {
    let status = std::process::Command::new("bsdtar")
        .args(arguments)
        .current_dir(folder)
        .env("LC_ALL", "C.UTF-8")
        .status()
        .expect("bsdtar, which this feature needs");
    assert!(status.success(), "{arguments:?}");
}

fn extract(bench: &mut Bench, archive: &str) -> Outcome {
    let (archives, into) = (vec![bench.at(archive)], bench.at("into"));
    perform(Request::Extract { archives, into }, bench)
}

#[test]
fn what_is_compressed_comes_back_whole_and_neither_takes_a_name() {
    let mut bench = Bench::new("archive");
    bench.write("work/-x ñ.txt", "odd");
    bench.write("work/@y", "at");
    bench.write("work/deep/z", "z");
    symlink("z", bench.at("work/deep/link")).unwrap();
    bench.write("into/both.zip", "taken");
    let sources = ["-x ñ.txt", "@y", "deep"].map(|name| bench.at("work").join(name));
    let request = Request::Compress {
        sources: sources.to_vec(),
        into: bench.at("into"),
        name: "both.zip".into(),
    };
    let outcome = perform(request, &mut bench);
    assert_eq!(problems(&outcome), []);
    assert_eq!(outcome.made, [bench.at("into/both (2).zip")]);
    assert_eq!(bench.read("into/both.zip").as_deref(), Some("taken"));

    // Several things go in a folder of the archive's name.
    let outcome = extract(&mut bench, "into/both (2).zip");
    assert_eq!(problems(&outcome), []);
    assert_eq!(outcome.made, [bench.at("into/both (2)")]);
    assert_eq!(bench.read("into/both (2)/-x ñ.txt").as_deref(), Some("odd"));
    assert_eq!(bench.read("into/both (2)/@y").as_deref(), Some("at"));
    let link = fs::read_link(bench.at("into/both (2)/deep/link")).unwrap();
    assert_eq!(link, Path::new("z"));
    perform(Request::Undo(outcome.reversal), &mut bench);
    assert!(!bench.at("into/both (2)").exists());

    // One thing is itself, under the next name that is free.
    archiver(
        &["-c", "-a", "-f", "one.tar.gz", "-C", "work", "deep"],
        &bench.root,
    );
    extract(&mut bench, "one.tar.gz");
    let outcome = extract(&mut bench, "one.tar.gz");
    assert_eq!(outcome.made, [bench.at("into/deep (2)")]);
    assert_eq!(bench.read("into/deep/z").as_deref(), Some("z"));
    let hidden = |path: &String| path.contains(PARTIAL_PREFIX);
    assert!(!bench.everything().iter().any(hidden));
}

#[test]
fn an_archive_writes_nowhere_but_in_its_own_folder() {
    let mut bench = Bench::new("archive-evil");
    bench.write("precious/kept", "kept");
    bench.write("work/owned", "owned");
    // One that climbs out, and one that goes out through a link it brings.
    archiver(
        &["-c", "-P", "-f", "../up.tar", "../work/owned"],
        &bench.at("work"),
    );
    symlink(bench.at("precious"), bench.at("work/way")).unwrap();
    archiver(&["-c", "-f", "../through.tar", "way"], &bench.at("work"));
    fs::remove_file(bench.at("work/way")).unwrap();
    bench.write("work/way/kept", "owned");
    archiver(
        &["-r", "-f", "../through.tar", "way/kept"],
        &bench.at("work"),
    );
    let before = bench.everything();
    for evil in ["up.tar", "through.tar"] {
        let outcome = extract(&mut bench, evil);
        assert_eq!(outcome.problems.len(), 1, "{evil}");
        assert!(outcome.made.is_empty());
        assert_eq!(bench.everything(), before, "{evil}: all of it or none");
    }
}

#[test]
fn an_archive_that_cannot_be_opened_says_why_and_leaves_nothing() {
    let mut bench = Bench::new("archive-bad");
    bench.write("bad.zip", "not one");
    bench.write("empty.zip", "");
    let before = bench.everything();
    let outcome = extract(&mut bench, "bad.zip");
    assert_eq!(problems(&outcome), [("bad.zip", &Reason::NotAnArchive)]);
    let outcome = extract(&mut bench, "empty.zip");
    assert_eq!(problems(&outcome), [("empty.zip", &Reason::Hollow)]);
    assert_eq!(bench.everything(), before);

    bench.write("work/a", &"a".repeat(3_000_000));
    archiver(&["-c", "-f", "big.tar", "work"], &bench.root);
    let before = bench.everything();
    bench.patience = Some(Cell::new(2));
    assert_eq!(
        extract(&mut bench, "big.tar"),
        Outcome::default(),
        "stopped"
    );
    bench.patience = Some(Cell::new(2));
    let request = Request::Compress {
        sources: vec![bench.at("work")],
        into: bench.at("into"),
        name: "work.zip".into(),
    };
    assert_eq!(perform(request, &mut bench), Outcome::default());
    assert_eq!(bench.everything(), before);
}

#[test]
fn two_folders_become_one_and_each_file_both_have_is_asked_about() {
    for moving in [false, true] {
        let name = if moving { "merge-move" } else { "merge-copy" };
        let mut bench = Bench::new(name).answering(&[
            (Answer::Merge, true),
            (Answer::Skip, false),
            (Answer::Replace, false),
        ]);
        bench.write("photos/a", "new a");
        bench.write("photos/b", "new b");
        bench.write("photos/c", "new c");
        bench.write("photos/trip/d", "new d");
        bench.write("into/photos/a", "old a");
        bench.write("into/photos/b", "old b");
        bench.write("into/photos/trip/e", "old e");
        let before = bench.everything();
        let outcome = if moving {
            bench.moved(&["photos"])
        } else {
            bench.copy(&["photos"])
        };
        assert_eq!(problems(&outcome), []);
        let asked: Vec<_> = bench
            .asked
            .iter()
            .map(|it| (&*it.name, it.folders))
            .collect();
        // The folder inside went by the answer given for all of them, which is not one for files.
        assert_eq!(asked, [("photos", true), ("a", false), ("b", false)]);
        assert!(bench.asked[1].more, "there was more to come");
        let there = |bench: &Bench, name: &str| bench.read(&format!("into/photos/{name}"));
        assert_eq!(there(&bench, "a").as_deref(), Some("old a"), "skipped");
        assert_eq!(there(&bench, "b").as_deref(), Some("new b"));
        assert_eq!(there(&bench, "c").as_deref(), Some("new c"));
        assert_eq!(there(&bench, "trip/d").as_deref(), Some("new d"));
        assert_eq!(there(&bench, "trip/e").as_deref(), Some("old e"));
        assert!(outcome.made.contains(&bench.at("into/photos")));
        // What was skipped stays, and what was emptied goes.
        assert_eq!(bench.read("photos/a").as_deref(), Some("new a"));
        assert_eq!(bench.at("photos/c").exists(), !moving);
        assert_eq!(bench.at("photos/trip").exists(), !moving);

        let undone = perform(Request::Undo(outcome.reversal), &mut bench);
        assert_eq!(problems(&undone), []);
        assert_eq!(bench.everything(), before, "moving: {moving}");
    }
}

#[test]
fn a_folder_moved_whole_into_another_is_gone_and_comes_back_as_it_was() {
    let mut bench = Bench::new("merge-whole").answering(&[(Answer::Merge, false)]);
    bench.write("photos/a", "a");
    fs::set_permissions(bench.at("photos"), Permissions::from_mode(0o750)).unwrap();
    bench.write("into/photos/b", "b");
    let outcome = bench.moved(&["photos"]);
    assert!(!bench.at("photos").exists());
    perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(bench.read("photos/a").as_deref(), Some("a"));
    assert!(!bench.at("into/photos/a").exists());
    let mode = fs::metadata(bench.at("photos"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o750);
}

#[test]
fn a_folder_and_a_file_of_one_name_are_never_merged() {
    let mut bench = Bench::new("merge-not").answering(&[(Answer::Skip, false); 2]);
    bench.write("x/inside", "x");
    bench.write("into/x", "a file");
    bench.copy(&["x"]);
    bench.write("real/y/inside", "y");
    symlink(bench.at("real/y"), bench.at("into/y")).unwrap();
    bench.write("y/other", "y");
    bench.copy(&["y"]);
    assert!(bench.asked.iter().all(|conflict| !conflict.folders));
    assert!(!bench.at("real/y/other").exists(), "nor through a link");
}

#[test]
fn stopping_half_way_through_a_merge_keeps_what_had_not_gone() {
    let mut bench =
        Bench::new("merge-stop").answering(&[(Answer::Merge, false), (Answer::Stop, false)]);
    bench.write("photos/a", "new a");
    bench.write("photos/b", "new b");
    bench.write("photos/c", "new c");
    bench.write("into/photos/b", "old b");
    let before = bench.everything();
    let outcome = bench.moved(&["photos"]);
    assert_eq!(bench.read("into/photos/a").as_deref(), Some("new a"));
    assert_eq!(bench.read("into/photos/b").as_deref(), Some("old b"));
    assert_eq!(bench.read("photos/c").as_deref(), Some("new c"));
    perform(Request::Undo(outcome.reversal), &mut bench);
    assert_eq!(bench.everything(), before);
}
