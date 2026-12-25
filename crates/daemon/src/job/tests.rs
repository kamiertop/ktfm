use std::process::Command;

use super::*;

#[test]
fn fill_rechecks_sources_and_destination_and_never_overwrites() -> io::Result<()> {
    use std::fs;
    let root = tempfile::tempdir()?;
    let directory = root.path().join("out");
    fs::create_dir(&directory)?;
    let destination = FileIdentity::read(&directory)?;
    let mut sources = Vec::new();
    for name in ["changed", "already", "ok"] {
        let path = root.path().join(name);
        fs::write(&path, "source")?;
        let id = FileIdentity::read(&path)?;
        sources.push((path, id));
    }
    let job = || FileJob::Fill {
        sources: sources.clone().into(),
        directory: directory.clone(),
        destination,
    };
    fs::remove_file(&sources[0].0)?;
    fs::create_dir(&sources[0].0)?;
    fs::write(sources[0].0.join("child"), "child")?;
    fs::write(directory.join("already"), "existing")?;
    let outcome = job().run();
    assert_eq!(outcome.items.len(), 3);
    assert!(outcome.items[0].result.is_err());
    assert_eq!(
        outcome.items[1].result.as_ref().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(outcome.changed_items().count(), 1);
    assert_eq!(outcome.undo.len(), 1);
    assert!(!directory.join("changed").exists());
    assert_eq!(fs::read_to_string(directory.join("already"))?, "existing");
    assert_eq!(fs::read_to_string(directory.join("ok"))?, "source");
    fs::rename(&directory, root.path().join("old"))?;
    fs::create_dir(&directory)?;
    let replaced = job().run();
    assert!(replaced.items.iter().all(|i| i.result.is_err()));
    assert_eq!(fs::read_dir(directory)?.count(), 0);
    Ok(())
}
#[test]
fn cancelling_a_move_stops_before_the_next_item_and_records_completed_items() {
    let control = archive::JobControl::default();
    let entries = ["first", "second"];
    let items = transfer_items(&entries, &control, |source, _| {
        control.cancel();
        ItemResult {
            source: Some(PathBuf::from(source)),
            target: None,
            result: Ok(()),
        }
    });
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].source.as_deref(), Some(Path::new("first")));
    assert_eq!(control.progress(), Some((1_000, 2_000)));
}

#[test]
fn item_batch_records_current_result_and_stops_before_next_item() {
    let control = archive::JobControl::default();
    let results = run_item_batch(vec!["first", "second"], &control, |path| {
        control.cancel();
        ItemResult {
            source: Some(path.into()),
            target: None,
            result: Ok(()),
        }
    });
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].source.as_deref(), Some(Path::new("first")));
    assert_eq!(control.progress(), Some((1, 2)));
}

#[test]
fn cancelled_fallback_does_not_delete_the_confirmed_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("keep");
    std::fs::write(&path, "保留")?;
    let failure = TrashFailure {
        path: path.clone(),
        error: io::ErrorKind::Unsupported.into(),
        identity: Some(FileIdentity::read(&path)?),
    };
    let control = archive::JobControl::default();
    control.cancel();
    assert!(failure.delete(&control).is_none());
    assert_eq!(std::fs::read_to_string(path)?, "保留");
    Ok(())
}

#[test]
fn trash_failure_can_delete_a_directory_without_following_links() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = root.path().join("failed");
    let outside = root.path().join("keep");
    std::fs::create_dir(&folder)?;
    std::fs::write(&outside, "保留")?;
    std::fs::write(folder.join("child"), "删除")?;
    std::os::unix::fs::symlink(&outside, folder.join("link"))?;
    let attempt = TrashFailure {
        identity: Some(FileIdentity::read(&folder)?),
        path: folder.clone(),
        error: io::ErrorKind::Unsupported.into(),
    };
    attempt
        .delete(&archive::JobControl::default())
        .unwrap()
        .result?;
    assert!(!folder.exists());
    assert_eq!(std::fs::read_to_string(outside)?, "保留");
    Ok(())
}

#[test]
fn trash_failure_cannot_delete_a_replacement_created_while_waiting() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("failed");
    std::fs::write(&path, "原文件")?;
    let attempt = TrashFailure {
        identity: Some(FileIdentity::read(&path)?),
        path: path.clone(),
        error: io::ErrorKind::Unsupported.into(),
    };
    std::fs::rename(&path, root.path().join("original"))?;
    std::fs::write(&path, "替换文件")?;
    assert!(
        attempt
            .delete(&archive::JobControl::default())
            .unwrap()
            .result
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(path)?, "替换文件");
    Ok(())
}

#[test]
fn permanent_delete_removes_only_targets_still_matching_the_confirmation() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let unchanged = root.path().join("unchanged");
    let replaced = root.path().join("replaced");
    std::fs::write(&unchanged, "删除")?;
    std::fs::write(&replaced, "原文件")?;
    let targets = vec![
        PermanentDeleteTarget::capture(unchanged.clone()),
        PermanentDeleteTarget::capture(replaced.clone()),
    ];
    std::fs::rename(&replaced, root.path().join("original"))?;
    std::fs::write(&replaced, "替换文件")?;

    let result = FileJob::DeletePermanently(targets).run();
    assert_eq!(result.kind, JobKind::DeletePermanently);
    assert!(result.items[0].result.is_ok());
    assert!(result.items[1].result.is_err());
    assert!(!unchanged.exists());
    assert_eq!(std::fs::read_to_string(replaced)?, "替换文件");
    Ok(())
}

#[test]
fn trash_transfer_keeps_metadata_until_a_move_succeeds() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", "job::tests::trash_transfer_fixture"])
        .env("XDG_DATA_HOME", root.path())
        .env("KTFM_TRASH_TRANSFER_FIXTURE", root.path())
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    Ok(())
}

#[test]
fn trash_transfer_fixture() -> io::Result<()> {
    use std::fs;

    let Some(root) = std::env::var_os("KTFM_TRASH_TRANSFER_FIXTURE").map(PathBuf::from) else {
        return Ok(());
    };
    let files = root.join("Trash/files");
    let info = root.join("Trash/info");
    let directory = root.join("destination");
    for path in [&files, &info, &directory] {
        fs::create_dir_all(path)?;
    }
    let first = files.join("stored-first");
    let second = files.join("stored-folder");
    let child = second.join("child.txt");
    fs::write(&first, "first")?;
    fs::create_dir(&second)?;
    fs::write(&child, "child")?;
    let first_info = info.join("stored-first.trashinfo");
    let second_info = info.join("stored-folder.trashinfo");
    fs::write(&first_info, "[Trash Info]\nPath=first.txt\n")?;
    fs::write(&second_info, "[Trash Info]\nPath=folder\n")?;
    let source = |path: &Path, name: &str| -> io::Result<TrashItem> {
        Ok(TrashItem {
            path: path.to_owned(),
            original_path: Some(root.join(name)),
            identity: Some(FileIdentity::read(path)?),
        })
    };
    let first_source = source(&first, "first.txt")?;
    let run = |sources: Vec<TrashItem>, mode| {
        FileJob::TransferFromTrash {
            sources: sources.into(),
            directory: directory.clone(),
            mode,
        }
        .run()
        .items
    };
    let mut copied = run(vec![first_source.clone()], TransferMode::Copy);
    copied.remove(0).result?;
    assert!(first.is_file() && first_info.is_file());
    assert_eq!(fs::read_to_string(directory.join("first.txt"))?, "first");

    let results = run(
        vec![first_source.clone(), source(&child, "child.txt")?],
        TransferMode::Move,
    );
    let [failed, moved] = results.as_slice() else {
        panic!("批量传输应返回两项结果");
    };
    assert_eq!(
        failed.result.as_ref().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert!(moved.result.is_ok());
    assert!(first.is_file() && first_info.is_file());
    assert!(!child.exists() && second_info.is_file());

    let moved = run(vec![source(&first, "renamed.txt")?], TransferMode::Move);
    assert!(moved[0].result.is_ok());
    assert!(!first.exists() && !first_info.exists());
    fs::write(&first, "replacement")?;
    let stale = run(vec![first_source.clone()], TransferMode::Move);
    assert!(stale[0].result.is_err());
    fs::write(&first_info, "[Trash Info]\nPath=first.txt\n")?;
    for job in [
        FileJob::RestoreTrash(vec![first_source.clone()]),
        FileJob::DeleteFromTrash(vec![first_source.clone()]),
        FileJob::EmptyTrash(vec![first_source]),
    ] {
        let result = job.run();
        assert!(result.items[0].result.is_err());
        assert_eq!(fs::read_to_string(&first)?, "replacement");
        assert!(first_info.exists());
    }

    let confirmed = source(&first, "first.txt")?;
    fs::write(&first_info, "[Trash Info]\nPath=changed.txt\n")?;
    let restore = FileJob::RestoreTrash(vec![confirmed.clone()]).run();
    assert!(restore.items[0].result.is_err());
    assert!(!root.join("changed.txt").exists());
    assert!(first.exists());

    let later = files.join("later");
    fs::write(&later, "later")?;
    let removed = FileJob::EmptyTrash(vec![confirmed]).run();
    assert!(removed.items[0].result.is_ok());
    assert!(!first.exists() && !first_info.exists());
    assert_eq!(fs::read_to_string(later)?, "later");
    Ok(())
}

#[test]
fn copy_in_place_keeps_the_extension_and_reports_each_duplicate() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("报告.txt");
    std::fs::write(&source, "原文件")?;

    for name in ["报告（副本）.txt", "报告（副本 2）.txt"] {
        let outcome = FileJob::Transfer {
            sources: [source.clone()].into(),
            directory: root.path().to_owned(),
            mode: TransferMode::Copy,
            duplicate_on_same_directory_paste: true,
        }
        .run();
        let item = outcome.items.into_iter().next().unwrap();
        item.result?;
        let target = root.path().join(name);
        assert_eq!(item.target.as_ref(), Some(&target));
        assert_eq!(std::fs::read_to_string(target)?, "原文件");
    }
    assert_eq!(std::fs::read_to_string(source)?, "原文件");
    Ok(())
}

#[test]
fn copy_can_skip_items_already_in_the_destination() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let directory = root.path().join("destination");
    std::fs::create_dir(&directory)?;
    let already_there = directory.join("original.txt");
    let outside = root.path().join("outside.txt");
    std::fs::write(&already_there, "原文件")?;
    std::fs::write(&outside, "来自其他目录")?;

    let outcome = FileJob::Transfer {
        sources: [already_there.clone(), outside].into(),
        directory: directory.clone(),
        mode: TransferMode::Copy,
        duplicate_on_same_directory_paste: false,
    }
    .run();

    let [skipped, copied] = outcome.items.as_slice() else {
        panic!("每个源路径都应该有执行结果");
    };
    assert!(skipped.result.is_ok());
    assert!(skipped.target.is_none());
    assert_eq!(std::fs::read_to_string(already_there)?, "原文件");
    assert!(!directory.join("original（副本）.txt").exists());
    assert!(copied.result.is_ok());
    assert_eq!(
        std::fs::read_to_string(directory.join("outside.txt"))?,
        "来自其他目录"
    );
    Ok(())
}

#[test]
fn cut_reports_each_source_and_preserves_existing_targets() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let directory = root.path().join("destination");
    std::fs::create_dir(&directory)?;
    let moved = root.path().join("moved");
    let blocked = root.path().join("blocked");
    let existing = directory.join("blocked");
    std::fs::write(&moved, "move me")?;
    std::fs::write(&blocked, "keep me")?;
    std::fs::write(&existing, "keep the destination too")?;

    let outcome = FileJob::Transfer {
        sources: [blocked.clone(), moved.clone()].into(),
        directory: directory.clone(),
        mode: TransferMode::Move,
        duplicate_on_same_directory_paste: true,
    }
    .run();

    let [failure, success] = outcome.items.as_slice() else {
        panic!("每个源路径都应该有执行结果");
    };
    assert_eq!(failure.source.as_ref(), Some(&blocked));
    assert_eq!(failure.target.as_ref(), Some(&existing));
    assert_eq!(
        failure.result.as_ref().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(success.source.as_ref(), Some(&moved));
    assert!(success.result.is_ok());
    assert!(!moved.exists());
    assert_eq!(std::fs::read_to_string(directory.join("moved"))?, "move me");
    assert_eq!(std::fs::read_to_string(blocked)?, "keep me");
    assert_eq!(
        std::fs::read_to_string(existing)?,
        "keep the destination too"
    );
    Ok(())
}
