use lb_rs::tools::{Outcome, Scope, Tools, schemas};
use serde_json::{Value, json};
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use test_utils::*;

type TestTools = Tools<InMemoryServer>;

async fn write(lb: &Lb, path: &str, text: &str) -> uuid::Uuid {
    let file = lb.create_at_path(path).await.unwrap();
    lb.write_document(file.id, text.as_bytes()).await.unwrap();
    file.id
}

async fn call(tools: &mut TestTools, name: &str, args: Value) -> (String, bool) {
    match tools.call(name, &args).await {
        Outcome::Done { text, ok } => (text, ok),
        Outcome::Abort { text } => panic!("unexpected abort: {text}"),
    }
}

async fn small_vault() -> Lb {
    let lb = test_core_with_account().await;
    write(&lb, "/home/todo.md", "# Todo\n\n- milk\n").await;
    write(&lb, "/home/notes/plan.md", "# Plan\n\nShip Chat soon\n\n## Later\n\nvoice\n").await;
    write(&lb, "/home/team/public.md", "hello team").await;
    write(&lb, "/home/team/secret/keys.md", "the team keys").await;
    write(&lb, "/home/team/.agentignore", "secret/\n").await;
    write(&lb, "/elsewhere/x.md", "x marks the team").await;
    lb
}

#[tokio::test]
async fn reads_stay_inside_the_scope() {
    let lb = small_vault().await;
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    assert_eq!(call(&mut tools, "list", json!({})).await.0, "notes/\nteam/\ntodo.md");
    assert_eq!(
        call(&mut tools, "list", json!({"path": "/home/team/"}))
            .await
            .0,
        "public.md"
    );
    let (text, ok) = call(&mut tools, "list", json!({"path": "/"})).await;
    assert!(!ok && text.contains("outside the folders you can work in (/home/)"), "{text}");

    let args = json!({"path": "/home/notes/plan.md", "section": "later"});
    assert_eq!(call(&mut tools, "read", args).await, ("## Later\n\nvoice".into(), true));
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/team/secret/keys.md"})).await;
    assert!(!ok && text == "/home/team/secret/keys.md does not exist", "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/elsewhere/x.md"})).await;
    assert!(!ok && text.contains("outside"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/notes"})).await;
    assert!(!ok && text.contains("list it instead"), "{text}");
}

#[tokio::test]
async fn search_is_lb_rs_search_over_what_the_scope_shows() {
    let lb = small_vault().await;
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let (hits, _) = call(&mut tools, "search", json!({"query": "ship chat"})).await;
    assert_eq!(hits, "/home/notes/plan.md\n  # Plan Ship Chat soon ## Later voice");
    let (hits, _) = call(&mut tools, "search", json!({"query": "team"})).await;
    assert_eq!(hits, "/home/team/public.md\n  hello team");
    let (hits, _) =
        call(&mut tools, "search", json!({"query": "plan", "folder": "/home/team"})).await;
    assert_eq!(hits, "no matches");
    let (hits, _) = call(&mut tools, "search", json!({"query": "todo"})).await;
    assert!(hits.starts_with("/home/todo.md"), "{hits}");

    let edit = json!({"path": "/home/todo.md", "old": "- milk", "new": "- milk\n- Zucchini"});
    assert!(call(&mut tools, "edit", edit).await.1);
    let (hits, _) = call(&mut tools, "search", json!({"query": "zucchini"})).await;
    assert_eq!(hits, "/home/todo.md\n  # Todo - milk - Zucchini");

    write(&lb, "/home/.agentignore", "todo.md\n").await;
    let (hits, _) = call(&mut tools, "search", json!({"query": "zucchini"})).await;
    assert_eq!(hits, "no matches");

    let (text, ok) = call(&mut tools, "search", json!({"query": " "})).await;
    assert!(!ok && text == "search needs a query");
}

#[tokio::test]
async fn writes_stay_inside_the_scope() {
    let lb = small_vault().await;
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    for (name, args) in [
        ("create", json!({"path": "/home/team/secret/new.md"})),
        ("move", json!({"path": "/home/todo.md", "to": "/home/team/secret/todo.md"})),
    ] {
        assert!(matches!(tools.call(name, &args).await, Outcome::Abort { .. }), "{name}");
    }
    let (text, ok) = call(&mut tools, "create", json!({"path": "/elsewhere/new.md"})).await;
    assert!(!ok && text.contains("outside"), "{text}");
    let (text, ok) = call(&mut tools, "create", json!({"path": "/home/todo.md"})).await;
    assert!(!ok && text == "/home/todo.md already exists", "{text}");
    let (text, ok) =
        call(&mut tools, "move", json!({"path": "/home/team", "to": "/home/crew"})).await;
    assert!(!ok && text.contains("can't be moved whole"), "{text}");

    let edit = json!({"path": "/home/todo.md", "old": "- milk", "new": "- milk\n- eggs"});
    assert_eq!(call(&mut tools, "edit", edit).await.0, "edited /home/todo.md (1 replacement)");
    assert!(
        call(&mut tools, "read", json!({"path": "/home/todo.md"}))
            .await
            .0
            .contains("- eggs")
    );
    let edit = json!({"path": "/home/todo.md", "old": "nope", "new": ""});
    let (text, ok) = call(&mut tools, "edit", edit).await;
    assert!(!ok && text.contains("not found"), "{text}");
    let edit = json!({"path": "/home/todo.md", "old": "- ", "new": "* "});
    let (text, ok) = call(&mut tools, "edit", edit).await;
    assert!(!ok && text.contains("appears 2 times"), "{text}");

    let (text, ok) =
        call(&mut tools, "create", json!({"path": "/home/new.md", "text": "fresh"})).await;
    let made = lb.get_by_path("/home/new.md").await.unwrap();
    assert!(ok && text == format!("created /home/new.md ({}/open/{})", url(), made.id), "{text}");
    let rename = json!({"path": "/home/new.md", "to": "/home/notes/deep/renamed.md"});
    assert!(call(&mut tools, "move", rename).await.1);
    assert_eq!(
        call(&mut tools, "list", json!({"path": "/home/notes"}))
            .await
            .0,
        "deep/\nplan.md"
    );
    let moved = json!({"path": "/home/notes/deep/renamed.md"});
    assert_eq!(call(&mut tools, "read", moved).await.0, "fresh");
}

#[tokio::test]
async fn delete_takes_notes_and_empty_folders() {
    let lb = small_vault().await;
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let (text, ok) = call(&mut tools, "delete", json!({"path": "/home/notes"})).await;
    assert!(!ok && text == "/home/notes is not empty; delete what is in it first", "{text}");
    let (text, ok) = call(&mut tools, "delete", json!({"path": "/home/team/secret"})).await;
    assert!(!ok && text.contains("does not exist"), "{text}");
    assert!(lb.get_by_path("/home/notes/plan.md").await.is_ok());

    assert!(
        call(&mut tools, "delete", json!({"path": "/home/notes/plan.md"}))
            .await
            .1
    );
    assert_eq!(
        call(&mut tools, "list", json!({"path": "/home/notes"}))
            .await
            .0,
        "(empty)"
    );
    assert!(
        call(&mut tools, "delete", json!({"path": "/home/notes/"}))
            .await
            .1
    );
    assert!(lb.get_by_path("/home/notes").await.is_err());
    assert_eq!(call(&mut tools, "list", json!({})).await.0, "team/\ntodo.md");
}

#[tokio::test]
async fn a_file_is_named_by_its_link_or_id_as_well_as_its_path() {
    let lb = small_vault().await;
    let plan = lb.get_by_path("/home/notes/plan.md").await.unwrap().id;
    let keys = lb
        .get_by_path("/home/team/secret/keys.md")
        .await
        .unwrap()
        .id;
    let outside = lb.get_by_path("/elsewhere/x.md").await.unwrap().id;
    let notes = lb.get_by_path("/home/notes").await.unwrap().id;
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let whole = "# Plan\n\nShip Chat soon\n\n## Later\n\nvoice\n";
    let short = plan.to_string()[..8].to_string();
    for named in [
        format!("lb://{plan}"),
        format!("https://app.lockbook.net/open/{plan}"),
        plan.to_string(),
        short,
    ] {
        assert_eq!(call(&mut tools, "read", json!({"path": named})).await.0, whole, "{named}");
    }
    let at_heading = json!({"path": format!("lb://{plan}#later")});
    assert_eq!(call(&mut tools, "read", at_heading).await.0, "## Later\n\nvoice");
    let no_such_heading = json!({"path": format!("lb://{plan}#gone")});
    assert_eq!(call(&mut tools, "read", no_such_heading).await.0, whole);

    let listed = call(&mut tools, "list", json!({"path": format!("lb://{notes}")})).await;
    assert_eq!(listed, ("plan.md".into(), true));
    let edit = json!({"path": format!("lb://{plan}"), "old": "voice", "new": "video"});
    assert_eq!(
        call(&mut tools, "edit", edit).await.0,
        "edited /home/notes/plan.md (1 replacement)"
    );

    let (text, ok) = call(&mut tools, "read", json!({"path": format!("lb://{keys}")})).await;
    assert!(!ok && text == format!("lb://{keys} does not exist"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": format!("lb://{outside}")})).await;
    assert!(!ok && text.contains("outside") && !text.contains("x.md"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": outside.to_string()[..8]})).await;
    assert!(!ok && !text.contains("x.md"), "{text}");
    let gone = uuid::Uuid::new_v4();
    let (text, ok) = call(&mut tools, "read", json!({"path": format!("lb://{gone}")})).await;
    assert!(!ok && text == format!("lb://{gone} does not exist"), "{text}");
}

#[tokio::test]
async fn a_scope_can_hold_more_folders_and_hide_a_path() {
    let lb = small_vault().await;
    write(&lb, "/home/talk.thread", "{}").await;
    let scope = Scope::new("/home/team").hiding("/home/team/public.md");
    let mut tools = Tools::new(lb.clone(), scope.clone());

    assert_eq!(call(&mut tools, "list", json!({})).await.0, "(empty)");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/team/public.md"})).await;
    assert!(!ok && text.contains("does not exist"), "{text}");
    let (text, ok) = call(&mut tools, "create", json!({"path": "/home/team/public.md"})).await;
    assert!(!ok && text.contains("is taken"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/elsewhere/x.md"})).await;
    assert!(!ok && text.contains("outside"), "{text}");

    tools.set_scope(scope.with_folder("/elsewhere"));
    assert_eq!(
        call(&mut tools, "read", json!({"path": "/elsewhere/x.md"}))
            .await
            .0,
        "x marks the team"
    );
    let (hits, _) = call(&mut tools, "search", json!({"query": "team"})).await;
    assert_eq!(hits, "/elsewhere/x.md\n  x marks the team");
    assert_eq!(call(&mut tools, "list", json!({})).await.0, "(empty)");

    let mut nowhere = Tools::new(lb.clone(), Scope::default());
    let (text, ok) = call(&mut nowhere, "list", json!({})).await;
    assert!(!ok && text == "there is no folder to list", "{text}");
}

#[tokio::test]
async fn instructions_come_from_the_root_down_to_the_working_folder() {
    let lb = test_core_with_account().await;
    write(&lb, "/AGENTS.md", "be brief").await;
    write(&lb, "/home/AGENTS.md", "  ").await;
    write(&lb, "/home/trips/AGENTS.md", "dates are ISO").await;
    write(&lb, "/home/trips/deeper/AGENTS.md", "not for here").await;
    write(&lb, "/elsewhere/AGENTS.md", "nor this").await;
    let tools = Tools::new(lb.clone(), Scope::new("/home/trips/"));
    let found = tools.instructions().await;
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    assert_eq!(found, [("/AGENTS.md", "be brief"), ("/home/trips/AGENTS.md", "dates are ISO")]);
}

#[tokio::test]
async fn long_files_read_in_parts_and_any_text_reads() {
    let lb = test_core_with_account().await;
    write(&lb, "/home/log.md", &"a line of the log\n".repeat(3000)).await;
    write(&lb, "/home/w2.csv", "year,wages\n2025,0\n").await;
    let long: String = (0..40)
        .map(|i| format!("# Part {i}\n\n{}\n\n", "words ".repeat(200)))
        .collect();
    write(&lb, "/home/long.md", &long).await;
    let blob = lb.create_at_path("/home/blob.bin").await.unwrap();
    lb.write_document(blob.id, &[0xff, 0xfe, 0x00, 0x9f])
        .await
        .unwrap();
    let photo = lb.create_at_path("/home/photo.png").await.unwrap();
    lb.write_document(photo.id, &[0; 2000]).await.unwrap();
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/log.md"})).await;
    assert!(ok && text.starts_with("a line of the log"), "{text}");
    assert!(text.ends_with("of 3000; read on with line 683)"), "{}", &text[text.len() - 60..]);
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/log.md", "line": 2990})).await;
    assert!(ok && text.ends_with("(lines 2990 to 3000 of 3000)"), "{text}");
    let args = json!({"path": "/home/log.md", "section": "Monday"});
    let (text, ok) = call(&mut tools, "read", args).await;
    assert!(!ok && text.contains("has no headings"), "{text}");

    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/long.md"})).await;
    assert!(ok && text.contains("is long") && text.contains("Part 39 ("), "{text}");
    let args = json!({"path": "/home/long.md", "section": "part 7"});
    assert!(
        call(&mut tools, "read", args)
            .await
            .0
            .starts_with("# Part 7\n")
    );

    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/w2.csv"})).await;
    assert!(ok && text.contains("2025,0"), "{text}");
    let edit = json!({"path": "/home/w2.csv", "old": "2025,0", "new": "2025,10"});
    assert!(call(&mut tools, "edit", edit).await.1);
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/blob.bin"})).await;
    assert!(!ok && text.contains("is not text"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/photo.png"})).await;
    assert!(ok && text == "/home/photo.png is a picture, 2 KB.", "{text}");
    assert_eq!(tools.bytes("/home/photo.png").await.unwrap().len(), 2000);
    assert!(tools.bytes("/elsewhere/x.png").await.is_err());
}

#[tokio::test]
async fn new_files_of_any_kind_go_through_the_same_checks() {
    let lb = small_vault().await;
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));
    let path = tools.write_new("/home/imports/a.bin", &[1, 2, 3]).await;
    assert_eq!(path, Ok("/home/imports/a.bin".into()));
    assert_eq!(tools.bytes("/home/imports/a.bin").await.unwrap(), [1, 2, 3]);
    assert!(matches!(tools.write_new("/home/imports/a.bin", &[]).await, Err(Outcome::Done { .. })));
    assert!(matches!(tools.write_new("/home/.agent/key", &[]).await, Err(Outcome::Abort { .. })));
    let (text, ok) = call(&mut tools, "nope", json!({})).await;
    assert!(!ok && text == "no tool named nope", "{text}");
    assert_eq!(schemas().len(), 7);
}
