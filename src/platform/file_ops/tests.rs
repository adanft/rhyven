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
            more: false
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
