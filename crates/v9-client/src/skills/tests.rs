use super::*;
use std::io::Write;

/// A fresh empty folder for one test.
fn temp(name: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("v9-skills-{name}-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A skill folder `name` in `root` with the given SKILL.md text.
fn make(root: &Path, name: &str, text: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), text).unwrap();
    dir
}

fn with(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n\nDo the thing.\n")
}

#[test]
fn the_front_matter_is_read_the_way_skill_files_write_it() {
    let (f, body) = front_matter("---\nname: plain-one\ndescription: 'It''s quoted: with a colon'\nversion: 0.22.0\nuser-invocable: true\nmetadata:\n  short-description: nested\n  requires:\n    bins:\n      - dws\n---\n\n# Title\n");
    assert_eq!(f["name"], "plain-one");
    assert_eq!(f["description"], "It's quoted: with a colon");
    assert_eq!(f["version"], "0.22.0");
    assert!(!f.contains_key("metadata") && !f.contains_key("short-description"), "nested maps are not read");
    assert_eq!(body.trim(), "# Title");

    let (f, _) = front_matter("---\r\nname: crlf\r\ndescription: \"say \\\"hi\\\"\"\r\n---\r\nbody");
    assert_eq!((f["name"].as_str(), f["description"].as_str()), ("crlf", "say \"hi\""));

    // blocks and values that go on in the next lines
    let (f, _) = front_matter("---\ndescription: >\n  first line\n  second line\n\nname: folded\n---\n");
    assert_eq!(f["description"], "first line second line");
    assert_eq!(f["name"], "folded");
    let (f, _) = front_matter("---\ndescription: |\n  keep\n  lines\nname: literal\n---\n");
    assert_eq!(f["description"], "keep\nlines");
    let (f, _) = front_matter("---\ndescription: starts here\n  and goes on\nname: wrapped\n---\n");
    assert_eq!(f["description"], "starts here and goes on");

    // no front matter, or one that never closes: the whole text is the body
    let (f, body) = front_matter("# Just text\n");
    assert!(f.is_empty() && body == "# Just text\n");
    let (f, body) = front_matter("---\nname: open\nno end");
    assert!(f.is_empty() && body.starts_with("---"));
    let (f, _) = front_matter("\u{feff}---\nname: bom\n---\n");
    assert_eq!(f["name"], "bom");
}

#[test]
fn skills_are_found_by_scope_without_repeats() {
    let base = temp("scan");
    let (project, mine, home, system) = (base.join("project"), base.join("v9"), base.join("home"), base.join("system"));
    make(&project, "local-only", &with("local-only", "for this project"));
    make(&project, "shared", &with("shared", "the project's version"));
    make(&mine, "added-one", &with("added-one", "added through V9"));
    make(&home, "shared", &with("shared", "the user's version"));
    let real = make(&home, "personal-one", &with("personal-one", "the user's own"));
    make(&home, "no-description", "---\nname: no-description\n---\n\n# Heading\n\nFirst words of the text.\n");
    make(&home, ".hidden", &with("hidden", "never listed"));
    std::fs::create_dir_all(home.join("not-a-skill")).unwrap();
    make(&system, "sys-one", &with("sys-one", "from Codex"));
    // a link to a skill of another folder is the same skill
    let links = base.join("links");
    std::fs::create_dir_all(&links).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, links.join("personal-one")).unwrap();

    let all = scan_roots(&[(links.clone(), Scope::Personal, Audience::All), (home.clone(), Scope::Personal, Audience::All), (system, Scope::System, Audience::All), (mine, Scope::Added, Audience::All), (project, Scope::Project, Audience::All)]);
    let names: Vec<(&str, Scope)> = all.iter().map(|s| (s.name.as_str(), s.scope)).collect();
    assert_eq!(
        names,
        [("local-only", Scope::Project), ("shared", Scope::Project), ("added-one", Scope::Added), ("no-description", Scope::Personal), ("personal-one", Scope::Personal), ("shared", Scope::Personal), ("sys-one", Scope::System)],
        "scope first, then name; both `shared` are listed; the linked skill counts once"
    );
    // of two with one name an agent gets the first: the project's
    let given = announced_from(&all, &[], &[], None);
    assert_eq!(given.iter().filter(|s| s.name == "shared").map(|s| s.description.as_str()).collect::<Vec<_>>(), ["the project's version"]);
    let by = |n: &str| all.iter().find(|s| s.name == n).unwrap();
    assert_eq!(by("no-description").description, "First words of the text.");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn codex_system_skills_start_off_and_choices_win() {
    let base = temp("choices");
    let skill = |scope| Skill { id: "/a".into(), name: "a".into(), description: String::new(), dir: base.clone(), scope, audience: Audience::All };
    assert!(enabled_in(&[], &skill(Scope::Personal)));
    assert!(enabled_in(&[], &skill(Scope::Added)));
    assert!(!enabled_in(&[], &skill(Scope::System)));
    assert!(enabled_in(&[("/a".into(), true)], &skill(Scope::System)));
    assert!(!enabled_in(&[("/a".into(), false)], &skill(Scope::Personal)));
    assert!(enabled_in(&[("/other".into(), false)], &skill(Scope::Personal)));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn only_enabled_skills_are_announced_and_only_so_many() {
    let mk = |i: usize, scope| Skill { id: format!("/s{i}"), name: format!("s{i}"), description: "d".into(), dir: PathBuf::from("/"), scope, audience: Audience::All };
    let all: Vec<Skill> = (0..70).map(|i| mk(i, Scope::Personal)).chain([mk(100, Scope::System)]).collect();
    let announced = announced_from(&all, &[("/s0".into(), false)], &[], None);
    assert_eq!(announced.len(), MAX_ANNOUNCED);
    assert!(announced.iter().all(|s| s.name != "s0" && s.name != "s100"));
}

#[test]
fn the_agent_gets_the_skill_text_then_its_files_and_cannot_leave_the_folder() {
    let base = temp("tool");
    let dir = make(&base, "tidy", &with("tidy", "Tidies things"));
    std::fs::create_dir_all(dir.join("scripts")).unwrap();
    std::fs::write(dir.join("scripts/run.sh"), "echo tidy\n").unwrap();
    std::fs::write(base.join("secret.txt"), "outside").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.join("secret.txt"), dir.join("leak.txt")).unwrap();
    let usable = scan_roots(&[(base.clone(), Scope::Personal, Audience::All)]);
    assert_eq!(usable.len(), 1);

    let text = answer(&usable, "tidy", None).unwrap()["text"].as_str().unwrap().to_string();
    assert!(text.starts_with("Skill tidy\nFolder on the user's computer: "), "{text}");
    assert!(text.contains("- scripts/run.sh") && text.contains("Do the thing."), "{text}");
    assert!(!text.contains("description: Tidies"), "the front matter is not repeated: {text}");
    // names are not case sensitive; the file of a skill is read as text
    assert_eq!(answer(&usable, "TIDY", Some("scripts/run.sh")).unwrap()["text"], "echo tidy\n");
    // out of the folder: up, absolute, through a link
    for bad in ["../secret.txt", "/etc/hosts", "scripts/../../secret.txt", "leak.txt"] {
        assert!(answer(&usable, "tidy", Some(bad)).is_err(), "{bad} must not be readable");
    }
    // a name that is not there says what is
    let err = answer(&usable, "nope", None).unwrap_err();
    assert!(err.contains("nope") && err.contains("tidy"), "{err}");
    assert!(answer(&[], "tidy", None).unwrap_err().contains("none"));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_folder_with_skills_is_added_and_a_skill_added_twice_is_refused() {
    let base = temp("install");
    let (src, dest) = (base.join("src"), base.join("dest"));
    make(&src, "one", &with("one", "first"));
    let two = make(&src.join("nested/deeper"), "two", &with("Two Skill", "second"));
    std::fs::create_dir_all(two.join("assets")).unwrap();
    std::fs::write(two.join("assets/a.txt"), "x").unwrap();
    std::fs::create_dir_all(src.join("node_modules/x")).unwrap();
    std::fs::write(src.join("node_modules/x/SKILL.md"), with("never", "never")).unwrap();

    let mut names = install_dir(&src, &dest).unwrap();
    names.sort();
    assert_eq!(names, ["Two Skill", "one"]);
    assert!(dest.join("two-skill/assets/a.txt").is_file() && dest.join("one/SKILL.md").is_file());
    assert!(!dest.join("never").exists());
    // the same again changes nothing and says why
    let err = install_dir(&src, &dest).unwrap_err();
    assert!(err.contains("added already"), "{err}");
    // a single skill folder
    let single = make(&base.join("single"), "solo", &with("solo", "alone"));
    assert_eq!(install_dir(&single, &dest).unwrap(), ["solo"]);
    // nothing to add
    let empty = base.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert!(install_dir(&empty, &dest).unwrap_err().contains("No SKILL.md"));
    let _ = std::fs::remove_dir_all(&base);
}

/// A zip with these (path, content) entries, in memory.
fn zipped(entries: &[(&str, &str)]) -> std::io::Cursor<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default();
        for (path, text) in entries {
            zip.start_file(*path, options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    out.set_position(0);
    out
}

#[test]
fn skills_come_out_of_a_zip_and_a_zip_cannot_write_outside_its_folder() {
    let base = temp("zip");
    let dest = base.join("dest");
    // the way GitHub packs a repository: one folder with everything in it
    let repo = zipped(&[("repo-main/README.md", "hi"), ("repo-main/skills/pdf/SKILL.md", &with("pdf", "makes pdfs")), ("repo-main/skills/pdf/run.py", "print(1)"), ("repo-main/skills/docx/SKILL.md", &with("docx", "makes docs"))]);
    let mut names = install_zip(repo, &dest, None).unwrap();
    names.sort();
    assert_eq!(names, ["docx", "pdf"]);
    assert!(dest.join("pdf/run.py").is_file());
    assert!(std::fs::read_dir(&dest).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with('.')), "the scratch folder is gone");

    // a link to one folder of the repository
    let repo = zipped(&[("repo-main/skills/pdf/SKILL.md", &with("pdf", "makes pdfs")), ("repo-main/skills/docx/SKILL.md", &with("docx", "makes docs"))]);
    let dest2 = base.join("dest2");
    assert_eq!(install_zip(repo, &dest2, Some("skills/docx")).unwrap(), ["docx"]);
    assert!(!dest2.join("pdf").exists());
    let repo = zipped(&[("repo-main/a/SKILL.md", &with("a", "a"))]);
    assert!(install_zip(repo, &base.join("dest3"), Some("missing")).unwrap_err().contains("no folder missing"));

    // `..` in a name
    let evil = zipped(&[("../evil.txt", "boo"), ("ok/SKILL.md", &with("ok", "ok"))]);
    assert!(install_zip(evil, &base.join("dest4"), None).is_err());
    assert!(!base.join("evil.txt").exists());
    // not a zip at all
    assert!(install_zip(std::io::Cursor::new(b"plain text".to_vec()), &base.join("dest5"), None).unwrap_err().contains("not a zip"));
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn links_are_turned_into_the_zip_to_fetch() {
    let zip = |o: &str, r: &str, rest: &str| format!("https://codeload.github.com/{o}/{r}/zip/{rest}");
    assert_eq!(download_address("https://github.com/acme/skills").unwrap(), (zip("acme", "skills", "HEAD"), None));
    assert_eq!(download_address(" https://github.com/acme/skills.git/ ").unwrap(), (zip("acme", "skills", "HEAD"), None));
    assert_eq!(download_address("https://github.com/acme/skills/tree/dev/skills/pdf").unwrap(), (zip("acme", "skills", "refs/heads/dev"), Some("skills/pdf".into())));
    assert_eq!(download_address("https://github.com/acme/skills/tree/main").unwrap(), (zip("acme", "skills", "refs/heads/main"), None));
    assert_eq!(download_address("https://example.com/files/pack.ZIP?dl=1").unwrap(), ("https://example.com/files/pack.ZIP?dl=1".into(), None));
    for bad in ["", "https://github.com/acme", "https://github.com/acme/skills/issues/3", "https://example.com/page", "ftp://x/a.zip", "http://example.com/a.zip", "not a link"] {
        assert!(download_address(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_new_skill_is_written_ready_to_fill_in_and_read_back() {
    let base = temp("create");
    let made = create(&base, "My Helper", "Use when: asked for help # now").unwrap();
    assert_eq!(made.name, "my-helper");
    assert_eq!(made.description, "Use when: asked for help # now");
    assert_eq!(made.scope, Scope::Added);
    let text = std::fs::read_to_string(base.join("my-helper/SKILL.md")).unwrap();
    assert!(text.starts_with("---\nname: my-helper\ndescription: 'Use when: asked for help # now'\n---"), "{text}");
    assert!(create(&base, "My Helper", "").unwrap_err().contains("exists already"));
    assert!(create(&base, "  ", "x").is_err());
    // no description: a place-holder the user fills in
    assert_eq!(create(&base, "bare", "").unwrap().description, "Use when …");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn only_skills_added_through_v9_can_be_removed() {
    let base = temp("remove");
    let (mine, theirs) = (base.join("mine"), base.join("theirs"));
    let added = create(&mine, "gone", "x").unwrap();
    let other = read_skill(&make(&theirs, "keep", &with("keep", "x")), Scope::Personal, Audience::All).unwrap();
    assert!(remove(&other, &mine).is_err());
    assert!(theirs.join("keep/SKILL.md").is_file());
    remove(&added, &mine).unwrap();
    assert!(!mine.join("gone").exists());
    // the folder of all of them is not a skill
    let root = Skill { dir: std::fs::canonicalize(&mine).unwrap(), ..added };
    assert!(remove(&root, &mine).is_err());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn agents_are_told_apart_by_the_name_of_their_connection() {
    for (name, agent) in [("Claude", Some(Agent::Claude)), ("claude-agent-acp", Some(Agent::Claude)), ("Codex", Some(Agent::Codex)), ("ChatGPT", Some(Agent::Codex)), ("gpt-5", Some(Agent::Codex)), ("Gemini", None), ("", None)] {
        assert_eq!(Agent::of(name), agent, "{name:?}");
    }
    for a in [Audience::All, Audience::Claude, Audience::Codex] {
        assert_eq!(Audience::from_code(a.code()), Some(a));
    }
    assert_eq!(Audience::from_code("gemini"), None);
}

#[test]
fn a_skill_is_for_the_agent_whose_folder_it_really_lives_in() {
    let base = temp("audience");
    let (claude, codex, agents, elsewhere) = (base.join(".claude/skills"), base.join(".codex/skills"), base.join(".agents/skills"), base.join("dotfiles/skills"));
    make(&claude, "for-claude", &with("for-claude", "c"));
    make(&codex, "for-codex", &with("for-codex", "x"));
    make(&agents, "for-all", &with("for-all", "a"));
    make(&codex.join(".system"), "sys", &with("sys", "s"));
    make(&elsewhere, "linked-claude", &with("linked-claude", "l"));
    #[cfg(unix)]
    {
        // what Claude's folder links to from the shared folder is the shared folder's; a link to some other place takes the folder it is in
        std::os::unix::fs::symlink(agents.join("for-all"), claude.join("for-all")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("linked-claude"), claude.join("linked-claude")).unwrap();
    }
    let all = scan_roots(&[(agents.clone(), Scope::Personal, Audience::All), (claude.clone(), Scope::Personal, Audience::Claude), (codex.clone(), Scope::Personal, Audience::Codex), (codex.join(".system"), Scope::System, Audience::Codex)]);
    let who = |n: &str| all.iter().find(|s| s.name == n).unwrap_or_else(|| panic!("{n} is listed")).audience;
    assert_eq!(who("for-claude"), Audience::Claude);
    assert_eq!(who("for-codex"), Audience::Codex);
    assert_eq!(who("for-all"), Audience::All);
    assert_eq!(who("sys"), Audience::Codex);
    #[cfg(unix)]
    assert_eq!(who("linked-claude"), Audience::Claude);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn an_agent_is_given_only_the_skills_for_it() {
    let mk = |name: &str, scope, audience| Skill { id: format!("/{scope:?}/{name}/{audience:?}"), name: name.into(), description: format!("{audience:?}"), dir: PathBuf::from("/"), scope, audience };
    let all = [
        mk("both", Scope::Project, Audience::All),
        mk("c-only", Scope::Personal, Audience::Claude),
        mk("x-only", Scope::Personal, Audience::Codex),
        // two skills of one name, one for each agent: each agent has its own
        mk("same", Scope::Personal, Audience::Claude),
        mk("same", Scope::Personal, Audience::Codex),
        // and one for all, after the project's: the project's stays
        mk("both", Scope::Personal, Audience::All),
    ];
    let names = |agent| announced_from(&all, &[], &[], agent).iter().map(|s| format!("{}:{}", s.name, s.description)).collect::<Vec<_>>();
    assert_eq!(names(Some(Agent::Claude)), ["both:All", "c-only:Claude", "same:Claude"]);
    assert_eq!(names(Some(Agent::Codex)), ["both:All", "x-only:Codex", "same:Codex"]);
    assert_eq!(names(None), ["both:All"], "an agent that is neither gets what is for all");
    // the user says who a skill is for: that wins over its place
    let moved = [(all[1].id.clone(), "codex".to_string()), (all[0].id.clone(), "claude".to_string()), (all[2].id.clone(), "nonsense".to_string())];
    let for_claude = announced_from(&all, &[], &moved, Some(Agent::Claude)).iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    let for_codex = announced_from(&all, &[], &moved, Some(Agent::Codex)).iter().map(|s| s.name.clone()).collect::<Vec<_>>();
    assert_eq!(for_claude, ["both", "same"], "`both` is Claude's now (the other `both` is for all), `c-only` went to Codex");
    assert!(for_codex.contains(&"c-only".to_string()) && for_codex.contains(&"x-only".to_string()), "{for_codex:?}");
    assert!(!for_codex.iter().any(|n| n == "both") || for_codex.iter().filter(|n| *n == "both").count() == 1);
    // a word that is not an audience changes nothing
    assert_eq!(audience_in(&moved, &all[2]), Audience::Codex);
    // switched off for everyone, wherever it is for
    assert!(announced_from(&all, &[(all[1].id.clone(), false)], &[], Some(Agent::Claude)).iter().all(|s| s.name != "c-only"));
}

#[test]
fn a_message_names_skills_with_an_at_sign() {
    let mk = |name: &str| Skill { id: format!("/{name}"), name: name.into(), description: String::new(), dir: PathBuf::from("/"), scope: Scope::Personal, audience: Audience::All };
    let usable = [mk("pdf-maker"), mk("Two Words"), mk("deploy_it")];
    assert_eq!(mentioned("make it with @pdf-maker please", &usable), ["pdf-maker"]);
    assert_eq!(mentioned("@DEPLOY_IT then @pdf-maker again", &usable), ["deploy_it", "pdf-maker"]);
    assert!(mentioned("@pdf-maker, then", &usable).is_empty(), "a name with a comma after it is another word");
    assert_eq!(mentioned("@pdf-maker @deploy_it @pdf-maker", &usable), ["pdf-maker", "deploy_it"]);
    // not a skill, not a word of its own, or a name that cannot be typed after an @
    assert!(mentioned("@pdf mail me@pdf-maker @Two @Two-Words", &usable).is_empty());
    assert!(mentionable("a-b_c1") && !mentionable("two words") && !mentionable("") && !mentionable("a.b") && !mentionable("技能"));
    assert!(use_prompt(&["a".into(), "b".into()]).ends_with("follow it: a, b."));
}

/// Looks at the skills of the computer the test runs on. `cargo test -p v9-client skills_of_this_computer -- --ignored --nocapture`
#[test]
#[ignore = "reads this computer's skill folders"]
fn skills_of_this_computer() {
    let all = scan(None);
    for s in &all {
        println!("{:?} | {:?} | {} | {}", s.scope, s.audience, s.name, s.dir.display());
    }
    for (label, agent) in [("Claude", Some(Agent::Claude)), ("Codex", Some(Agent::Codex)), ("other", None)] {
        let given = announced_from(&all, &[], &[], agent);
        println!("GIVEN {label}: {}", given.iter().map(|s| s.name.as_str()).collect::<Vec<_>>().join(", "));
    }
}
