use super::*;
use crate::guarded::{Asked, BUILT_IN, GuardedSet, SAVED_KEYS, SECRET_READ_CATEGORIES};
use recode_core::config::GateSettings;

fn dirs() -> GuardDirs {
    GuardDirs {
        home: vec![
            PathBuf::from("/Users/Ada [x] É"),
            PathBuf::from("/Volumes/Homes/Ada"),
        ],
        roots: vec![PathBuf::from("/Work/App")],
        config: vec![PathBuf::from("/Users/Ada [x] É/.config/recode")],
        data: vec![PathBuf::from("/Users/Ada [x] É/.local/share/recode")],
    }
}

/// Paths that fit the built-in patterns, and ones that just miss them.
fn paths() -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for built_in in BUILT_IN.iter().chain([&SAVED_KEYS]) {
        for source in built_in.patterns.iter().chain(built_in.except) {
            for glob in expand(source, &dirs()) {
                let written = glob.replace("[[]", "[").replace("[]]", "]");
                for (inside, rest) in [("one", "two"), ("a/b", "c/d"), ("", "")] {
                    let path = written
                        .replace("/**/", &format!("/{inside}/"))
                        .replace("/**", &format!("/{rest}"))
                        .replace("**/", &format!("/Work/{inside}/"))
                        .replace('*', "Name");
                    paths.extend([
                        format!("{path}x"),
                        format!("{path}/"),
                        format!("{path}/below"),
                        path.replacen('.', "", 1),
                        path.trim_start_matches('/').to_string(),
                        path,
                    ]);
                }
            }
        }
    }
    paths.extend(["", "/", "/Work/App/src/Main.rs", "/Work/App/.gitignore"].map(String::from));
    paths
}

/// `path` with the case of some letters changed, a different choice for each `seed`; 0 changes none.
fn recased(path: &str, seed: usize) -> String {
    if seed == 0 {
        return path.to_string();
    }
    path.char_indices()
        .map(
            |(index, letter)| match (index * 7 + seed * 5) % (seed + 1) {
                0 => letter.to_ascii_uppercase(),
                1 => letter.to_ascii_lowercase(),
                _ => letter,
            },
        )
        .collect()
}

/// The list as it was before patterns were kept in lower case: each category as globs that ignore
/// case, all compiled up front. For reads, only the secret categories and the saved keys count.
fn guards_as_before(
    case_insensitive: bool,
    is_secret_read: bool,
) -> impl Fn(&Path) -> Option<(String, String)> {
    let compiled: Vec<_> = BUILT_IN
        .iter()
        .filter(|built_in| !is_secret_read || SECRET_READ_CATEGORIES.contains(&built_in.id))
        .chain(is_secret_read.then_some(&SAVED_KEYS))
        .map(|built_in| {
            let glob = |text: &str| {
                GlobBuilder::new(text)
                    .literal_separator(true)
                    .case_insensitive(case_insensitive)
                    .build()
                    .unwrap()
                    .compile_matcher()
            };
            let patterns: Vec<(&str, GlobMatcher)> = built_in
                .patterns
                .iter()
                .flat_map(|source| {
                    expand(source, &dirs())
                        .into_iter()
                        .map(move |text| (*source, glob(&text)))
                })
                .collect();
            let except: Vec<GlobMatcher> = built_in.except.iter().map(|text| glob(text)).collect();
            (built_in.id, patterns, except)
        })
        .collect();
    move |path| {
        compiled.iter().find_map(|(id, patterns, except)| {
            if except.iter().any(|matcher| matcher.is_match(path)) {
                return None;
            }
            let (source, _) = patterns.iter().find(|(_, one)| one.is_match(path))?;
            Some((id.to_string(), source.to_string()))
        })
    }
}

#[test]
fn the_list_guards_the_same_paths_as_when_all_was_compiled_up_front() {
    for (case_insensitive, is_secret_read) in
        [(false, false), (false, true), (true, false), (true, true)]
    {
        let set = GuardedSet::new(&GateSettings::default(), &dirs(), case_insensitive).unwrap();
        let before = guards_as_before(case_insensitive, is_secret_read);
        let asked = match is_secret_read {
            true => Asked::Secrets,
            false => Asked::Everything,
        };
        let (mut guarded, mut open) = (0, 0);
        for path in paths() {
            for seed in 0..4 {
                let path = recased(&path, seed);
                let path = Path::new(&path);
                let now = set
                    .check_form_with(path, asked)
                    .map(|(category, _, source)| (category, source));
                assert_eq!(
                    now,
                    before(path),
                    "{path:?}, {case_insensitive}, {is_secret_read}"
                );
                if now.is_some() {
                    guarded += 1;
                } else {
                    open += 1;
                }
            }
        }
        assert!(guarded > 500 && open > 500, "{guarded} guarded, {open} not");
    }
}

#[test]
fn nothing_is_compiled_before_a_path_is_compared_and_a_matcher_only_for_a_hit() {
    let set = GuardedSet::new(&GateSettings::default(), &dirs(), true).unwrap();
    let matchers = |set: &GuardedSet| {
        set.categories
            .iter()
            .chain([&set.saved_keys])
            .flat_map(|category| &category.patterns)
            .filter(|pattern| pattern.matcher.get().is_some())
            .count()
    };
    let compiled = |category: &&Category| category.sets.get().is_some();
    assert_eq!(set.categories.iter().filter(compiled).count(), 0);
    assert!(set.saved_keys.sets.get().is_none());
    assert_eq!(matchers(&set), 0);

    assert!(!set.is_guarded(Path::new("/Work/App/src/main.rs")));
    assert_eq!(
        set.categories.iter().filter(compiled).count(),
        BUILT_IN.len()
    );
    assert_eq!(
        matchers(&set),
        0,
        "a path that is not guarded needs no name"
    );

    assert!(set.is_guarded(Path::new("/Work/App/.env")));
    assert_eq!(matchers(&set), 1);
    let read = "only a read is compared with them";
    assert!(set.saved_keys.sets.get().is_none(), "{read}");
}

#[test]
fn a_category_that_cannot_be_compiled_guards_every_path() {
    let category = Category {
        id: "env_files",
        what: "",
        patterns: Vec::new(),
        except: Vec::new(),
        sets: OnceLock::from(None),
    };
    let path = Candidate::new("/Work/App/src/main.rs");
    assert_eq!(category.guarding(&path, |_| false), Some(UNREADABLE_LIST));
    assert!(category.fits(&path));
}

#[test]
fn built_in_patterns_hold_nothing_that_lower_case_would_change() {
    // In a class such as `[A-z]`, lower case would change what is matched.
    for built_in in BUILT_IN.iter().chain([&SAVED_KEYS]) {
        for source in built_in.patterns.iter().chain(built_in.except) {
            assert!(!source.contains(['[', '\\']), "{source}");
        }
    }
}

/// The files a confined command cannot see are found whatever the case of their names.
#[test]
fn saved_keys_are_hidden_whatever_the_case_where_case_does_not_count() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("Data");
    std::fs::create_dir(&data).unwrap();
    for name in ["Secrets.JSON", "chatgpt-auth.json", "recode.db"] {
        std::fs::write(data.join(name), "x").unwrap();
    }
    let dirs = GuardDirs {
        data: vec![data],
        ..GuardDirs::default()
    };
    for (case_insensitive, hidden) in [
        (true, vec!["Secrets.JSON", "chatgpt-auth.json"]),
        (false, vec!["chatgpt-auth.json"]),
    ] {
        let set = GuardedSet::new(&GateSettings::default(), &dirs, case_insensitive).unwrap();
        let mut names: Vec<_> = set
            .saved_key_files()
            .iter()
            .filter_map(|path| Some(path.file_name()?.to_str()?.to_owned()))
            .collect();
        names.sort();
        assert_eq!(names, hidden, "{case_insensitive}");
    }
}
