//! Parser and tool-call tables, ported from `W/lib/diffRendering.test.ts` and
//! `W/lib/toolCallDiff.test.ts`.

use t3_diff::patch::{FAILED_REASON, UNSUPPORTED_REASON};
use t3_diff::tool_call::FileChangeDetail;
use t3_diff::{DiffDocument, FileChangeItem, FileDiff, FileStatus, LineKind, tool_call_diff};

fn files(patch: &str) -> Vec<FileDiff> {
    match DiffDocument::parse(patch) {
        Some(DiffDocument::Files(files)) => files.to_vec(),
        other => panic!("expected files, got {other:?}"),
    }
}

fn stat(files: &[FileDiff]) -> (u32, u32) {
    files
        .iter()
        .fold((0, 0), |(a, d), f| (a + f.additions, d + f.deletions))
}

fn paths(patch: Option<&str>) -> Vec<String> {
    files(patch.expect("patch"))
        .into_iter()
        .map(|f| f.path)
        .collect()
}

#[test]
fn parser_table() {
    struct Case {
        name: &'static str,
        patch: &'static str,
        paths: &'static [&'static str],
        status: &'static [FileStatus],
        stat: (u32, u32),
    }
    let cases = [
        Case {
            name: "git modify",
            patch: "diff --git a/src/a.rs b/src/a.rs\nindex 1111111..2222222 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,3 +1,3 @@ fn main() {\n one\n-two\n+TWO\n three\n",
            paths: &["src/a.rs"],
            status: &[FileStatus::Modified],
            stat: (1, 1),
        },
        Case {
            name: "two files, added and deleted",
            patch: "diff --git a/new.txt b/new.txt\nnew file mode 100644\nindex 0000000..1111111\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,2 @@\n+a\n+b\ndiff --git a/old.txt b/old.txt\ndeleted file mode 100644\n--- a/old.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n",
            paths: &["new.txt", "old.txt"],
            status: &[FileStatus::Added, FileStatus::Deleted],
            stat: (2, 1),
        },
        Case {
            name: "pure rename",
            patch: "diff --git a/a.txt b/b.txt\nsimilarity index 100%\nrename from a.txt\nrename to b.txt\n",
            paths: &["b.txt"],
            status: &[FileStatus::Renamed { pure: true }],
            stat: (0, 0),
        },
        Case {
            name: "rename with edits",
            patch: "diff --git a/before.ts b/after.ts\nsimilarity index 50%\nrename from before.ts\nrename to after.ts\n--- a/before.ts\n+++ b/after.ts\n@@ -1 +1 @@\n-before\n+after\n",
            paths: &["after.ts"],
            status: &[FileStatus::Renamed { pure: false }],
            stat: (1, 1),
        },
        Case {
            name: "binary",
            patch: "diff --git a/logo.png b/logo.png\nindex 1111111..2222222 100644\nBinary files a/logo.png and b/logo.png differ\n",
            paths: &["logo.png"],
            status: &[FileStatus::Modified],
            stat: (0, 0),
        },
        Case {
            name: "plain unified, no git header",
            patch: "--- a/x.txt\t2026-01-01\n+++ b/x.txt\t2026-01-02\n@@ -1,2 +1,2 @@\n-x\n+y\n z\n",
            paths: &["x.txt"],
            status: &[FileStatus::Modified],
            stat: (1, 1),
        },
        Case {
            name: "quoted octal name",
            patch: "diff --git \"a/caf\\303\\251/r\\303\\251sum\\303\\251.ts\" \"b/caf\\303\\251/r\\303\\251sum\\303\\251.ts\"\nindex 1111111..2222222 100644\n--- \"a/caf\\303\\251/r\\303\\251sum\\303\\251.ts\"\n+++ \"b/caf\\303\\251/r\\303\\251sum\\303\\251.ts\"\n@@ -1 +1 @@\n-before\n+after\n",
            paths: &["café/résumé.ts"],
            status: &[FileStatus::Modified],
            stat: (1, 1),
        },
        Case {
            name: "name with spaces",
            patch: "diff --git a/my file.ts b/my file.ts\n--- a/my file.ts\n+++ b/my file.ts\n@@ -1 +1 @@\n-a\n+b\n",
            paths: &["my file.ts"],
            status: &[FileStatus::Modified],
            stat: (1, 1),
        },
        Case {
            name: "mode change only",
            patch: "diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n",
            paths: &["run.sh"],
            status: &[FileStatus::Modified],
            stat: (0, 0),
        },
    ];
    for case in cases {
        let parsed = files(case.patch);
        let got: Vec<_> = parsed.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(got, case.paths, "{}", case.name);
        let status: Vec<_> = parsed.iter().map(|f| f.status).collect();
        assert_eq!(status, case.status, "{}", case.name);
        assert_eq!(stat(&parsed), case.stat, "{}", case.name);
    }
}

#[test]
fn renames_keep_the_previous_path_and_binary_is_flagged() {
    let renamed = files(
        "diff --git a/before.ts b/after.ts\nsimilarity index 50%\nrename from before.ts\nrename to after.ts\n--- a/before.ts\n+++ b/after.ts\n@@ -1 +1 @@\n-before\n+after\n",
    );
    assert_eq!(renamed[0].old_path.as_deref(), Some("before.ts"));
    assert_eq!(
        renamed[0].key(),
        "before.ts\0after.ts\0rename-changed".to_owned()
    );
    let modified = files("diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-x\n+y\n");
    assert_eq!(modified[0].old_path, None);
    assert_eq!(modified[0].key(), "a.ts\0a.ts\0change");
    let binary =
        files("diff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n");
    assert!(binary[0].binary && binary[0].hunks.is_empty());
}

#[test]
fn line_numbers_and_no_newline_markers() {
    let parsed = files(
        "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -10,3 +10,4 @@ ctx\n keep\n-old\n+new\n+more\n last\n\\ No newline at end of file\n@@ -40,0 +42,1 @@\n+tail\n",
    );
    let hunks = &parsed[0].hunks;
    assert_eq!(hunks.len(), 2);
    assert_eq!(hunks[0].context, "ctx");
    let numbers: Vec<_> = hunks[0]
        .lines
        .iter()
        .map(|l| (l.kind, l.old_line, l.new_line))
        .collect();
    assert_eq!(
        numbers,
        [
            (LineKind::Context, Some(10), Some(10)),
            (LineKind::Removed, Some(11), None),
            (LineKind::Added, None, Some(11)),
            (LineKind::Added, None, Some(12)),
            (LineKind::Context, Some(12), Some(13)),
        ]
    );
    assert!(hunks[0].lines[4].no_newline);
    assert_eq!(hunks[1].lines[0].new_line, Some(42));
}

#[test]
fn hunks_stop_at_their_count_and_tolerate_bad_counts() {
    // A mail signature after a complete hunk is not part of it.
    let parsed = files("--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n-- \n2.40.0\n");
    assert_eq!(stat(&parsed), (1, 1));
    // A header that undercounts keeps the body's real lines, as Pierre repairs it.
    let parsed = files("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n+z\n");
    assert_eq!(stat(&parsed), (2, 1));
    assert_eq!(parsed[0].hunks[0].new_count, 2);
}

#[test]
fn unreadable_patches_fall_back_to_raw_with_a_reason() {
    assert_eq!(DiffDocument::parse(""), None);
    assert_eq!(DiffDocument::parse("  \n"), None);
    match DiffDocument::parse("provider output") {
        Some(DiffDocument::Raw { text, reason }) => {
            assert_eq!(text, "provider output");
            assert_eq!(reason, UNSUPPORTED_REASON);
        }
        other => panic!("{other:?}"),
    }
    // A cut inside a header leaves a file without a name.
    match DiffDocument::parse("diff --git \n--- \n@@ -1 +1 @@\n-a\n+b\n") {
        Some(DiffDocument::Raw { reason, .. }) => assert_eq!(reason, FAILED_REASON),
        other => panic!("{other:?}"),
    }
}

#[test]
fn sections_prefix_repository_folders() {
    let patch = |path: &str| {
        format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-old\n+new\n"
        )
    };
    let (own, api, shared) = (patch("README.md"), patch("README.md"), patch("src/a.ts"));
    let doc = DiffDocument::parse_sections([
        ("", own.as_str()),
        ("api", api.as_str()),
        ("../shared", shared.as_str()),
    ])
    .unwrap();
    let paths: Vec<_> = doc.files().iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["README.md", "api/README.md", "../shared/src/a.ts"]);
    assert_eq!(DiffDocument::parse_sections([("", "")]), None);
    assert!(matches!(
        DiffDocument::parse_sections([("", own.as_str()), ("x", "junk")]),
        Some(DiffDocument::Raw { .. })
    ));
}

#[test]
fn hide_whitespace_turns_reindented_lines_into_context() {
    let patch = [
        "diff --git a/item.tsx b/item.tsx",
        "--- a/item.tsx",
        "+++ b/item.tsx",
        "@@ -40,5 +40,7 @@",
        " <ItemContent className=\"min-w-0\">",
        "-  <ItemTitle>",
        "-    <h4 className=\"wrap-break-word\">{name}</h4>",
        "-  </ItemTitle>",
        "+  {showName && (",
        "+    <ItemTitle>",
        "+      <h4 className=\"wrap-break-word\">{name}</h4>",
        "+    </ItemTitle>",
        "+  )}",
        " </ItemContent>",
        "@@ -80 +82 @@",
        "-const value = 1;",
        "+const value = 2;",
    ]
    .join("\n");
    let doc = DiffDocument::parse(&patch).unwrap();
    assert_eq!(stat(doc.files()), (6, 4));
    let hidden = doc.without_whitespace_changes();
    assert_eq!(stat(hidden.files()), (3, 1));
    let context: Vec<_> = hidden.files()[0].hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Context)
        .map(|l| (l.old_line, l.new_line))
        .collect();
    assert_eq!(
        context,
        [
            (Some(40), Some(40)),
            (Some(41), Some(42)),
            (Some(42), Some(43)),
            (Some(43), Some(44)),
            (Some(44), Some(46)),
        ]
    );
    for (before, after, expected) in [
        ("  const x = 1;\t", "\tconst x=1;", (0, 0)),
        ("const x = 1;", "const x = 2;", (1, 1)),
    ] {
        let patch = format!(
            "diff --git a/e.ts b/e.ts\n--- a/e.ts\n+++ b/e.ts\n@@ -1 +1 @@\n-{before}\n+{after}\n"
        );
        let hidden = DiffDocument::parse(&patch)
            .unwrap()
            .without_whitespace_changes();
        assert_eq!(stat(hidden.files()), expected, "{before:?} -> {after:?}");
    }
    // A pure insertion keeps the place Git gave it.
    let insertion = "diff --git a/e.ts b/e.ts\n--- a/e.ts\n+++ b/e.ts\n@@ -1,5 +1,8 @@\n function f() {\n   if (a) {\n     b();\n+    if (c) {\n+      d();\n+    }\n   }\n }\n";
    let doc = DiffDocument::parse(insertion).unwrap();
    assert_eq!(doc.without_whitespace_changes(), doc);
}

fn item(file_name: &str) -> FileChangeItem {
    FileChangeItem {
        file_name: file_name.into(),
        ..FileChangeItem::default()
    }
}

fn change(operation: &str, path: &str) -> FileChangeDetail {
    FileChangeDetail {
        operation: operation.into(),
        path: path.into(),
        old_path: None,
    }
}

#[test]
fn tool_call_from_before_and_after_snippets() {
    let diff = tool_call_diff(
        &FileChangeItem {
            old_str: Some("  validateRetries();\n  return options;".into()),
            new_str: Some("  validateRetries();\n  validateAllowance();\n  return options;".into()),
            status: Some("completed".into()),
            ..item("/workspace/src/file with spaces.ts")
        },
        Some("/workspace"),
    );
    assert!(diff.content.is_empty());
    let parsed = files(diff.patch.as_deref().unwrap());
    assert_eq!(parsed[0].path, "src/file with spaces.ts");
    assert_eq!(stat(&parsed), (1, 0));
}

#[test]
fn tool_call_recorded_hunks_and_renames() {
    for changes in [
        None,
        Some(vec![FileChangeDetail {
            operation: "update".into(),
            path: "new.ts".into(),
            old_path: Some("old.ts".into()),
        }]),
    ] {
        let renamed = changes.is_some();
        let diff = tool_call_diff(
            &FileChangeItem {
                diff_str: Some("@@ -1 +1 @@\n-before\n+after\n".into()),
                changes,
                ..item("old.ts")
            },
            None,
        );
        let parsed = files(diff.patch.as_deref().unwrap());
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].path, if renamed { "new.ts" } else { "old.ts" });
        assert_eq!(stat(&parsed), (1, 1));
    }
}

#[test]
fn tool_call_added_and_deleted_contents() {
    let contents = [
        ("first\nsecond", ""),
        ("@@ -0,0 +1 @@\n+content", "\n"),
        ("@@ -1 +0,0 @@\n-content", "\n"),
        ("first\nsecond", "\n"),
        ("--- notes\nsecond", "\n"),
        ("diff --git notes\nsecond", "\n"),
        (
            "--- a/embedded.ts\n+++ b/embedded.ts\n@@ -1 +1 @@\n-before\n+after",
            "\n",
        ),
        (
            "diff --git a/embedded.ts b/embedded.ts\n--- a/embedded.ts\n+++ b/embedded.ts\n@@ -1 +1 @@\n-before\n+after",
            "\n",
        ),
    ];
    for operation in ["add", "delete"] {
        for (content, ending) in contents {
            let recorded = format!("{content}{ending}");
            let diff = tool_call_diff(
                &FileChangeItem {
                    diff_str: Some(recorded.clone()),
                    changes: Some(vec![change(operation, "file with spaces.ts")]),
                    ..item("file with spaces.ts")
                },
                None,
            );
            let parsed = files(diff.patch.as_deref().unwrap());
            let file = &parsed[0];
            assert_eq!(file.path, "file with spaces.ts", "{operation} {content:?}");
            let lines = content.split('\n').count() as u32;
            let expected = if operation == "add" {
                (lines, 0)
            } else {
                (0, lines)
            };
            assert_eq!(stat(&parsed), expected, "{operation} {content:?}");
            let text: Vec<_> = file.hunks[0]
                .lines
                .iter()
                .map(|l| l.text.as_str())
                .collect();
            assert_eq!(text.join("\n"), content, "{operation} {content:?}");
            assert_eq!(
                file.hunks[0].lines.last().unwrap().no_newline,
                ending.is_empty()
            );
        }
    }
}

#[test]
fn tool_call_transport_truncation() {
    let suffix = "\n\u{2026} output truncated for transport";
    let diff = tool_call_diff(
        &FileChangeItem {
            diff_str: Some(format!("first\nsecond{suffix}")),
            changes: Some(vec![change("add", "a.ts")]),
            ..item("a.ts")
        },
        None,
    );
    assert!(diff.truncated);
    assert!(!diff.patch.as_deref().unwrap().contains("output truncated"));
    let diff = tool_call_diff(
        &FileChangeItem {
            new_str: Some(format!("content{suffix}")),
            ..item("a.ts")
        },
        None,
    );
    assert!(diff.truncated);
    assert_eq!(diff.content.len(), 1);
    assert_eq!(diff.content[0].label, "Recorded content after");
    assert_eq!(diff.content[0].text, "content");
    let diff = tool_call_diff(
        &FileChangeItem {
            old_str: Some(format!("before{suffix}")),
            new_str: Some("after".into()),
            ..item("a.ts")
        },
        None,
    );
    assert_eq!(diff.patch, None);
    assert!(diff.truncated);
    let texts: Vec<_> = diff.content.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, ["before", "after"]);
}

#[test]
fn tool_call_paths_relative_to_the_workspace_in_headers_only() {
    let root = "/Users/me/project";
    let claude = format!(
        "--- {root}/docs/plan.md\n+++ {root}/docs/plan.md\n@@ -2 +2 @@\n-- {root}/x\n++ {root}/y\n"
    );
    let diff = tool_call_diff(
        &FileChangeItem {
            diff_str: Some(claude),
            ..item(&format!("{root}/docs/plan.md"))
        },
        Some(root),
    );
    let patch = diff.patch.unwrap();
    assert_eq!(paths(Some(&patch)), ["docs/plan.md"]);
    assert!(patch.contains(&format!("\n-- {root}/x\n++ {root}/y\n")));
    let hunk = "@@ -1 +1 @@\n-x\n+y\n";
    let with = |file: &str, root: &str| {
        tool_call_diff(
            &FileChangeItem {
                diff_str: Some(hunk.into()),
                ..item(file)
            },
            Some(root),
        )
        .patch
    };
    assert_eq!(
        paths(with(&format!("{root}/src/a.ts"), &format!("{root}/")).as_deref()),
        ["src/a.ts"]
    );
    assert_eq!(
        paths(with("/elsewhere/b.ts", root).as_deref()),
        ["/elsewhere/b.ts"]
    );
    assert_eq!(
        paths(with(&format!("{root}/docs {root}/a.md"), root).as_deref()),
        [format!("docs {root}/a.md")]
    );
    assert_eq!(
        paths(with(&format!("/backup {root}/a.md"), root).as_deref()),
        [format!("/backup {root}/a.md")]
    );
    assert_eq!(
        paths(with("/repo/back\\slash/a.ts", "/repo/back\\slash").as_deref()),
        ["a.ts"]
    );
    assert_eq!(
        paths(with("C:\\repo\\src\\a.ts", "c:\\repo").as_deref()),
        ["src\\a.ts"]
    );
    for (file, workspace) in [
        ("repo/src/a.ts", "/repo"),
        ("/repo/back/slash/a.ts", "/repo/back\\slash"),
    ] {
        let diff_str = format!("--- {file}\n+++ {file}\n{hunk}");
        let patch = tool_call_diff(
            &FileChangeItem {
                diff_str: Some(diff_str.clone()),
                ..item(file)
            },
            Some(workspace),
        )
        .patch;
        assert_eq!(patch.as_deref(), Some(diff_str.as_str()));
    }
    let two = [
        format!("diff --git a/{root}/a.ts b/{root}/a.ts"),
        format!("--- a/{root}/a.ts"),
        format!("+++ b/{root}/a.ts"),
        hunk.trim_end().to_owned(),
        format!("diff --git a/backup{root}/b.ts b/backup{root}/b.ts"),
        format!("--- a/backup{root}/b.ts"),
        format!("+++ b/backup{root}/b.ts"),
        hunk.to_owned(),
    ]
    .join("\n");
    let patch = tool_call_diff(
        &FileChangeItem {
            diff_str: Some(two),
            ..item(&format!("{root}/a.ts"))
        },
        Some(root),
    )
    .patch;
    assert_eq!(
        paths(patch.as_deref()),
        ["a.ts".to_owned(), format!("backup{root}/b.ts")]
    );
}

#[test]
fn tool_call_opencode_index_patches() {
    let file = |path: &str, hunk: &str| {
        format!(
            "Index: {path}\n{}\n--- {path}\n+++ {path}\n{hunk}\n",
            "=".repeat(67)
        )
    };
    let added = file("/w/new.txt", "@@ -0,0 +1,1 @@\n+new\n");
    let add = change("add", "/w/new.txt");
    for (diff_str, second) in [
        (
            format!("{added}{}", file("/w/empty.txt", "")),
            change("add", "/w/empty.txt"),
        ),
        (
            format!(
                "{added}{}",
                file("/w/a.txt", "@@ -1 +1 @@\n-old\n+changed\n")
            ),
            FileChangeDetail {
                operation: "move".into(),
                path: "/w/b.txt".into(),
                old_path: Some("/w/a.txt".into()),
            },
        ),
    ] {
        let patch = tool_call_diff(
            &FileChangeItem {
                diff_str: Some(diff_str.clone()),
                changes: Some(vec![add.clone(), second]),
                ..item("/w/new.txt")
            },
            None,
        )
        .patch;
        assert_eq!(patch.as_deref(), Some(diff_str.as_str()));
    }
    let lone = tool_call_diff(
        &FileChangeItem {
            diff_str: Some(added.clone()),
            changes: Some(vec![add.clone()]),
            ..item("/w/new.txt")
        },
        None,
    )
    .patch
    .unwrap();
    assert!(lone.contains("+Index: /w/new.txt\n"));
    let multi = format!(
        "{}{}{}",
        file("/w/new.txt", "@@ -1 +1 @@\n--- /w/x\n+++ /w/y\n"),
        file("/w/second.txt", "@@ -1 +1 @@\n-old\n+new\n"),
        file("/w/empty.txt", "")
    );
    let patch = tool_call_diff(
        &FileChangeItem {
            diff_str: Some(multi),
            changes: Some(vec![
                add,
                change("update", "/w/second.txt"),
                change("add", "/w/empty.txt"),
            ]),
            ..item("/w/new.txt")
        },
        Some("/w"),
    )
    .patch
    .unwrap();
    assert_eq!(paths(Some(&patch)), ["new.txt", "second.txt", "empty.txt"]);
    assert!(patch.contains("\n--- /w/x\n+++ /w/y\n"));
}

#[test]
fn tool_call_keeps_complete_patches_and_unsupported_output() {
    for operation in ["add", "delete"] {
        let diff_str = if operation == "add" {
            "diff --git a/a.ts b/a.ts\n--- /dev/null\n+++ b/a.ts\n@@ -0,0 +1 @@\n+content\n"
        } else {
            "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-content\n"
        };
        let patch = tool_call_diff(
            &FileChangeItem {
                diff_str: Some(diff_str.into()),
                changes: Some(vec![change(operation, "a.ts")]),
                ..item("a.ts")
            },
            None,
        )
        .patch;
        assert_eq!(patch.as_deref(), Some(diff_str));
    }
    for diff_str in [
        None,
        Some(""),
        Some("provider output"),
        Some("--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-a\n+b\n"),
    ] {
        let patch = tool_call_diff(
            &FileChangeItem {
                diff_str: diff_str.map(str::to_owned),
                ..item("a.ts")
            },
            None,
        )
        .patch;
        assert_eq!(patch.as_deref(), diff_str);
    }
}
