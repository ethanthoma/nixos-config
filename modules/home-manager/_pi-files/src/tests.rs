use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

#[test]
fn line_edits_agree_with_slice_reference() -> TestResult {
    for source in ["", "one", "one\n", "a\r\nb\r\n", "α\nβ\nγ", "\n\n\n"] {
        let lines: Vec<&str> = source.split_inclusive('\n').collect();
        for start in 0..=lines.len() {
            for replacement in ["", "new\n", "λ\r\n"] {
                if !replacement.is_empty() {
                    let changes = [Change::InsertBefore {
                        line: start as u32 + 1,
                        content: replacement.to_owned(),
                    }];
                    let expected = format!(
                        "{}{}{}",
                        lines[..start].concat(),
                        replacement,
                        lines[start..].concat()
                    );
                    assert_eq!(apply_changes(source, &changes)?, expected);
                }
                for end in start + 1..=lines.len() {
                    let changes = [Change::Replace {
                        start_line: start as u32 + 1,
                        end_line: end as u32,
                        content: replacement.to_owned(),
                    }];
                    let expected = format!(
                        "{}{}{}",
                        lines[..start].concat(),
                        replacement,
                        lines[end..].concat()
                    );
                    assert_eq!(apply_changes(source, &changes)?, expected);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn paginated_reads_reassemble_exact_bytes_and_complete_reads_refuse_truncation() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("data.json");
    let source = "{\r\n  \"λ\": [1,\r\n    2]\r\n}";
    fs::write(&path, source)?;
    let mut content = String::new();
    let mut offset = 1;
    loop {
        let Response::Read {
            content: chunk,
            next_line,
            complete,
            ..
        } = read_file(&path, ReadMode::Window, offset, 1, 32)?
        else {
            return Err("Expected read".into());
        };
        assert!(!complete);
        content.push_str(&chunk);
        match next_line {
            Some(next) => {
                assert!(next > offset);
                offset = next;
            }
            None => break,
        }
    }
    assert_eq!(content.as_bytes(), source.as_bytes());
    let Response::Read {
        content,
        complete,
        next_line,
        ..
    } = read_file(&path, ReadMode::Complete, 1, 1, 100)?
    else {
        return Err("Expected complete read".into());
    };
    assert_eq!(content, source);
    assert!(complete);
    assert_eq!(next_line, None);
    assert_eq!(
        read_file(&path, ReadMode::Complete, 1, 1, 8)
            .err()
            .ok_or("Expected refusal")?
            .error,
        "read_too_large"
    );
    let Response::Read {
        content, next_line, ..
    } = read_file(&path, ReadMode::Window, 5, 1, 100)?
    else {
        return Err("Expected EOF".into());
    };
    assert!(content.is_empty());
    assert_eq!(next_line, None);
    Ok(())
}

#[test]
fn invalid_batches_and_stale_revisions_never_publish() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source");
    fs::write(&path, "same\nsame\nlast")?;
    let original = snapshot(&path)?;
    let changes = [
        Change::Replace {
            start_line: 2,
            end_line: 2,
            content: "chosen\n".into(),
        },
        Change::Replace {
            start_line: 99,
            end_line: 99,
            content: "bad\n".into(),
        },
    ];
    assert_eq!(
        edit_file(&path, &original.revision, &changes)
            .err()
            .ok_or("Expected invalid range")?
            .error,
        "invalid_range"
    );
    assert_eq!(fs::read_to_string(&path)?, original.content);
    let overlapping = [
        Change::Replace {
            start_line: 1,
            end_line: 2,
            content: "x\n".into(),
        },
        Change::Replace {
            start_line: 2,
            end_line: 3,
            content: "y\n".into(),
        },
    ];
    assert_eq!(
        edit_file(&path, &original.revision, &overlapping)
            .err()
            .ok_or("Expected overlap")?
            .error,
        "overlapping_changes"
    );
    assert_eq!(fs::read_to_string(&path)?, original.content);
    fs::write(&path, "external\nexternal\nlast")?;
    assert_eq!(
        edit_file(&path, &original.revision, &changes[..1])
            .err()
            .ok_or("Expected stale revision")?
            .error,
        "stale_revision"
    );
    assert_eq!(fs::read_to_string(&path)?, "external\nexternal\nlast");
    assert_eq!(fs::read_dir(directory.path())?.count(), 1);
    Ok(())
}

#[test]
fn edits_select_duplicate_lines_preserve_modes_and_follow_symlinks() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source");
    let alias = directory.path().join("alias");
    fs::write(&path, "same\r\nsame\r\nlast")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o750))?;
    let attributes_supported = match xattr::set(&path, "user.pi-files-test", b"retained") {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::Unsupported => false,
        Err(error) => return Err(error.into()),
    };
    let metadata = fs::metadata(&path)?;
    symlink(&path, &alias)?;
    let original = snapshot(&alias)?;
    let changes = [Change::Replace {
        start_line: 2,
        end_line: 2,
        content: "chosen\r\n".into(),
    }];
    let Response::Edited {
        diff,
        revision,
        diff_complete,
        ..
    } = edit_file(&alias, &original.revision, &changes)?
    else {
        return Err("Expected edit".into());
    };
    assert_eq!(fs::read(&path)?, b"same\r\nchosen\r\nlast");
    assert!(fs::symlink_metadata(&alias)?.is_symlink());
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o750);
    if attributes_supported {
        assert_eq!(
            xattr::get(&path, "user.pi-files-test")?,
            Some(b"retained".to_vec())
        );
    }
    assert_eq!(fs::metadata(&path)?.uid(), metadata.uid());
    assert_eq!(fs::metadata(&path)?.gid(), metadata.gid());
    assert_eq!(revision, snapshot(&path)?.revision);
    assert!(diff.contains("+chosen"));
    assert!(diff_complete);
    Ok(())
}

#[test]
fn create_never_clobbers_and_hardlinks_and_locks_are_respected() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source");
    create_file(&path, "original\n")?;
    assert_eq!(
        create_file(&path, "overwrite")
            .err()
            .ok_or("Expected conflict")?
            .error,
        "file_exists"
    );
    let original = snapshot(&path)?;
    let changes = [Change::Replace {
        start_line: 1,
        end_line: 1,
        content: "replacement\n".into(),
    }];
    original.file.lock()?;
    assert_eq!(
        edit_file(&path, &original.revision, &changes)
            .err()
            .ok_or("Expected lock conflict")?
            .error,
        "file_locked"
    );
    original.file.unlock()?;
    fs::hard_link(&path, directory.path().join("hardlink"))?;
    assert_eq!(
        edit_file(&path, &original.revision, &changes)
            .err()
            .ok_or("Expected hardlink refusal")?
            .error,
        "hardlinked_file"
    );
    assert_eq!(fs::read_to_string(&path)?, "original\n");
    assert_eq!(fs::read_dir(directory.path())?.count(), 2);
    Ok(())
}

#[test]
fn independent_changes_use_original_coordinates() -> TestResult {
    let changes = [
        Change::Replace {
            start_line: 3,
            end_line: 3,
            content: "last\n".into(),
        },
        Change::Replace {
            start_line: 1,
            end_line: 1,
            content: "first\nextra\n".into(),
        },
    ];
    assert_eq!(
        apply_changes("a\nb\nc\n", &changes)?,
        "first\nextra\nb\nlast\n"
    );
    Ok(())
}

#[test]
fn operational_failure_leaves_original_and_no_temporary_files() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("source");
    fs::write(&path, "original\n")?;
    let original = snapshot(&path)?;
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o500))?;
    let result = edit_file(
        &path,
        &original.revision,
        &[Change::Replace {
            start_line: 1,
            end_line: 1,
            content: "new\n".into(),
        }],
    );
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))?;
    assert_eq!(
        result.err().ok_or("Expected I/O failure")?.error,
        "permission_denied"
    );
    assert_eq!(fs::read_to_string(&path)?, "original\n");
    assert_eq!(fs::read_dir(directory.path())?.count(), 1);
    Ok(())
}
