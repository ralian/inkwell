//! Tests of `ink switch` against git.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use common::{INK, Repo};

/// Everything that a switch can change.
#[derive(Debug, PartialEq)]
struct State {
    /// The type, the permissions and the contents of each file.
    files: BTreeMap<String, (u32, String)>,
    /// The index, and which entries have other stat data than their files.
    index: [String; 2],
    refs: String,
    /// `HEAD`, the reflogs, the configuration and what hooks wrote.
    git_files: BTreeMap<String, String>,
}

impl State {
    fn read(repo: &Repo) -> Self {
        let root = repo.path("");
        let mut files = BTreeMap::new();
        let mut git_files = BTreeMap::new();
        let mut paths = vec![root.clone()];
        while let Some(path) = paths.pop() {
            let metadata = path.symlink_metadata().unwrap();
            let name = path.strip_prefix(&root).unwrap().to_str().unwrap();
            let is_kept = |dir: &str| name.starts_with(dir);
            if metadata.is_dir() && !is_kept(".git/objects") {
                let entries = path.read_dir().unwrap();
                paths.extend(entries.map(|entry| entry.unwrap().path()));
            }
            let data = if metadata.is_symlink() {
                path.read_link()
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else if metadata.is_dir() {
                Vec::new()
            } else {
                std::fs::read(&path).unwrap()
            };
            let data = String::from_utf8_lossy(&data).into_owned();
            if !is_kept(".git") {
                files.insert(name.to_owned(), (metadata.permissions().mode(), data));
            } else if metadata.is_file() && name != ".git/index" && !is_kept(".git/objects") {
                git_files.insert(name.to_owned(), data);
            }
        }
        // With a newer index, git compares only stat data. Otherwise it depends
        // on the time whether it also reads files as old as the index.
        shell(
            repo,
            "test ! -e .git/index || touch -d 2100-01-01 .git/index",
        );
        Self {
            files,
            index: [
                repo.git(&["ls-files", "-s", "-v"]),
                repo.git(&["diff-files", "--name-status"]),
            ],
            refs: repo.git(&["for-each-ref"]),
            git_files,
        }
    }
}

fn shell(repo: &Repo, script: &str) {
    let output = repo.run("sh", &["-ec", script], b"");
    assert!(output.status.success(), "{script}: {output:?}");
}

/// Put a copy of `from` where `to` is.
fn copy(from: &Path, to: &Path) {
    let _ = std::fs::remove_dir_all(to);
    let status = Command::new("cp").arg("-a").args([from, to]).status();
    assert!(status.unwrap().success());
}

fn printed(output: &Output) -> [String; 2] {
    [&output.stdout, &output.stderr].map(|text| String::from_utf8_lossy(text).into_owned())
}

/// Run `prepare`, then switch with both programs in copies of the same
/// repository, and compare. The repository is as before afterwards.
///
/// `case` is `[<directory>:] <arguments>`.
fn compare(repo: &Repo, prepare: &str, case: &str) -> Output {
    let (dir, args) = case.split_once(": ").unwrap_or(("", case));
    let args: Vec<_> = args.split(' ').filter(|arg| !arg.is_empty()).collect();
    let args = [&["switch"], &args[..]].concat();
    let root = repo.path("");
    let base = root.with_extension("base");
    let ready = root.with_extension("ready");
    copy(&root, &base);
    shell(repo, prepare);
    copy(&root, &ready);
    // The copy has other stat data.
    copy(&ready, &root);
    let theirs = repo.run_in(dir, "git", &args, b"");
    let their_state = State::read(repo);
    copy(&ready, &root);
    let ours = repo.run_in(dir, INK, &args, b"");
    let our_state = State::read(repo);
    copy(&base, &root);
    for path in [base, ready] {
        std::fs::remove_dir_all(path).unwrap();
    }

    let context = format!("{prepare:?} {args:?}\nink: {ours:?}\ngit: {theirs:?}");
    assert_eq!(ours.status.code(), theirs.status.code(), "{context}");
    let [our_out, our_err] = printed(&ours);
    let [their_out, their_err] = printed(&theirs);
    assert_eq!(our_out, their_out, "{context}");
    // Git names only the first path there.
    if !(theirs.status.code() == Some(128)
        && ["by merge.", "lose untracked files in it"]
            .iter()
            .any(|text| their_err.contains(text)))
    {
        assert_eq!(our_err, their_err, "{context}");
    }
    assert_eq!(our_state.files, their_state.files, "{context}");
    assert_eq!(our_state.index, their_state.index, "{context}");
    assert_eq!(our_state.refs, their_state.refs, "{context}");
    assert_eq!(our_state.git_files, their_state.git_files, "{context}");
    ours
}

fn compare_all(repo: &Repo, cases: &[(&str, &str)]) {
    for (prepare, case) in cases {
        compare(repo, prepare, case);
    }
}

/// `main` and `other` differ in every way that files can.
fn files_repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    shell(
        &repo,
        r#"
        mkdir -p dir/sub gone/deep swap
        echo same >same; echo one >changed; echo one >removed; echo one >dir/sub/file
        echo one >gone/deep/file; echo one >mode; echo target >link; ln -s same symlink
        echo one >swap/file; echo one >flat; echo '*.o' >.gitignore; echo one >'t	ä'
        git add .; git commit -qm one
        git switch -qc other
        echo two >changed; git rm -q removed; echo two >dir/sub/file; git rm -qr gone
        chmod +x mode; rm link; ln -s changed link; rm symlink; echo two >symlink
        rm -r swap; echo two >swap; rm flat; mkdir -p flat/deep; echo two >flat/deep/file
        echo two >new; mkdir -p fresh/dir; echo two >fresh/dir/file; echo two >'t	ä'
        git add .; git commit -qm two
        git switch -q main
        "#,
    );
    repo
}

#[test]
fn files_change_as_with_git() {
    let repo = files_repo("switch-files");
    compare_all(
        &repo,
        &[
            ("", "other"),
            ("git switch -q other", "main"),
            ("", "main"),
            ("", "-q other"),
            ("", "--detach other"),
            ("", "-d other~1"),
            ("", "-d"),
            ("", "--orphan empty"),
            ("", "--orphan main"),
            ("", "-c new other"),
            ("", "-c new"),
            ("", "-C other"),
            ("", "-C other main"),
            ("", "-C main other"),
            ("", "-C main"),
            ("", "-C fresh-one"),
            ("umask 077; git config core.symlinks false", "other"),
            ("git config core.fileMode false", "other"),
            ("rm .git/index", "other"),
            ("rm .git/index", "main"),
            ("mkdir empty gone/empty", "other"),
        ],
    );
}

#[test]
fn local_changes_stay_or_stop_the_switch() {
    let repo = files_repo("switch-local");
    compare_all(
        &repo,
        &[
            // They stay.
            ("echo x >>same", "other"),
            ("echo x >>same; git add same", "other"),
            ("echo x >>same; git add same; echo y >>same", "other"),
            ("echo x >staged; git add staged", "other"),
            ("echo x >intent; git add -N intent", "other"),
            ("rm same", "other"),
            ("git rm -q same", "other"),
            ("git rm -q --cached same", "other"),
            ("chmod +x same; echo x >untracked", "other"),
            ("rm same; ln -s x same", "other"),
            ("rm same; mkdir same", "other"),
            ("echo x >>'t	ä'", "-c new"),
            ("echo x >>'t	ä'", "-c new main"),
            ("git config core.quotePath false; echo x >>'t	ä'", "main"),
            ("echo x >>changed; git rm -q same; rm removed", "main"),
            // They are what the branch has.
            ("echo two >changed; git add changed", "other"),
            ("echo two >new; git add new", "other"),
            ("git rm -q removed", "other"),
            ("rm changed removed", "other"),
            ("touch changed removed", "other"),
            // They are in the way.
            ("echo x >>changed", "other"),
            (
                "echo x >>changed; echo x >>dir/sub/file; echo x >new",
                "other",
            ),
            ("echo x >>changed; git add changed", "other"),
            ("echo x >>removed", "other"),
            ("echo x >>gone/deep/file; git add gone", "other"),
            ("echo x >>swap/file", "other"),
            ("git rm -q changed", "other"),
            ("chmod +x changed", "other"),
            ("rm changed; mkdir changed; echo x >changed/x", "other"),
            (
                "echo x >>changed; git config advice.commitBeforeMerge false",
                "other",
            ),
            // The user promised not to change them.
            (
                "git update-index --assume-unchanged changed; echo x >>changed",
                "other",
            ),
            (
                "git update-index --assume-unchanged same; echo x >>same",
                "other",
            ),
            ("git update-index --skip-worktree changed", "other"),
            // `git merge` stopped.
            (
                "git switch -qc third; echo 3 >changed; git commit -qam 3; \
                 git merge -q other || true; git merge --quit",
                "main",
            ),
        ],
    );
}

#[test]
fn untracked_files_are_not_lost() {
    let repo = files_repo("switch-untracked");
    compare_all(
        &repo,
        &[
            ("echo x >new", "other"),
            ("echo two >new", "other"),
            ("mkdir new; echo x >new/x", "other"),
            ("mkdir -p new/empty", "other"),
            ("mkdir fresh; echo x >fresh/x", "other"),
            ("echo x >fresh", "other"),
            ("ln -s dir fresh", "other"),
            ("echo x >swap/untracked", "other"),
            ("echo x >swap/ignored.o", "other"),
            (
                "echo x >swap/ignored.o; echo x >swap/untracked; echo x >new",
                "other",
            ),
            ("echo x >gone/untracked", "other"),
            ("echo x >gone/deep/ignored.o", "other"),
            ("echo new >.git/info/exclude; echo x >new", "other"),
            (
                "echo fresh/ >.git/info/exclude; mkdir -p fresh/dir; echo x >fresh/dir/file",
                "other",
            ),
            ("echo x >new", "--orphan empty"),
            ("rm -r gone; echo x >gone", "other"),
            ("rm -r dir; echo x >dir", "other"),
            ("mv dir else; ln -s else dir", "other"),
            // Where the user is stays.
            ("", "gone/deep: other"),
            ("", "swap: other"),
            ("", "dir: other"),
            ("", "gone/deep: --orphan empty"),
        ],
    );
}

#[test]
fn changes_are_discarded_on_request() {
    let repo = files_repo("switch-discard");
    let conflict = "git switch -qc third; echo 3 >changed; echo 3 >new; git add .; \
                    git commit -qam 3; git merge -q other || true; git merge --quit";
    for option in ["--discard-changes", "--force"] {
        for (prepare, target) in [
            ("", "other"),
            (
                "echo x >>changed; echo x >>same; git add same; rm mode",
                "other",
            ),
            (
                "echo x >>changed; rm mode; echo x >staged; git add staged",
                "main",
            ),
            ("echo x >new", "other"),
            ("mkdir new; echo x >new/x", "other"),
            ("echo x >fresh", "other"),
            ("echo x >swap/untracked", "other"),
            ("rm -r gone; echo x >gone", "main"),
            (
                "git update-index --assume-unchanged same; echo x >>same",
                "main",
            ),
            ("git rm -q --cached changed", "main"),
            ("rm -r dir; ln -s gone dir", "other"),
            ("rm same; mkdir same; echo x >same/x", "main"),
            ("rm changed; mkdir changed; echo x >changed/x", "other"),
            (conflict, "main"),
            (conflict, "other"),
            (conflict, "third"),
            ("rm .git/index", "other"),
            ("echo x >>same", "-c new other"),
            ("echo x >>same", "-c new"),
            ("echo x >>same", "--orphan empty"),
        ] {
            compare(&repo, prepare, &format!("{option} {target}"));
        }
    }
}

#[test]
fn staged_files_in_the_way_are_not_dropped() {
    let repo = files_repo("switch-dropped");
    // Git switches, and what was staged is gone.
    for (prepare, path) in [
        ("echo x >swap/staged; git add swap", "swap/staged"),
        ("echo x >fresh; git add fresh", "fresh"),
    ] {
        shell(&repo, prepare);
        let output = repo.fail(&["switch", "other"], 1);
        assert!(output.contains(&format!("\t{path}\n")), "{output}");
        assert_eq!(repo.git(&["show", &format!(":{path}")]), "x\n");
        repo.git(&["rm", "-qf", path]);
    }
}

#[test]
fn line_endings_and_filters_apply() {
    let repo = Repo::new("switch-convert");
    shell(
        &repo,
        r#"
        echo base >base; git add .; git commit -qm base; git switch -qc other
        mkdir sub
        printf 'a\nb\n' >lf; printf 'a\r\nb\n' >mixed; printf 'a\0\n' >binary
        printf 'a\nb\n' >sub/crlf.txt; printf 'a\r\nb\n' >sub/mixed.txt; printf 'a\n' >keep
        printf 'Text\n' >low.up; ln -s lf link; printf 'x\n' >fails.bad
        printf '*.txt eol=crlf\n' >sub/.gitattributes
        printf 'keep -text\n*.up filter=up\n*.bad filter=bad\n*.none filter=none\n' >.gitattributes
        echo none >a.none
        git -c core.autocrlf=false add .; git commit -qm files; git switch -q main
        git config filter.up.smudge 'echo %f; tr a-z A-Z'
        git config filter.up.clean 'cat'
        "#,
    );
    compare_all(
        &repo,
        &[
            ("", "other"),
            ("git config core.autocrlf true", "other"),
            ("git config core.autocrlf input", "other"),
            ("git config core.eol crlf", "other"),
            // The attributes of the branch count, not those of the files here.
            (
                "echo '* eol=crlf' >.gitattributes; echo .git* >.git/info/exclude",
                "other",
            ),
            ("echo '* text eol=crlf' >.git/info/attributes", "other"),
            (
                "echo '* text=auto' >.git/info/attributes; git config core.eol crlf",
                "other",
            ),
        ],
    );

    // A filter that fails is skipped, unless it is required.
    repo.git(&["config", "filter.bad.smudge", "false"]);
    let output = repo.run(INK, &["switch", "other"], b"");
    assert!(output.status.success(), "{output:?}");
    assert!(printed(&output)[1].contains("fails.bad"), "{output:?}");
    assert_eq!(repo.read("fails.bad"), "x\n");
    repo.git(&["switch", "-qf", "main"]);
    repo.git(&["config", "filter.bad.required", "true"]);
    let output = repo.fail(&["switch", "other"], 1);
    assert!(output.contains("smudge filter 'bad' failed"), "{output}");
    assert!(!repo.path("fails.bad").exists());
    assert_eq!(repo.read(".git/HEAD"), "ref: refs/heads/other\n");
    repo.git(&["switch", "-qf", "main"]);

    // What is not supported is noticed before anything changes.
    repo.write(".git/info/attributes", "lf ident\n");
    let output = repo.fail(&["switch", "other"], 128);
    assert!(output.contains("ident"), "{output}");
    assert!(!repo.path("sub").exists());
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn submodules_are_directories() {
    let repo = Repo::new("switch-modules");
    shell(
        &repo,
        r#"
        echo one >file; git add .; git commit -qm one; git switch -qc other
        git update-index --add --cacheinfo 160000,"$(git rev-parse HEAD)",module
        git commit -qm module; git switch -q main; rm -rf module
        "#,
    );
    compare_all(
        &repo,
        &[
            ("", "other"),
            ("mkdir module", "other"),
            ("echo x >module", "other"),
            ("mkdir module; echo x >module/x", "other"),
            ("git switch -q other", "main"),
            ("git switch -q other; rmdir module", "main"),
        ],
    );
}

#[test]
fn names_mean_the_same() {
    let repo = files_repo("switch-names");
    shell(
        &repo,
        "git tag v1 other; git tag -am note v2 other; git tag other main; git branch topic/a; \
         git tag tree main^{tree}; git update-ref refs/remotes/origin/far other",
    );
    compare_all(
        &repo,
        &[
            ("git switch -q other", "-"),
            ("git switch -q other", "@{-1}"),
            ("git switch -q --detach other", "-"),
            ("git switch -q --detach v1; git switch -q main", "-d -"),
            ("", "-"),
            ("", "@"),
            ("", "HEAD"),
            ("", "-d HEAD"),
            ("", "-d v2"),
            ("", "-d other...main"),
            ("", "topic/a"),
            ("", "heads/other"),
            ("", "refs/heads/topic/a"),
            ("", "v1"),
            ("", "v2"),
            ("", "origin/far"),
            ("", "main~0"),
            ("", "nothing"),
            ("", "tree"),
            ("", "-d nothing"),
            ("", "-c new nothing"),
            ("", "-c new v2"),
            ("", "-c new heads/other"),
            ("", "-c main"),
            ("", "-c a..b"),
            ("", "-c HEAD"),
            ("", "-c @{-1}"),
            ("git config advice.refSyntax true", "-c a..b"),
            ("git config advice.suggestDetachingHead false", "v1"),
            ("", ""),
            ("", "-c a -C b"),
            ("", "-c a -d"),
            ("", "--orphan a main"),
            ("", "--orphan a -t"),
            ("", "-d -t main"),
            ("", "-t"),
            ("", "-t main"),
            ("git switch -q --orphan empty", "main"),
            ("git switch -q --orphan empty", "-c new"),
            ("git switch -q --orphan empty", "-c new main"),
            ("git switch -q --orphan empty", "--orphan new"),
            ("git switch -q --orphan empty", "-d"),
        ],
    );

    let output = repo.fail(&["switch", "-c", "topic"], 128);
    assert!(output.contains("refs/heads/topic/a"), "{output}");
    // Git has changed the files when it finds out.
    let output = repo.fail(&["switch", "-c", "new", "other"], 128);
    assert!(
        output.contains("ambiguous object name: 'other'"),
        "{output}"
    );
    assert_eq!(repo.git(&["status", "--porcelain"]), "");

    let command = format!("GIT_REFLOG_ACTION='some script' {INK} switch other");
    assert!(repo.run("sh", &["-c", &command], b"").status.success());
    let log = repo.git(&["reflog", "-1", "--format=%gs %gn", "HEAD"]);
    assert_eq!(log, "some script C O Mitter\n");
}

#[test]
fn left_commits_are_listed() {
    let repo = Repo::new("switch-left");
    shell(
        &repo,
        "git commit -q --allow-empty -m base; git branch other",
    );
    for count in [0, 1, 2, 4, 5, 6] {
        let prepare = format!(
            "git switch -q -d; n=0; while test $n -lt {count}; do n=$((n+1)); \
             GIT_COMMITTER_DATE=\"@$((1700000000+n)) +0000\" git commit -q --allow-empty -m \"$n\"; \
             done"
        );
        compare(&repo, &prepare, "main");
        compare(&repo, &prepare, "-c kept");
        compare(&repo, &prepare, "--orphan empty");
        compare(&repo, &format!("{prepare}; git tag -am x kept"), "main");
        compare(&repo, &format!("{prepare}; git tag kept HEAD"), "-d other");
    }
    let prepare = "git switch -q -d; git commit -q --allow-empty -m 1; \
                   git config advice.detachedHead false";
    compare(&repo, prepare, "main");
    compare(&repo, prepare, "-q main");
}

/// `main` with `origin/main`, `origin/topic` and `backup/shared`.
fn remotes_repo(name: &str) -> Repo {
    let repo = Repo::new(name);
    shell(
        &repo,
        r#"
        for n in 1 2 3; do echo $n >file; git add .; git commit -qm $n; done
        for name in origin backup; do
            git config remote.$name.url /nowhere
            git config remote.$name.fetch "+refs/heads/*:refs/remotes/$name/*"
        done
        git update-ref refs/remotes/origin/main main
        git update-ref refs/remotes/origin/topic main~1
        git update-ref refs/remotes/origin/shared main
        git update-ref refs/remotes/backup/shared main~1
        git update-ref refs/remotes/backup/deep/er main
        "#,
    );
    repo
}

#[test]
fn branches_of_remotes_are_found() {
    let repo = remotes_repo("switch-guess");
    compare_all(
        &repo,
        &[
            ("", "topic"),
            ("", "-q topic"),
            ("", "deep/er"),
            ("", "--no-guess topic"),
            ("git config checkout.guess false", "topic"),
            ("git config checkout.guess false", "--guess topic"),
            ("", "-d topic"),
            ("git config checkout.defaultRemote backup", "shared"),
            (
                "git config advice.checkoutAmbiguousRemoteBranchName false",
                "shared",
            ),
            ("git config branch.autoSetupMerge false", "topic"),
            ("git config branch.autoSetupRebase always", "topic"),
            ("git config branch.autoSetupRebase local", "topic"),
            ("", "-c topic origin/topic"),
            ("", "-c new origin/topic"),
            ("", "-c new main"),
            ("", "-c new -t main"),
            ("", "-c new -t"),
            ("", "-c new --no-track origin/topic"),
            ("", "-c new origin/topic~0"),
            ("", "-t origin/topic"),
            ("", "-t backup/deep/er"),
            (
                "git config branch.autoSetupMerge simple",
                "-c new origin/topic",
            ),
            (
                "git config branch.autoSetupMerge simple",
                "-c topic origin/topic",
            ),
            ("git config branch.autoSetupMerge always", "-c new"),
            (
                "git config branch.autoSetupMerge always; git config branch.autoSetupRebase local",
                "-c new",
            ),
            (
                "git config branch.main.remote .; git config branch.main.merge x",
                "-C main origin/topic",
            ),
            (
                "printf '[branch \"new\"]\\n\\tdescription = x\\n' >>.git/config",
                "-c new main",
            ),
            (
                "git branch -q new origin/main; git config user.name x",
                "-C new origin/topic",
            ),
            (
                "git config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/x/*'; \
                 git update-ref refs/remotes/origin/x/far main",
                "far",
            ),
        ],
    );
    // Git has changed the files when it finds out.
    repo.fail(&["switch", "-c", "new", "-t", "origin/topic~0"], 128);
    assert_eq!(repo.read("file"), "3\n");
    let output = repo.fail(&["switch", "shared"], 128);
    assert!(output.contains("'shared' matched multiple (2) remote tracking branches"));
    assert!(output.contains("ink switch --track "), "{output}");
}

#[test]
fn the_upstream_is_compared() {
    let repo = remotes_repo("switch-tracking");
    let track = "git branch -q work origin/topic";
    let commit = "git switch -q work; git commit -q --allow-empty -m x; git switch -q main";
    let later = "git update-ref refs/remotes/origin/topic main";
    let merge = "git switch -q work; git merge -q --no-ff -m m main; git switch -q main";
    for prepare in [
        track.to_owned(),
        format!("{track}; {commit}"),
        format!("{track}; {commit}; {commit}"),
        format!("{track}; {later}"),
        format!("{track}; git update-ref refs/remotes/origin/topic main~2"),
        format!("{track}; {commit}; {later}"),
        format!("{track}; {commit}; {merge}"),
        format!("{track}; {commit}; {later}; git config advice.statusHints false"),
        format!("{track}; git update-ref -d refs/remotes/origin/topic"),
        "git branch -q -t work main".to_owned(),
        "git branch -q work; git config branch.work.remote origin".to_owned(),
        "git branch -q work; git config branch.work.merge refs/heads/topic; \
         git config branch.work.remote nowhere"
            .to_owned(),
    ] {
        compare(&repo, &prepare, "work");
    }
    compare(&repo, &format!("{track}; git switch -q work"), "work");
    compare(
        &repo,
        &format!("{track}; git switch -q work"),
        "-C work main",
    );
    compare(&repo, track, "-d work");
}

#[test]
fn unfinished_operations_stop_the_switch() {
    let repo = files_repo("switch-unfinished");
    compare_all(
        &repo,
        &[
            ("git rev-parse other >.git/MERGE_HEAD", "other"),
            (
                "mkdir -p .git/rebase-apply; touch .git/rebase-apply/applying",
                "other",
            ),
            ("mkdir -p .git/rebase-apply", "other"),
            ("mkdir -p .git/rebase-merge", "-c new"),
            ("git rev-parse other >.git/CHERRY_PICK_HEAD", "other"),
            ("git rev-parse other >.git/REVERT_HEAD", "other"),
            ("git bisect start", "other"),
            (
                "echo x >.git/MERGE_MSG; echo x >.git/SQUASH_MSG; echo no-ff >.git/MERGE_MODE",
                "other",
            ),
        ],
    );
}

#[test]
fn other_worktrees_keep_their_branches() {
    let repo = files_repo("switch-worktrees");
    let add = "git worktree add -q linked other 2>/dev/null; echo linked >.git/info/exclude";
    compare_all(
        &repo,
        &[
            (add, "other"),
            (add, "-d other"),
            (add, "-c new other"),
            (add, "-C other"),
            (add, "--ignore-other-worktrees other"),
        ],
    );
}

#[test]
fn hooks_run() {
    let repo = files_repo("switch-hooks");
    for event in ["post-index-change", "post-checkout"] {
        let script = format!("#!/bin/sh\necho {event} \"$@\" $GIT_INDEX_FILE >>.git/log\n");
        repo.write_script(&format!(".git/hooks/{event}"), &script);
    }
    compare_all(
        &repo,
        &[
            ("", "other"),
            ("", "-c new"),
            ("", "-d"),
            ("", "--orphan empty"),
            ("echo 'exit 3' >>.git/hooks/post-checkout", "other"),
            ("echo x >>changed", "other"),
            ("git switch -q --orphan empty; rm .git/log", "main"),
        ],
    );
    repo.git(&["switch", "-q", "-d"]);
    std::fs::remove_file(repo.path(".git/log")).unwrap();
    let output = repo.run(INK, &["switch", "--no-hooks", "other"], b"");
    assert!(output.status.success());
    assert!(!repo.path(".git/log").exists());

    // This one can object.
    let script = "#!/bin/sh\ntest $1 != prepared\n";
    repo.write_script(".git/hooks/reference-transaction", script);
    repo.fail(&["switch", "main"], 128);
    assert_eq!(repo.read(".git/HEAD"), "ref: refs/heads/other\n");
}

#[test]
fn what_is_not_supported_changes_nothing() {
    let repo = files_repo("switch-refused");
    for (key, value) in [("core.ignoreCase", "true"), ("core.sparseCheckout", "true")] {
        repo.git(&["config", key, value]);
        let output = repo.fail(&["switch", "other"], 128);
        assert!(output.contains(key), "{output}");
        repo.git(&["config", "--unset", key]);
    }
    repo.git(&["config", "branch.autoSetupMerge", "inherit"]);
    repo.fail(&["switch", "-c", "new", "main"], 128);
    assert_eq!(repo.git(&["branch", "--list", "new"]), "");
    assert_eq!(repo.read(".git/HEAD"), "ref: refs/heads/main\n");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn trees_cannot_write_elsewhere() {
    let repo = Repo::new("switch-hostile");
    shell(&repo, "echo one >file; git add .; git commit -qm one");
    let blob = repo.git(&["hash-object", "-w", "file"]);
    let blob = blob.trim_end();
    let tree = |entries: &[(&str, &str, &str)]| {
        let digits = |hex: &str| -> Vec<u8> {
            let pairs = (0..hex.len()).step_by(2);
            pairs
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
                .collect()
        };
        let data: Vec<u8> = entries
            .iter()
            .flat_map(|(mode, name, oid)| {
                [format!("{mode} {name}\0").as_bytes(), &digits(oid)].concat()
            })
            .collect();
        let args = ["hash-object", "-w", "--literally", "-t", "tree", "--stdin"];
        let output = repo.run("git", &args, &data);
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    };
    let inner = tree(&[("100755", "hook", blob)]);
    let link = repo.run("git", &["hash-object", "-w", "--stdin"], b".git");
    let link = String::from_utf8(link.stdout).unwrap();
    for entries in [
        [("40000", ".git", &inner[..])].as_slice(),
        &[("40000", "..", &inner)],
        &[("40000", ".GIT", &inner)],
        &[("100644", "a/../../b", blob)],
        &[("120000", "x", link.trim_end()), ("40000", "x", &inner)],
    ] {
        let commit = repo.git(&["commit-tree", "-m", "x", &tree(entries)]);
        let result = repo.run(INK, &["switch", "-d", commit.trim_end()], b"");
        if entries[0].1 == ".GIT" && result.status.success() {
            // This is only refused if the file system ignores case.
            repo.git(&["switch", "-qf", "main"]);
            continue;
        }
        assert_eq!(result.status.code(), Some(128), "{entries:?}: {result:?}");
        assert!(!repo.path(".git/hook").exists());
        assert!(!repo.path("x").exists());
        assert_eq!(repo.git(&["status", "--porcelain"]), "");
    }
}
