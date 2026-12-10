use super::*;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

fn search_request(root: &Path, query: &str) -> SearchRequest {
    SearchRequest {
        scope: Scope {
            root: root.to_owned(),
            ..Scope::default()
        },
        query: query.to_owned(),
        mode: SearchMode::Literal,
        case_sensitive: true,
        context: 0,
        limit: 20,
        cursor: None,
    }
}

fn find_request(root: &Path, query: &str) -> FindRequest {
    FindRequest {
        scope: Scope {
            root: root.to_owned(),
            ..Scope::default()
        },
        query: query.to_owned(),
        mode: FindMode::Fuzzy,
        limit: 20,
        cursor: None,
    }
}

#[test]
fn discovery_honors_scope_ignores_unicode_and_exact_ranking() -> TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    fs::create_dir(root.join("src"))?;
    fs::create_dir(root.join("ignored"))?;
    fs::create_dir(root.join(".git"))?;
    for name in [
        "main.rs",
        "src/main.rs",
        "src/my_awesome_integration.rs",
        "λ.rs",
        ".hidden.rs",
        "ignored/no.rs",
        ".git/no.rs",
    ] {
        fs::write(root.join(name), "text\n")?;
    }
    fs::write(root.join(".gitignore"), "ignored/\n")?;
    let outside = tempfile::NamedTempFile::new()?;
    symlink(outside.path(), root.join("outside.rs"))?;
    let mut request = find_request(root, "main.rs");
    request.limit = 1;
    let page = find(request)?;
    assert_eq!(page.matches[0].path, root.join("main.rs"));
    assert_eq!(page.matches[0].match_kind, PathMatchKind::ExactPath);
    assert!(!page.complete);
    let mut request = find_request(root, "main.rs");
    request.cursor = page.next_cursor;
    let page = find(request)?;
    assert!(
        page.matches
            .iter()
            .any(|found| found.path == root.join("src/main.rs"))
    );
    assert!(page.complete);
    let page = find(find_request(root, "λ.rs"))?;
    assert_eq!(page.matches[0].path, root.join("λ.rs"));
    let mut request = find_request(root, "*.rs");
    request.mode = FindMode::Glob;
    request.scope.exclude.push("src/**".into());
    let page = find(request)?;
    assert_eq!(page.matches.len(), 2);
    assert!(
        page.matches
            .iter()
            .all(|found| found.match_kind == PathMatchKind::Glob)
    );
    let mut request = find_request(root, "*.rs");
    request.mode = FindMode::Glob;
    request.scope.hidden = true;
    let page = find(request)?;
    assert!(
        page.matches
            .iter()
            .any(|found| found.path == root.join(".hidden.rs"))
    );
    assert!(
        !page
            .matches
            .iter()
            .any(|found| found.path.starts_with(root.join(".git")))
    );
    Ok(())
}

#[test]
fn filename_pages_respect_byte_budget_without_skipping_paths() -> TestResult {
    let directory = tempfile::tempdir()?;
    let nested = directory.path().join("d".repeat(200));
    fs::create_dir(&nested)?;
    let mut expected = Vec::new();
    for index in 0..200 {
        let path = nested.join(format!("{}-{index:03}.rs", "x".repeat(60)));
        fs::write(&path, "")?;
        expected.push(path);
    }
    let mut cursor = None;
    let mut actual = Vec::new();
    for _ in 0..5 {
        let mut request = find_request(directory.path(), "*.rs");
        request.mode = FindMode::Glob;
        request.limit = 100;
        request.cursor = cursor;
        let page = find(request)?;
        assert!(page.matches.len() < 100);
        actual.extend(page.matches.iter().map(|found| found.path.clone()));
        cursor = page.next_cursor.clone();
        assert!(serde_json::to_vec(&crate::Response::Found(page))?.len() <= OUTPUT_BYTES_MAX);
        if cursor.is_none() {
            break;
        }
    }
    assert!(cursor.is_none());
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn content_search_is_literal_first_and_preserves_context_bytes() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("-input.txt");
    fs::write(&path, "before\r\n#Thing: {\r\n--- FAIL: λ\r\nafter")?;
    let mut request = search_request(directory.path(), "#Thing: {");
    request.context = 1;
    let page = search(request)?;
    assert!(page.complete);
    assert_eq!(page.matches.len(), 1);
    let found = &page.matches[0];
    assert_eq!((found.line, found.start_line, found.end_line), (2, 1, 3));
    assert_eq!(found.content, "before\r\n#Thing: {\r\n--- FAIL: λ\r\n");
    assert_eq!(found.revision, crate::snapshot(&path)?.revision);
    assert_eq!(
        search(search_request(directory.path(), "--- FAIL:"))?
            .matches
            .len(),
        1
    );
    assert!(
        search(search_request(directory.path(), "missing"))?
            .matches
            .is_empty()
    );
    let mut request = search_request(directory.path(), "^--- fail: λ$");
    request.mode = SearchMode::Regex;
    request.case_sensitive = false;
    assert_eq!(search(request)?.matches.len(), 1);
    let mut request = search_request(directory.path(), "{");
    request.mode = SearchMode::Regex;
    assert_eq!(
        search(request).err().ok_or("Expected invalid regex")?.error,
        "invalid_regex"
    );
    Ok(())
}

#[test]
fn paginated_search_agrees_with_unpaged_and_rejects_stale_cursors() -> TestResult {
    let directory = tempfile::tempdir()?;
    for name in ["a.txt", "b.txt"] {
        fs::write(directory.path().join(name), "hit\nother\nhit\nhit\n")?;
    }
    let expected = search(search_request(directory.path(), "hit"))?;
    let mut cursor = None;
    let mut actual = Vec::new();
    for _ in 0..10 {
        let mut request = search_request(directory.path(), "hit");
        request.limit = 2;
        request.cursor = cursor;
        let page = search(request)?;
        actual.extend(
            page.matches
                .into_iter()
                .map(|found| (found.path, found.line, found.content)),
        );
        cursor = page.next_cursor;
        if cursor.is_none() {
            assert!(page.complete);
            break;
        }
    }
    assert!(cursor.is_none());
    let expected: Vec<_> = expected
        .matches
        .into_iter()
        .map(|found| (found.path, found.line, found.content))
        .collect();
    assert_eq!(actual, expected);
    let mut request = search_request(directory.path(), "hit");
    request.limit = 1;
    let first = search(request)?;
    let mut different = search_request(directory.path(), "other");
    different.cursor = first.next_cursor.clone();
    assert_eq!(
        search(different)
            .err()
            .ok_or("Expected query-bound cursor")?
            .error,
        "stale_cursor"
    );
    let found = &first.matches[0];
    crate::edit_file(
        &found.path,
        &found.revision,
        &[crate::Change::Replace {
            start_line: found.line,
            end_line: found.line,
            content: "edited\n".into(),
        }],
    )?;
    let mut stale = search_request(directory.path(), "hit");
    stale.cursor = first.next_cursor;
    assert_eq!(
        search(stale).err().ok_or("Expected stale inventory")?.error,
        "stale_cursor"
    );
    Ok(())
}

#[test]
fn search_bounds_are_explicit_and_pagination_does_not_lose_matches() -> TestResult {
    let directory = tempfile::tempdir()?;
    fs::write(directory.path().join("binary"), [0, 255])?;
    fs::write(directory.path().join("encoding"), [255, 254])?;
    let large = directory.path().join("large");
    fs::write(&large, vec![b'a'; 8192])?;
    File::options()
        .write(true)
        .open(&large)?
        .set_len(crate::FILE_BYTES_MAX + 1)?;
    let page = search(search_request(directory.path(), "none"))?;
    assert_eq!(page.skipped.binary, 2);
    assert_eq!(page.skipped.oversized, 1);
    assert!(!page.complete);
    assert!(page.next_cursor.is_none());
    fs::remove_file(large)?;
    let lines = format!("hit {}\n", "x".repeat(600)).repeat(100);
    fs::write(directory.path().join("matches"), lines)?;
    let mut cursor = None;
    let mut count = 0;
    for _ in 0..10 {
        let mut request = search_request(directory.path(), "hit");
        request.limit = 100;
        request.cursor = cursor;
        let page = search(request)?;
        count += page.matches.len();
        cursor = page.next_cursor.clone();
        let complete = page.complete;
        assert!(serde_json::to_vec(&crate::Response::Searched(page))?.len() <= OUTPUT_BYTES_MAX);
        if cursor.is_none() {
            assert!(complete);
            break;
        }
    }
    assert!(cursor.is_none());
    assert_eq!(count, 100);
    for content in [
        format!("hit{}", "x".repeat(OUTPUT_BYTES_MAX)),
        format!("hit{}", "\t".repeat(OUTPUT_BYTES_MAX / 2)),
    ] {
        fs::write(directory.path().join("too-long"), content)?;
        let mut request = search_request(directory.path(), "hit");
        request.scope.include.push("too-long".into());
        assert_eq!(
            search(request)
                .err()
                .ok_or("Expected bounded context refusal")?
                .error,
            "result_too_large"
        );
    }
    let budget_directory = tempfile::tempdir()?;
    for index in 0..9 {
        let path = budget_directory.path().join(index.to_string());
        fs::write(&path, vec![b'a'; 8192])?;
        File::options()
            .write(true)
            .open(path)?
            .set_len(crate::FILE_BYTES_MAX + 1)?;
    }
    let page = search(search_request(budget_directory.path(), "none"))?;
    assert!(page.matches.is_empty());
    assert_eq!(page.skipped.oversized, 8);
    assert!(page.next_cursor.is_some());
    let mut request = search_request(budget_directory.path(), "none");
    request.cursor = page.next_cursor;
    let page = search(request)?;
    assert!(page.matches.is_empty());
    assert_eq!(page.skipped.oversized, 9);
    assert!(page.next_cursor.is_none());
    assert!(!page.complete);
    Ok(())
}

#[test]
fn filesystem_failures_are_not_reported_as_empty_results() -> TestResult {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("unreadable");
    fs::write(&path, "hit\n")?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000))?;
    let result = search(search_request(directory.path(), "hit"));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let failure = result.err().ok_or("Expected permission error")?;
    assert_eq!(failure.error, "permission_denied");
    assert!(failure.message.contains("unreadable"));
    assert_eq!(
        find(find_request(&path, "hit"))
            .err()
            .ok_or("Expected directory error")?
            .error,
        "invalid_root"
    );
    assert_eq!(
        search(search_request(&directory.path().join("missing"), "hit"))
            .err()
            .ok_or("Expected missing root")?
            .error,
        "file_missing"
    );
    fs::write(directory.path().join(".gitignore"), "[z-a]\n")?;
    assert_eq!(
        find(find_request(directory.path(), "unreadable"))
            .err()
            .ok_or("Expected ignore parse failure")?
            .error,
        "discovery_failed"
    );
    Ok(())
}
