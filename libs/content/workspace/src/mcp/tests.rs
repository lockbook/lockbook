use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use serde_json::{Value, json};

use super::tools::Tools;
use super::{Ask, Grant, Mcp, Outcome, Scope, Wants};

/// Offline in-memory vault with a locally seeded account & root folder so MCP
/// tests run deterministically with no external server required.
fn test_lb() -> Lb {
    let lb = crate::test_utils::in_memory_core();
    let core = lb.async_lb().clone();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        use lb_rs::model::file_like::FileLike;
        let mut tx = core.begin_tx().await;
        let db = tx.db();
        let account = lb_rs::model::account::Account {
            username: format!("ws{}", Uuid::new_v4().simple())
                .chars()
                .take(24)
                .collect(),
            api_url: "http://127.0.0.1:1".into(),
            private_key: lb_rs::model::pubkey::generate_key(),
        };
        let root = lb_rs::model::meta::Meta::create_root(&account, &core.entropy)
            .unwrap()
            .sign_with(&account)
            .unwrap();
        let root_id = *root.id();
        db.account.replace(account.clone()).unwrap();
        db.base_metadata.insert(root_id, root).unwrap();
        db.last_synced.replace(0).unwrap();
        db.root.replace(root_id).unwrap();
        db.pub_key_lookup
            .insert(
                lb_rs::model::file_metadata::Owner(account.public_key()),
                account.username.clone(),
            )
            .unwrap();
        core.keychain.cache_account(account).await.unwrap();
        tx.end();
    });
    lb
}

fn write(lb: &Lb, path: &str, text: &str) -> Uuid {
    let file = lb.create_at_path(path).unwrap();
    lb.write_document(file.id, text.as_bytes()).unwrap();
    file.id
}

fn call(tools: &mut Tools, name: &str, args: Value) -> (String, bool) {
    match tools.call(name, &args) {
        Outcome::Done { text, ok } => (text, ok),
        Outcome::Abort { text } => panic!("unexpected abort: {text}"),
    }
}

fn small_vault() -> Lb {
    let lb = test_lb();
    write(&lb, "/home/todo.md", "# Todo\n\n- milk\n");
    write(&lb, "/home/notes/plan.md", "# Plan\n\nShip Chat soon\n\n## Later\n\nvoice\n");
    write(&lb, "/home/team/public.md", "hello team");
    write(&lb, "/home/team/.secret/keys.md", "the team keys");
    write(&lb, "/elsewhere/x.md", "x marks the team");
    lb
}

#[test]
fn reads_stay_inside_the_scope() {
    let lb = small_vault();
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    assert_eq!(call(&mut tools, "list", json!({})).0, "notes/\nteam/\ntodo.md");
    assert_eq!(call(&mut tools, "list", json!({"path": "/home/team/"})).0, "public.md");
    let (text, ok) = call(&mut tools, "list", json!({"path": "/"}));
    assert!(!ok && text.contains("outside the folders you can work in (/home/)"), "{text}");

    let args = json!({"path": "/home/notes/plan.md", "section": "later"});
    assert_eq!(call(&mut tools, "read", args), ("## Later\n\nvoice".into(), true));
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/team/.secret/keys.md"}));
    assert!(!ok && text == "/home/team/.secret/keys.md does not exist", "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/elsewhere/x.md"}));
    assert!(!ok && text.contains("outside"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/notes"}));
    assert!(!ok && text.contains("list it instead"), "{text}");
}

#[test]
fn search_is_lb_rs_search_over_what_the_scope_shows() {
    let lb = small_vault();
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let (hits, _) = call(&mut tools, "search", json!({"query": "ship chat"}));
    assert_eq!(hits, "/home/notes/plan.md\n  # Plan Ship Chat soon ## Later voice");
    let (hits, _) = call(&mut tools, "search", json!({"query": "team"}));
    assert_eq!(hits, "/home/team/public.md\n  hello team");
    let (hits, _) = call(&mut tools, "search", json!({"query": "plan", "folder": "/home/team"}));
    assert_eq!(hits, "no matches");
    for (query, folder) in
        [("keys", "/home"), ("x", "/home"), ("marks", "/elsewhere"), ("keys", "/home/team/.secret")]
    {
        let (hits, ok) = call(&mut tools, "search", json!({"query": query, "folder": folder}));
        assert!(hits == "no matches" || !ok, "{query} in {folder}: {hits}");
        assert!(!hits.contains("x.md") && !hits.contains("keys.md"), "{hits}");
    }
    let (text, ok) = call(&mut tools, "search", json!({"query": "marks", "folder": "/elsewhere"}));
    assert!(!ok && text.contains("outside the folders you can work in"), "{text}");
    let (hits, _) = call(&mut tools, "search", json!({"query": "todo"}));
    assert!(hits.starts_with("/home/todo.md"), "{hits}");

    let edit = json!({"path": "/home/todo.md", "old": "- milk", "new": "- milk\n- Zucchini"});
    assert!(call(&mut tools, "edit", edit).1);
    let (hits, _) = call(&mut tools, "search", json!({"query": "zucchini"}));
    assert_eq!(hits, "/home/todo.md\n  # Todo - milk - Zucchini");

    let (text, ok) = call(&mut tools, "search", json!({"query": " "}));
    assert!(!ok && text == "search needs a query");
}

#[test]
fn only_visible_markdown_hits_count_toward_the_search_limit() {
    let lb = test_lb();
    // These filename matches outrank every visible hit.
    for i in 0..21 {
        write(&lb, &format!("/private/needle-{i}.md"), "secret");
    }
    write(&lb, "/home/notes.md", "needle");
    write(&lb, "/home/notes.txt", "needle");
    write(&lb, "/shared/plan.md", "needle");
    let scope = Scope::new("/home").with_grant(&Grant { path: "/shared".into(), write: false });
    let mut tools = Tools::new(lb, scope);

    let (hits, _) = call(&mut tools, "search", json!({"query": "needle"}));
    assert_eq!(hits, "/home/notes.md\n  needle\n/shared/plan.md\n  needle");
    let (hits, _) = call(&mut tools, "search", json!({"query": "needle", "folder": "/shared"}));
    assert_eq!(hits, "/shared/plan.md\n  needle");
}

#[test]
fn cached_search_hits_follow_scope_changes_and_skip_moved_notes() {
    let lb = small_vault();
    let mut tools = Tools::new(lb.clone(), Scope::new("/home"));
    let search = |tools: &mut Tools| call(tools, "search", json!({"query": "milk"})).0;
    assert!(search(&mut tools).contains("todo.md"));
    tools.set_scope(Scope::new("/home/notes"));
    assert_eq!(search(&mut tools), "no matches");
    tools.set_scope(Scope::new("/home"));
    assert!(search(&mut tools).contains("todo.md"));

    let note = lb.get_by_path("/home/todo.md").unwrap();
    let elsewhere = lb.get_by_path("/elsewhere/").unwrap();
    lb.move_file(&note.id, &elsewhere.id).unwrap();
    assert_eq!(search(&mut tools), "no matches");
}

#[test]
fn writes_stay_inside_the_scope() {
    let lb = small_vault();
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    for (name, args) in [
        ("create", json!({"path": "/home/team/.secret/new.md"})),
        ("move", json!({"path": "/home/todo.md", "to": "/home/team/.secret/todo.md"})),
    ] {
        assert!(matches!(tools.call(name, &args), Outcome::Abort { .. }), "{name}");
    }
    let (text, ok) = call(&mut tools, "create", json!({"path": "/elsewhere/new.md"}));
    assert!(!ok && text.contains("outside"), "{text}");
    let (text, ok) = call(&mut tools, "create", json!({"path": "/home/todo.md"}));
    assert!(!ok && text == "/home/todo.md already exists", "{text}");
    let (text, ok) = call(&mut tools, "move", json!({"path": "/home/team", "to": "/home/crew"}));
    assert!(!ok && text.contains("can't be moved whole"), "{text}");

    let edit = json!({"path": "/home/todo.md", "old": "- milk", "new": "- milk\n- eggs"});
    assert_eq!(call(&mut tools, "edit", edit).0, "edited /home/todo.md (1 replacement)");
    assert!(
        call(&mut tools, "read", json!({"path": "/home/todo.md"}))
            .0
            .contains("- eggs")
    );
    let edit = json!({"path": "/home/todo.md", "old": "nope", "new": ""});
    let (text, ok) = call(&mut tools, "edit", edit);
    assert!(!ok && text.contains("not found"), "{text}");
    let edit = json!({"path": "/home/todo.md", "old": "- ", "new": "* "});
    let (text, ok) = call(&mut tools, "edit", edit);
    assert!(!ok && text.contains("appears 2 times"), "{text}");

    let (text, ok) = call(&mut tools, "create", json!({"path": "/home/new.md", "text": "fresh"}));
    let made = lb.get_by_path("/home/new.md").unwrap();
    let link = lb.get_file_link_url(made.id).unwrap();
    assert!(ok && text == format!("created /home/new.md ({link})"), "{text}");
    let rename = json!({"path": "/home/new.md", "to": "/home/notes/deep/renamed.md"});
    assert!(call(&mut tools, "move", rename).1);
    assert_eq!(call(&mut tools, "list", json!({"path": "/home/notes"})).0, "deep/\nplan.md");
    let moved = json!({"path": "/home/notes/deep/renamed.md"});
    assert_eq!(call(&mut tools, "read", moved).0, "fresh");
}

#[test]
fn delete_takes_notes_and_empty_folders() {
    let lb = small_vault();
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let (text, ok) = call(&mut tools, "delete", json!({"path": "/home/notes"}));
    assert!(!ok && text == "/home/notes is not empty; delete what is in it first", "{text}");
    let (text, ok) = call(&mut tools, "delete", json!({"path": "/home/team/.secret"}));
    assert!(!ok && text.contains("does not exist"), "{text}");
    assert!(lb.get_by_path("/home/notes/plan.md").is_ok());

    assert!(call(&mut tools, "delete", json!({"path": "/home/notes/plan.md"})).1);
    assert_eq!(call(&mut tools, "list", json!({"path": "/home/notes"})).0, "(empty)");
    assert!(call(&mut tools, "delete", json!({"path": "/home/notes/"})).1);
    assert!(lb.get_by_path("/home/notes").is_err());
    assert_eq!(call(&mut tools, "list", json!({})).0, "team/\ntodo.md");
}

#[test]
fn a_file_is_named_by_its_link_or_id_as_well_as_its_path() {
    let lb = small_vault();
    let plan = lb.get_by_path("/home/notes/plan.md").unwrap().id;
    let keys = lb.get_by_path("/home/team/.secret/keys.md").unwrap().id;
    let outside = lb.get_by_path("/elsewhere/x.md").unwrap().id;
    let notes = lb.get_by_path("/home/notes").unwrap().id;
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let whole = "# Plan\n\nShip Chat soon\n\n## Later\n\nvoice\n";
    let short = plan.to_string()[..8].to_string();
    for named in [
        format!("lb://{plan}"),
        format!("https://app.lockbook.net/open/{plan}"),
        plan.to_string(),
        short,
    ] {
        assert_eq!(call(&mut tools, "read", json!({"path": named})).0, whole, "{named}");
    }
    let at_heading = json!({"path": format!("lb://{plan}#later")});
    assert_eq!(call(&mut tools, "read", at_heading).0, "## Later\n\nvoice");
    let no_such_heading = json!({"path": format!("lb://{plan}#gone")});
    assert_eq!(call(&mut tools, "read", no_such_heading).0, whole);

    let listed = call(&mut tools, "list", json!({"path": format!("lb://{notes}")}));
    assert_eq!(listed, ("plan.md".into(), true));
    let edit = json!({"path": format!("lb://{plan}"), "old": "voice", "new": "video"});
    assert_eq!(call(&mut tools, "edit", edit).0, "edited /home/notes/plan.md (1 replacement)");

    let (text, ok) = call(&mut tools, "read", json!({"path": format!("lb://{keys}")}));
    assert!(!ok && text == format!("lb://{keys} does not exist"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": format!("lb://{outside}")}));
    assert!(!ok && text.contains("outside") && !text.contains("x.md"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": outside.to_string()[..8]}));
    assert!(!ok && !text.contains("x.md"), "{text}");
    let gone = Uuid::new_v4();
    let (text, ok) = call(&mut tools, "read", json!({"path": format!("lb://{gone}")}));
    assert!(!ok && text == format!("lb://{gone} does not exist"), "{text}");
}

#[test]
fn a_scope_can_hold_more_folders() {
    let lb = small_vault();
    let scope = Scope::new("/home/team");
    let mut tools = Tools::new(lb.clone(), scope.clone());

    assert_eq!(call(&mut tools, "list", json!({})).0, "public.md");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/elsewhere/x.md"}));
    assert!(!ok && text.contains("outside"), "{text}");

    tools.set_scope(scope.with_folder("/elsewhere"));
    assert_eq!(call(&mut tools, "read", json!({"path": "/elsewhere/x.md"})).0, "x marks the team");
    let (hits, _) = call(&mut tools, "search", json!({"query": "marks"}));
    assert_eq!(hits, "/elsewhere/x.md\n  x marks the team");
    assert_eq!(call(&mut tools, "list", json!({})).0, "public.md");

    let mut nowhere = Tools::new(lb.clone(), Scope::default());
    let (text, ok) = call(&mut nowhere, "list", json!({}));
    assert!(!ok && text == "there is no folder to list", "{text}");
}

#[test]
fn instructions_come_from_the_root_down_to_the_working_folder() {
    let lb = test_lb();
    write(&lb, "/AGENTS.md", "be brief");
    write(&lb, "/home/AGENTS.md", "  ");
    write(&lb, "/home/trips/AGENTS.md", "dates are ISO");
    write(&lb, "/home/trips/deeper/AGENTS.md", "not for here");
    write(&lb, "/elsewhere/AGENTS.md", "nor this");
    let tools = Tools::new(lb.clone(), Scope::new("/home/trips/"));
    let found = tools.instructions();
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    assert_eq!(found, [("/AGENTS.md", "be brief"), ("/home/trips/AGENTS.md", "dates are ISO")]);
}

#[test]
fn long_files_read_in_parts_and_any_text_reads() {
    let lb = test_lb();
    write(&lb, "/home/log.md", &"a line of the log\n".repeat(3000));
    write(&lb, "/home/w2.csv", "year,wages\n2025,0\n");
    let long: String = (0..40)
        .map(|i| format!("# Part {i}\n\n{}\n\n", "words ".repeat(200)))
        .collect();
    write(&lb, "/home/long.md", &long);
    let blob = lb.create_at_path("/home/blob.bin").unwrap();
    lb.write_document(blob.id, &[0xff, 0xfe, 0x00, 0x9f])
        .unwrap();
    let photo = lb.create_at_path("/home/photo.png").unwrap();
    lb.write_document(photo.id, &[0; 2000]).unwrap();
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/log.md"}));
    assert!(ok && text.starts_with("a line of the log"), "{text}");
    assert!(text.ends_with("of 3000; read on with line 683)"), "{}", &text[text.len() - 60..]);
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/log.md", "line": 2990}));
    assert!(ok && text.ends_with("(lines 2990 to 3000 of 3000)"), "{text}");
    let args = json!({"path": "/home/log.md", "section": "Monday"});
    let (text, ok) = call(&mut tools, "read", args);
    assert!(!ok && text.contains("has no headings"), "{text}");

    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/long.md"}));
    assert!(ok && text.contains("is long") && text.contains("Part 39 ("), "{text}");
    let args = json!({"path": "/home/long.md", "section": "part 7"});
    assert!(call(&mut tools, "read", args).0.starts_with("# Part 7\n"));

    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/w2.csv"}));
    assert!(ok && text.contains("2025,0"), "{text}");
    let edit = json!({"path": "/home/w2.csv", "old": "2025,0", "new": "2025,10"});
    assert!(call(&mut tools, "edit", edit).1);
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/blob.bin"}));
    assert!(!ok && text.contains("is not text"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/photo.png"}));
    assert!(ok && text == "/home/photo.png is a picture, 2 KB.", "{text}");
}

#[test]
fn a_tool_that_is_not_there_says_so() {
    let mut tools = Tools::new(small_vault(), Scope::new("/home/"));
    let (text, ok) = call(&mut tools, "nope", json!({}));
    assert!(!ok && text == "no tool named nope", "{text}");
}

fn asked(mcp: &mut Mcp, args: Value) -> (String, bool) {
    match mcp.call("request_access", &args) {
        Outcome::Done { text, ok } => (text, ok),
        Outcome::Abort { text } => panic!("unexpected abort: {text}"),
    }
}

#[test]
fn access_is_asked_for_and_the_user_answers() {
    let lb = small_vault();
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/notes/"));
    let read = json!({"path": "/elsewhere/x.md"});
    assert!(matches!(mcp.call("read", &read), Outcome::Done { ok: false, .. }));

    let (text, ok) = asked(&mut mcp, json!({"path": "/elsewhere", "reason": "to compare"}));
    assert!(ok && text.contains("asked the user to let you read /elsewhere/"), "{text}");
    let ask = Ask { path: "/elsewhere/".into(), reason: "to compare".into(), write: false };
    assert_eq!(mcp.asked(), Some(&ask));
    assert!(matches!(mcp.call("read", &read), Outcome::Done { ok: false, .. }));

    assert_eq!(mcp.answer(false).unwrap(), "the user did not give access to /elsewhere/");
    assert!(mcp.asked().is_none() && mcp.grants().is_empty() && mcp.answer(true).is_none());
    assert!(matches!(mcp.call("read", &read), Outcome::Done { ok: false, .. }));

    asked(&mut mcp, json!({"path": "/elsewhere", "reason": "to compare"}));
    assert_eq!(mcp.answer(true).unwrap(), "the user let you read /elsewhere/");
    assert_eq!(mcp.grants(), [Grant { path: "/elsewhere/".into(), write: false }]);
    assert_eq!(mcp.call("read", &read), Outcome::ok("x marks the team"));
    let (hits, _) = match mcp.call("search", &json!({"query": "marks"})) {
        Outcome::Done { text, ok } => (text, ok),
        Outcome::Abort { text } => panic!("{text}"),
    };
    assert!(hits.starts_with("/elsewhere/x.md"), "{hits}");
}

#[test]
fn a_grant_to_read_is_not_a_grant_to_write() {
    let lb = small_vault();
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/notes/"));
    mcp.grant(Grant { path: "/elsewhere".into(), write: false });

    let edit = json!({"path": "/elsewhere/x.md", "old": "marks", "new": "left"});
    let create = json!({"path": "/elsewhere/new.md"});
    let mv = json!({"path": "/elsewhere/x.md", "to": "/home/notes/x.md"});
    let into = json!({"path": "/home/notes/plan.md", "to": "/elsewhere/plan.md"});
    let delete = json!({"path": "/elsewhere/x.md"});
    for (name, args) in
        [("edit", &edit), ("create", &create), ("move", &mv), ("move", &into), ("delete", &delete)]
    {
        let Outcome::Done { text, ok } = mcp.call(name, args) else { panic!("{name} aborted") };
        assert!(!ok && text.contains("request_access"), "{name}: {text}");
    }
    assert_eq!(
        lb.read_document(lb.get_by_path("/elsewhere/x.md").unwrap().id)
            .unwrap(),
        b"x marks the team"
    );

    let (text, ok) = asked(&mut mcp, json!({"path": "/elsewhere", "reason": "more"}));
    assert!(!ok && text == "you can already work in /elsewhere/", "{text}");
    let ask = json!({"path": "/elsewhere/x.md", "reason": "to fix a typo", "write": true});
    assert!(asked(&mut mcp, ask).1);
    assert_eq!(mcp.answer(true).unwrap(), "the user let you read and write in /elsewhere/x.md");
    assert!(matches!(mcp.call("edit", &edit), Outcome::Done { ok: true, .. }));
    assert!(matches!(mcp.call("create", &create), Outcome::Done { ok: false, .. }));
}

#[test]
fn walls_are_not_for_asking() {
    let lb = small_vault();
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/notes/"));
    for (path, write) in
        [("/home/team/.secret", true), ("/home/team/.agent/new.md", true), ("/nowhere", false)]
    {
        let (text, ok) =
            asked(&mut mcp, json!({"path": path, "reason": "curious", "write": write}));
        assert!(!ok && text == format!("{path} does not exist"), "{text}");
    }
    let (text, ok) =
        asked(&mut mcp, json!({"path": "/plans/new.md", "reason": "r", "write": true}));
    assert!(ok && text.contains("read and write in /plans/new.md"), "{text}");
    mcp.answer(false);
    let (text, ok) = asked(&mut mcp, json!({"path": "/elsewhere"}));
    assert!(!ok && text.contains("needs a reason"), "{text}");
    assert!(mcp.asked().is_none());

    mcp.grant(Grant { path: "/home/team".into(), write: true });
    let keys = json!({"path": "/home/team/.secret/keys.md"});
    assert_eq!(mcp.call("read", &keys), Outcome::err("/home/team/.secret/keys.md does not exist"));
    let create = json!({"path": "/home/team/.secret/new.md"});
    assert!(matches!(mcp.call("create", &create), Outcome::Abort { .. }));
    assert!(mcp.aborted().is_some() && mcp.aborted().is_none());
}

#[test]
fn each_instance_keeps_its_own_grants() {
    let lb = small_vault();
    let mut one = Mcp::new(lb.clone(), Scope::new("/home/notes/"));
    let mut other = Mcp::new(lb.clone(), Scope::new("/home/notes/"));
    one.grant(Grant { path: "/elsewhere/".into(), write: true });
    let read = json!({"path": "/elsewhere/x.md"});
    assert!(matches!(one.call("read", &read), Outcome::Done { ok: true, .. }));
    assert!(matches!(other.call("read", &read), Outcome::Done { ok: false, .. }));
    assert!(other.grants().is_empty());
}

#[test]
fn it_speaks_mcp() {
    let lb = small_vault();
    write(&lb, "/AGENTS.md", "be brief");
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/"));

    let hello = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"},
    }});
    let reply = mcp.handle(&hello).unwrap();
    assert_eq!(reply["id"], 0);
    assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(reply["result"]["serverInfo"]["name"], "lockbook");
    assert!(reply["result"]["capabilities"]["tools"].is_object());
    let told = reply["result"]["instructions"].as_str().unwrap();
    assert!(told.contains("/home/") && told.ends_with("/AGENTS.md:\nbe brief"), "{told}");
    let newer = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2099-01-01"}});
    assert_eq!(mcp.handle(&newer).unwrap()["result"]["protocolVersion"], "2025-11-25");

    let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(mcp.handle(&ready), None);
    let ping = json!({"jsonrpc": "2.0", "id": "p", "method": "ping"});
    assert_eq!(mcp.handle(&ping).unwrap(), json!({"jsonrpc": "2.0", "id": "p", "result": {}}));

    let list = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"});
    let reply = mcp.handle(&list).unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    // Without configured host roots, `attach` is omitted from tools/list.
    #[cfg(not(target_family = "wasm"))]
    let all = ["run_script", "move", "delete", "request_access"];
    #[cfg(target_family = "wasm")]
    let all = ["search", "read", "list", "edit", "create", "move", "delete", "request_access"];
    assert_eq!(names, all);
    assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object"));

    let call = |name: &str, arguments: Value| json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
    let reply = mcp
        .handle(&call("read", json!({"path": "/home/todo.md"})))
        .unwrap();
    let said =
        json!({"content": [{"type": "text", "text": "# Todo\n\n- milk\n"}], "isError": false});
    assert_eq!(reply["result"], said);
    let reply = mcp
        .handle(&call("read", json!({"path": "/elsewhere/x.md"})))
        .unwrap();
    assert_eq!(reply["result"]["isError"], true);
    let reply = mcp
        .handle(&call("create", json!({"path": "/home/.agent/key"})))
        .unwrap();
    assert_eq!(reply["result"]["isError"], true);
    assert!(mcp.aborted().is_some());
    let reply = mcp
        .handle(&call("request_access", json!({"path": "/elsewhere", "reason": "r"})))
        .unwrap();
    assert_eq!(reply["result"]["isError"], false);
    assert!(mcp.asked().is_some());

    let nameless = json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {}});
    assert_eq!(mcp.handle(&nameless).unwrap()["error"]["code"], -32602);
    let unknown = json!({"jsonrpc": "2.0", "id": 5, "method": "resources/list"});
    assert_eq!(mcp.handle(&unknown).unwrap()["error"]["code"], -32601);
}

#[test]
fn threads_are_files_whose_contents_are_kept_from_agents() {
    let lb = small_vault();
    write(&lb, "/home/talk.thread", "");
    write(&lb, "/home/older.thread", "");
    write(&lb, "/home/notes/talk.md", "milk talk");
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    let listed = call(&mut tools, "list", json!({})).0;
    assert_eq!(listed, "notes/\nteam/\nolder.thread\ntalk.thread\ntodo.md");
    assert!(call(&mut tools, "read", json!({"path": "/home/talk.thread"})).1);
    let (hits, _) = call(&mut tools, "search", json!({"query": "talk"}));
    assert_eq!(hits, "/home/notes/talk.md\n  milk talk");

    let edit = json!({"path": "/home/talk.thread", "old": "a", "new": "b"});
    let (text, ok) = call(&mut tools, "edit", edit);
    assert!(!ok && text.contains("a thread's contents can't be edited"), "{text}");
    let (text, ok) = call(&mut tools, "create", json!({"path": "/home/new.thread"}));
    assert!(!ok && text.contains("you can't create a thread"), "{text}");

    let renamed = json!({"path": "/home/talk.thread", "to": "/home/chat.thread"});
    assert!(call(&mut tools, "move", renamed).1);
    let moved = json!({"path": "/home/chat.thread", "to": "/home/notes/chat.thread"});
    assert!(call(&mut tools, "move", moved).1);
    let notes = json!({"path": "/home/notes", "to": "/home/kept"});
    assert!(call(&mut tools, "move", notes).1);
    assert!(lb.get_by_path("/home/kept/chat.thread").is_ok());
    assert!(call(&mut tools, "delete", json!({"path": "/home/older.thread"})).1);
}

#[test]
fn moving_keeps_a_files_extension() {
    let lb = small_vault();
    write(&lb, "/home/talk.thread", "");
    write(&lb, "/home/README", "read me");
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    for (from, to, keep) in [
        ("/home/talk.thread", "/home/talk.md", "must end in .thread"),
        ("/home/todo.md", "/home/todo.thread", "must end in .md"),
        ("/home/todo.md", "/home/todo", "must end in .md"),
        ("/home/README", "/home/README.md", "must not have an extension"),
    ] {
        let (text, ok) = call(&mut tools, "move", json!({"path": from, "to": to}));
        assert!(!ok && text.contains("can't change a file's extension") && text.contains(keep));
        assert!(lb.get_by_path(from).is_ok(), "{from}");
    }
    assert!(call(&mut tools, "move", json!({"path": "/home/todo.md", "to": "/home/list.md"})).1);
    assert!(call(&mut tools, "move", json!({"path": "/home/notes", "to": "/home/notes.v2"})).1);
}

fn wants(mcp: &Mcp, name: &str, args: Value) -> Option<Wants> {
    let message =
        json!({"id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    mcp.wants(&message)
}

fn grant(path: &str, write: bool) -> Grant {
    Grant { path: path.into(), write }
}

fn wanted(mcp: &Mcp, name: &str, args: Value, asks: &str, grants: &[Grant], folders: &[Grant]) {
    let want = Wants { asks: asks.into(), grants: grants.to_vec(), folders: folders.to_vec() };
    assert_eq!(wants(mcp, name, args), Some(want), "{asks}");
}

#[test]
fn a_call_beyond_reach_wants_what_it_touches_and_the_folders_around() {
    let lb = small_vault();
    let x = lb.get_by_path("/elsewhere/x.md").unwrap().id;
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/"));

    let x_read = [grant("/elsewhere/x.md", false)];
    let around = [grant("/elsewhere/", false)];
    wanted(
        &mcp,
        "read",
        json!({"path": "/elsewhere/x.md"}),
        "read /elsewhere/x.md",
        &x_read,
        &around,
    );
    wanted(
        &mcp,
        "read",
        json!({"path": format!("lb://{x}")}),
        "read /elsewhere/x.md",
        &x_read,
        &around,
    );
    wanted(&mcp, "list", json!({"path": "/elsewhere"}), "list /elsewhere/", &around, &around);
    wanted(
        &mcp,
        "list",
        json!({"path": "/"}),
        "list /",
        &[grant("/", false)],
        &[grant("/", false)],
    );

    let x_write = [grant("/elsewhere/x.md", true)];
    let around = [grant("/elsewhere/", true)];
    let edit = json!({"path": "/elsewhere/x.md", "old": "x", "new": "y"});
    wanted(&mcp, "edit", edit, "edit /elsewhere/x.md", &x_write, &around);
    wanted(
        &mcp,
        "delete",
        json!({"path": "/elsewhere/x.md"}),
        "delete /elsewhere/x.md",
        &x_write,
        &around,
    );
    let new = json!({"path": "/elsewhere/deep/new.md"});
    let made = [grant("/elsewhere/deep/new.md", true)];
    wanted(&mcp, "create", new, "create /elsewhere/deep/new.md", &made, &around);

    let out = json!({"path": "/home/todo.md", "to": "/elsewhere/todo.md"});
    let there = [grant("/elsewhere/todo.md", true)];
    wanted(&mcp, "move", out, "move /home/todo.md to /elsewhere/todo.md", &there, &around);
    let both = json!({"path": "/elsewhere/x.md", "to": "/away/x.md"});
    let grants = [grant("/elsewhere/x.md", true), grant("/away/x.md", true)];
    let folders = [grant("/", true)];
    wanted(&mcp, "move", both, "move /elsewhere/x.md to /away/x.md", &grants, &folders);

    mcp.grant(grant("/elsewhere/", false));
    let edit = json!({"path": "/elsewhere/x.md", "old": "x", "new": "y"});
    wanted(&mcp, "edit", edit, "edit /elsewhere/x.md", &x_write, &around);

    for (name, args) in [
        ("read", json!({"path": "/home/notes/plan.md"})),
        ("read", json!({"path": "/elsewhere/x.md"})),
        ("read", json!({"path": "/home/team/.secret/keys.md"})),
        ("read", json!({"path": "/away/missing.md"})),
        ("read", json!({"path": "/elsewhere"})),
        ("list", json!({"path": "/elsewhere/x.md"})),
        ("list", json!({})),
        ("search", json!({"query": "team"})),
        ("edit", json!({"path": "/elsewhere/x.md", "old": "", "new": "y"})),
        ("create", json!({"path": "/away/.secret/new.md"})),
        ("create", json!({"path": "/away/new.thread"})),
        ("create", json!({"path": "/elsewhere/x.md"})),
        ("move", json!({"path": "/elsewhere/x.md", "to": "/away/x.txt"})),
        ("move", json!({"path": "/elsewhere/x.md", "to": "/home/todo.md"})),
        ("move", json!({"path": "/home/team", "to": "/away/team"})),
        ("move", json!({"path": "/away/missing.md", "to": "/home/missing.md"})),
        ("delete", json!({"path": "/home/team/.secret/keys.md"})),
        ("delete", json!({"path": "/"})),
        ("request_access", json!({"path": "/away/", "reason": "r"})),
    ] {
        assert_eq!(wants(&mcp, name, args.clone()), None, "{name} {args}");
    }
    assert_eq!(mcp.wants(&json!({"id": 1, "method": "tools/list"})), None);
}

#[test]
fn search_index_updates_incrementally_across_create_edit_move_delete() {
    let lb = small_vault();
    // Populate many files outside scope so a full-vault rebuild would have to
    // decrypt them all; our scope-aware index skips them entirely.
    for i in 0..30 {
        write(&lb, &format!("/elsewhere/bulk-{i}.md"), "unrelated bulk text");
    }
    let mut tools = Tools::new(lb.clone(), Scope::new("/home/"));

    // Prime the index.
    let (hits, ok) = call(&mut tools, "search", json!({"query": "milk"}));
    assert!(ok && hits.contains("/home/todo.md"), "{hits}");

    // Create updates the index in place.
    assert!(
        call(&mut tools, "create", json!({"path": "/home/fresh.md", "text": "quantum pineapple"}))
            .1
    );
    let (hits, ok) = call(&mut tools, "search", json!({"query": "quantum"}));
    assert!(ok && hits == "/home/fresh.md\n  quantum pineapple", "{hits}");

    // Edit updates the index in place.
    assert!(
        call(
            &mut tools,
            "edit",
            json!({"path": "/home/fresh.md", "old": "pineapple", "new": "mango"})
        )
        .1
    );
    assert_eq!(call(&mut tools, "search", json!({"query": "pineapple"})).0, "no matches");
    let (hits, ok) = call(&mut tools, "search", json!({"query": "mango"}));
    assert!(ok && hits == "/home/fresh.md\n  quantum mango", "{hits}");

    // Move updates the index in place.
    assert!(
        call(&mut tools, "move", json!({"path": "/home/fresh.md", "to": "/home/notes/fruit.md"}))
            .1
    );
    let (hits, ok) = call(&mut tools, "search", json!({"query": "mango"}));
    assert!(ok && hits == "/home/notes/fruit.md\n  quantum mango", "{hits}");

    // Delete removes from the index in place.
    assert!(call(&mut tools, "delete", json!({"path": "/home/notes/fruit.md"})).1);
    assert_eq!(call(&mut tools, "search", json!({"query": "mango"})).0, "no matches");
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("lb-mcp-{prefix}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn attach_imports_binary_png_and_updates_in_place() {
    let lb = small_vault();
    let thread_id = write(&lb, "/home/design.thread", "");
    let tmp = TempDir::new("attach-png");

    // Minimal valid PNG header + arbitrary binary bytes (non-UTF-8).
    let png_v1: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0xFF, 0xFE, 0x80, 0x01,
    ];
    let png_path = tmp.path().join("mockup.png");
    std::fs::write(&png_path, &png_v1).unwrap();

    // With an active thread and allowed host root, default folder is `<thread-stem>-attachments/`.
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/"))
        .with_thread(thread_id)
        .with_host_roots(vec![tmp.path().to_path_buf()]);
    let Outcome::Done { text, ok } =
        mcp.call("attach", &json!({ "local_path": png_path.to_str().unwrap() }))
    else {
        panic!("unexpected abort");
    };
    assert!(ok, "{text}");
    let attached_file = lb.get_by_path("/home/design-attachments/mockup.png").unwrap();
    assert_eq!(text, format!("attached /home/design-attachments/mockup.png (lb://{})", attached_file.id));
    assert_eq!(lb.read_document(attached_file.id).unwrap(), png_v1);

    // Re-attaching to the same destination updates in place on the same UUID.
    let png_v2: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47, 0xDE, 0xAD, 0xBE, 0xEF];
    std::fs::write(&png_path, &png_v2).unwrap();
    let Outcome::Done { text, ok } =
        mcp.call("attach", &json!({ "local_path": png_path.to_str().unwrap() }))
    else {
        panic!("unexpected abort");
    };
    assert!(ok, "{text}");
    assert_eq!(text, format!("updated /home/design-attachments/mockup.png (lb://{})", attached_file.id));
    assert_eq!(lb.read_document(attached_file.id).unwrap(), png_v2);

    // Without an active thread, default folder falls back to `<working_dir>/imports/`, and
    // explicit `name` / `folder` overrides work.
    let mut standalone = Mcp::new(lb.clone(), Scope::new("/home/"))
        .with_host_roots(vec![tmp.path().to_path_buf()]);
    let Outcome::Done { text, ok } = standalone.call(
        "attach",
        &json!({ "local_path": png_path.to_str().unwrap(), "name": "renamed.png" }),
    ) else {
        panic!("unexpected abort");
    };
    assert!(ok, "{text}");
    let imported = lb.get_by_path("/home/imports/renamed.png").unwrap();
    assert_eq!(text, format!("attached /home/imports/renamed.png (lb://{})", imported.id));
    assert_eq!(lb.read_document(imported.id).unwrap(), png_v2);

    let Outcome::Done { text, ok } = standalone.call(
        "attach",
        &json!({
            "local_path": png_path.to_str().unwrap(),
            "folder": "/home/notes",
            "name": "shot.png"
        }),
    ) else {
        panic!("unexpected abort");
    };
    assert!(ok, "{text}");
    let custom = lb.get_by_path("/home/notes/shot.png").unwrap();
    assert_eq!(text, format!("attached /home/notes/shot.png (lb://{})", custom.id));
}

#[test]
fn attach_enforces_scope_walls_wants_and_read_only() {
    let lb = small_vault();
    let tmp = TempDir::new("attach-scope");
    let local = tmp.path().join("diagram.png");
    std::fs::write(&local, b"\x89PNG\r\n\x1a\n").unwrap();
    let local_str = local.to_str().unwrap();

    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/"))
        .with_host_roots(vec![tmp.path().to_path_buf()]);

    // Outside scope: call refused, and `wants` requests write access on the target + folder.
    let outside_args = json!({ "local_path": local_str, "folder": "/elsewhere" });
    let Outcome::Done { text, ok } = mcp.call("attach", &outside_args) else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains("outside"), "{text}");
    wanted(
        &mcp,
        "attach",
        outside_args.clone(),
        "attach /elsewhere/diagram.png",
        &[grant("/elsewhere/diagram.png", true)],
        &[grant("/elsewhere/", true)],
    );

    // Read-only grant is insufficient to attach; `wants` still asks for write access.
    mcp.grant(grant("/elsewhere/", false));
    let Outcome::Done { text, ok } = mcp.call("attach", &outside_args) else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains("request_access"), "{text}");
    wanted(
        &mcp,
        "attach",
        outside_args.clone(),
        "attach /elsewhere/diagram.png",
        &[grant("/elsewhere/diagram.png", true)],
        &[grant("/elsewhere/", true)],
    );

    // Write grant unlocks attach, and `wants` becomes None.
    mcp.grant(grant("/elsewhere/", true));
    assert_eq!(wants(&mcp, "attach", outside_args.clone()), None);
    let Outcome::Done { text, ok } = mcp.call("attach", &outside_args) else {
        panic!("unexpected abort");
    };
    assert!(ok && text.starts_with("attached /elsewhere/diagram.png (lb://"), "{text}");

    // Walled folder aborts and `wants` returns None.
    let walled_args = json!({ "local_path": local_str, "folder": "/home/team/.secret" });
    assert_eq!(wants(&mcp, "attach", walled_args.clone()), None);
    assert!(matches!(mcp.call("attach", &walled_args), Outcome::Abort { .. }));

    // Read-only mode must NOT expose `attach`.
    assert!(!Mcp::is_read_only_tool("attach"));
    let list_req = json!({"jsonrpc": "2.0", "id": 10, "method": "tools/list"});
    let ro_reply = mcp
        .handle_with(&list_req, Some(lb_thread::allowed_read_only))
        .unwrap();
    let ro_names: Vec<&str> = ro_reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(!ro_names.contains(&"attach"), "{ro_names:?}");
}

#[test]
fn attach_rejects_missing_files_directories_and_oversized_files() {
    let lb = small_vault();
    let tmp = TempDir::new("attach-errors");
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/"))
        .with_host_roots(vec![tmp.path().to_path_buf()]);

    // Missing file on disk.
    let missing = tmp.path().join("does-not-exist.png");
    let Outcome::Done { text, ok } =
        mcp.call("attach", &json!({ "local_path": missing.to_str().unwrap() }))
    else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains("could not read local file"), "{text}");

    // Directory instead of regular file.
    let Outcome::Done { text, ok } =
        mcp.call("attach", &json!({ "local_path": tmp.path().to_str().unwrap(), "name": "dir.bin" }))
    else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains("not a regular file"), "{text}");

    // Oversized file (> 25 MiB) using a sparse file so the test stays fast.
    let huge = tmp.path().join("huge.bin");
    let file = std::fs::File::create(&huge).unwrap();
    file.set_len(super::ATTACH_MAX_BYTES + 1).unwrap();
    drop(file);
    let Outcome::Done { text, ok } =
        mcp.call("attach", &json!({ "local_path": huge.to_str().unwrap() }))
    else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains("exceeds") && text.contains("25 MiB"), "{text}");
    assert!(lb.get_by_path("/home/imports/huge.bin").is_err());

    // Refuses attaching as a `.thread` file.
    let thread_file = tmp.path().join("bad.thread");
    std::fs::write(&thread_file, b"").unwrap();
    let Outcome::Done { text, ok } =
        mcp.call("attach", &json!({ "local_path": thread_file.to_str().unwrap() }))
    else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains(".thread"), "{text}");
}

#[test]
fn attach_disabled_by_default_and_confined_to_host_roots() {
    let lb = small_vault();
    let allowed = TempDir::new("attach-allowed");
    let secret = TempDir::new("attach-secret");
    let ok_file = allowed.path().join("chart.png");
    let secret_file = secret.path().join("ssh_key.pem");
    std::fs::write(&ok_file, b"\x89PNG\r\n\x1a\nok").unwrap();
    std::fs::write(&secret_file, b"PRIVATE KEY").unwrap();

    // 1. Default Mcp (no host_roots) hides `attach` from schemas and refuses calls.
    let mut default_mcp = Mcp::new(lb.clone(), Scope::new("/home/"));
    assert!(default_mcp.schemas().iter().all(|s| s.name != "attach"));
    assert_eq!(
        wants(&default_mcp, "attach", json!({"local_path": ok_file.to_str().unwrap(), "folder": "/elsewhere"})),
        None
    );
    let Outcome::Done { text, ok } =
        default_mcp.call("attach", &json!({"local_path": ok_file.to_str().unwrap()}))
    else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains("not enabled"), "{text}");

    // 2. With host_roots configured, `attach` appears in schemas/tools/list.
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/"))
        .with_host_roots(vec![allowed.path().to_path_buf()]);
    assert!(mcp.schemas().iter().any(|s| s.name == "attach"));

    // Path outside allowed root is refused.
    let Outcome::Done { text, ok } =
        mcp.call("attach", &json!({"local_path": secret_file.to_str().unwrap()}))
    else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains("outside the allowed host roots"), "{text}");
    assert!(lb.get_by_path("/home/imports/ssh_key.pem").is_err());

    // Relative `..` traversal escaping allowed root is refused.
    let secret_name = secret.path().file_name().unwrap().to_str().unwrap();
    let traversal = format!("../{secret_name}/ssh_key.pem");
    let Outcome::Done { text, ok } = mcp.call("attach", &json!({"local_path": traversal})) else {
        panic!("unexpected abort");
    };
    assert!(!ok && text.contains("outside the allowed host roots"), "{text}");

    // Symlink inside allowed root pointing outside allowed root is refused.
    #[cfg(unix)]
    {
        let escape_link = allowed.path().join("escape.pem");
        std::os::unix::fs::symlink(&secret_file, &escape_link).unwrap();
        let Outcome::Done { text, ok } =
            mcp.call("attach", &json!({"local_path": escape_link.to_str().unwrap()}))
        else {
            panic!("unexpected abort");
        };
        assert!(!ok && text.contains("outside the allowed host roots"), "{text}");
        assert!(lb.get_by_path("/home/imports/escape.pem").is_err());
    }

    // File inside allowed root succeeds.
    let Outcome::Done { text, ok } =
        mcp.call("attach", &json!({"local_path": ok_file.to_str().unwrap()}))
    else {
        panic!("unexpected abort");
    };
    assert!(ok && text.starts_with("attached /home/imports/chart.png (lb://"), "{text}");

    // `without_attach` disables it again.
    let mut disabled = mcp.without_attach();
    assert!(disabled.schemas().iter().all(|s| s.name != "attach"));
    let Outcome::Done { ok, .. } =
        disabled.call("attach", &json!({"local_path": ok_file.to_str().unwrap()}))
    else {
        panic!("unexpected abort");
    };
    assert!(!ok);
}

#[test]
fn read_only_handle_with_rejects_write_tools_before_dispatch() {
    let lb = small_vault();
    let tmp = TempDir::new("ro-dispatch");
    let local = tmp.path().join("pic.png");
    std::fs::write(&local, b"\x89PNG\r\n\x1a\nro").unwrap();

    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/"))
        .with_host_roots(vec![tmp.path().to_path_buf()]);
    let ro = Some(lb_thread::allowed_read_only as fn(&str, &Value) -> bool);

    for (name, args) in [
        ("create", json!({"path": "/home/ro_evil.md", "text": "pwn"})),
        ("edit", json!({"path": "/home/todo.md", "old": "milk", "new": "pwn"})),
        ("move", json!({"path": "/home/todo.md", "to": "/home/moved.md"})),
        ("delete", json!({"path": "/home/todo.md"})),
        ("attach", json!({"local_path": local.to_str().unwrap()})),
        ("request_access", json!({"path": "/elsewhere", "reason": "r", "write": true})),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        });
        let reply = mcp.handle_with(&req, ro).unwrap();
        assert!(
            reply.get("error").is_some(),
            "expected JSON-RPC error for read-only {name}, got {reply}"
        );
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }

    // `run_script` is allowed on read-only connections for reads, but rejects write calls inside.
    #[cfg(not(target_family = "wasm"))]
    {
        let ro_write_script = json!({
            "jsonrpc": "2.0",
            "id": 98,
            "method": "tools/call",
            "params": {
                "name": "run_script",
                "arguments": { "code": "await lb.create('/home/ro_evil.md', 'pwn'); return 1;" }
            }
        });
        let reply = mcp.handle_with(&ro_write_script, ro).unwrap();
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("read-only"),
            "{reply}"
        );
    }

    // Vault and `asked` state must be completely untouched.
    assert!(lb.get_by_path("/home/ro_evil.md").is_err());
    assert!(lb.get_by_path("/home/imports/pic.png").is_err());
    assert!(lb.get_by_path("/home/todo.md").is_ok());
    assert!(mcp.asked().is_none());

    // Read-only tools still succeed through `handle_with`.
    let read_req = json!({
        "jsonrpc": "2.0",
        "id": 100,
        "method": "tools/call",
        "params": { "name": "read", "arguments": { "path": "/home/todo.md" } }
    });
    let reply = mcp.handle_with(&read_req, ro).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}

#[test]
fn strip_local_file_scheme_handles_windows_fragments_lines_and_remote_hosts() {
    use super::tools::strip_local_file_scheme;

    assert_eq!(
        strip_local_file_scheme("FILE:///tmp/a%20b.png#L10-L20").as_deref(),
        Some("/tmp/a b.png")
    );
    assert_eq!(
        strip_local_file_scheme("file://LOCALHOST/tmp/chart.png:42:7").as_deref(),
        Some("/tmp/chart.png")
    );
    assert_eq!(
        strip_local_file_scheme("file:///C:/Users/alice/plot.png#L5").as_deref(),
        Some("C:/Users/alice/plot.png")
    );
    assert_eq!(
        strip_local_file_scheme(r"C:\Users\alice\plot.png:10-20").as_deref(),
        Some(r"C:\Users\alice\plot.png")
    );
    assert_eq!(strip_local_file_scheme("file://evil.com/share/a.png"), None);
    assert_eq!(strip_local_file_scheme("日本語.md").as_deref(), Some("日本語.md"));
}

#[test]
fn shared_search_index_is_reused_across_mcp_snapshots() {
    let lb = small_vault();
    let mut first = Tools::new(lb.clone(), Scope::new("/home/"));
    let (hits1, ok1) = call(&mut first, "search", json!({"query": "milk"}));
    assert!(ok1 && hits1.contains("/home/todo.md"), "{hits1}");
    assert_eq!(first.search_index_rebuilds(), 1);

    // A fresh snapshot on the same vault and scope reuses the warm shared index with 0 rebuilds.
    let mut second = Tools::new(lb.clone(), Scope::new("/home/"));
    let (hits2, ok2) = call(&mut second, "search", json!({"query": "milk"}));
    assert!(ok2 && hits2.contains("/home/todo.md"), "{hits2}");
    assert_eq!(second.search_index_rebuilds(), 1);

    // Writes via one snapshot are immediately visible to another snapshot via the shared index.
    assert!(call(&mut first, "create", json!({"path": "/home/shared_note.md", "text": "kumquat"})).1);
    let (hits3, ok3) = call(&mut second, "search", json!({"query": "kumquat"}));
    assert!(ok3 && hits3.contains("/home/shared_note.md"), "{hits3}");
    assert_eq!(second.search_index_rebuilds(), 1);
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn run_script_advertised_with_input_and_output_schema() {
    let lb = small_vault();
    let mut mcp = Mcp::new(lb, Scope::new("/home/"));

    assert!(!Mcp::is_read_only_tool("run_script"));

    let list_req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let reply = mcp.handle(&list_req).unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap();
    let run_script = tools
        .iter()
        .find(|t| t["name"] == "run_script")
        .expect("run_script must be advertised in tools/list");

    let desc = run_script["description"].as_str().unwrap();
    assert!(desc.contains("declare namespace lb"), "{desc}");
    assert_eq!(run_script["inputSchema"]["type"], "object");
    assert_eq!(run_script["inputSchema"]["required"], json!(["code"]));
    assert_eq!(run_script["inputSchema"]["properties"]["code"]["type"], "string");
    assert_eq!(run_script["inputSchema"]["additionalProperties"], false);
    assert_eq!(run_script["outputSchema"], lb_chat::codemode::output_schema());

    // Read-only sessions using `lb_thread::allowed_read_only` advertise `run_script` (with
    // read-only note) and `request_access`, omitting write tools.
    let ro_reply = mcp
        .handle_with(&list_req, Some(lb_thread::allowed_read_only))
        .unwrap();
    let ro_tools = ro_reply["result"]["tools"].as_array().unwrap();
    let ro_names: Vec<&str> = ro_tools
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(ro_names, ["run_script", "request_access"]);
    assert!(
        ro_tools[0]["description"]
            .as_str()
            .unwrap()
            .contains("read-only"),
        "{}",
        ro_tools[0]["description"]
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn run_script_executes_parallel_promise_all_and_returns_structured_content() {
    let lb = test_lb();
    for i in 0..5 {
        write(
            &lb,
            &format!("/home/metrics/svc-{i}.md"),
            &format!("tag: q4-metric\nservice: svc-{i}\nlatency_ms: {}\n", 100 + i * 20),
        );
    }
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/"));

    let script = r#"
        interface Metric { path: string; latency: number; }
        const rootEntries = await lb.list();
        const hits = await lb.search("q4-metric", "/home/metrics");
        const bodies: string[] = await Promise.all(hits.map((h) => lb.read(h.path)));
        const metrics: Metric[] = bodies.map((body, idx) => {
            const match = body.match(/latency_ms:\s*(\d+)/);
            return { path: hits[idx].path, latency: match ? Number(match[1]) : 0 };
        });
        const total = metrics.reduce((sum, item) => sum + item.latency, 0);
        const avg = total / metrics.length;
        console.log(`computed avg=${avg}`);
        await lb.create("/home/summary.md", `# Q4 Latency\nAverage: ${avg}ms\n`);
        await lb.edit("/home/summary.md", "Average:", "Mean:");
        return {
            count: metrics.length,
            avg,
            rootPaths: rootEntries.map((e) => e.path),
        };
    "#;

    let req = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {
            "name": "run_script",
            "arguments": { "code": script }
        }
    });
    let reply = mcp.handle(&req).unwrap();
    let result = &reply["result"];
    assert_eq!(result["isError"], false, "{reply}");

    let structured = &result["structuredContent"];
    assert!(structured.is_object(), "missing structuredContent: {result}");
    assert_eq!(structured["value"]["count"], 5);
    assert_eq!(structured["value"]["avg"].as_f64(), Some(140.0));
    assert_eq!(structured["value"]["rootPaths"], json!(["/home/metrics/",]));
    assert_eq!(structured["logs"], json!(["computed avg=140"]));

    let stats = &structured["stats"];
    assert_eq!(stats["tool_calls"], 9); // 1 list + 1 search + 5 reads + 1 create + 1 edit
    assert!(stats["parallel_batches"].as_u64().unwrap() >= 1, "{stats}");
    assert!(stats["max_parallelism"].as_u64().unwrap() >= 5, "{stats}");
    for key in [
        "tool_calls",
        "parallel_batches",
        "max_parallelism",
        "strip_us",
        "cold_start_us",
        "eval_us",
        "total_us",
    ] {
        assert!(stats[key].is_u64(), "missing integer stat {key}: {stats}");
    }

    // Backwards-compatible text content carries the same JSON payload.
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed_text: Value = serde_json::from_str(text).unwrap();
    assert_eq!(&parsed_text, structured);

    // Mutation actually persisted to the vault.
    let summary_file = lb.get_by_path("/home/summary.md").unwrap();
    let summary_body = String::from_utf8(lb.read_document(summary_file.id).unwrap()).unwrap();
    assert_eq!(summary_body, "# Q4 Latency\nMean: 140ms\n");
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn run_script_enforces_scope_read_only_and_walled_dotfiles() {
    let lb = small_vault();
    write(&lb, "/shared/doc.md", "shared original");
    let scope = Scope::new("/home/").with_grant(&Grant { path: "/shared/".into(), write: false });
    let mut mcp = Mcp::new(lb.clone(), scope);

    let run = |mcp: &mut Mcp, code: &str| {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "run_script", "arguments": { "code": code } }
        });
        mcp.handle(&req).unwrap()["result"].clone()
    };

    // 1. Out-of-scope read fails with request_access hint and never returns secret content.
    let denied = run(&mut mcp, r#"return await lb.read("/elsewhere/x.md");"#);
    assert_eq!(denied["isError"], true, "{denied}");
    let denied_text = denied["content"][0]["text"].as_str().unwrap();
    assert!(
        denied_text.contains("Permission denied")
            && denied_text.contains("request_access")
            && !denied_text.contains("x marks the team"),
        "{denied_text}"
    );
    assert!(denied.get("structuredContent").is_none(), "{denied}");

    // 2. Caught out-of-scope read surfaces `needs_access` hints in structuredContent + text.
    let caught = run(
        &mut mcp,
        r#"
            let err = "";
            try { await lb.read("/elsewhere/x.md"); } catch (e: any) { err = String(e); }
            return { err };
        "#,
    );
    assert_eq!(caught["isError"], false, "{caught}");
    let hints = caught["structuredContent"]["needs_access"].as_array().unwrap();
    assert_eq!(hints.len(), 1);
    assert!(hints[0].as_str().unwrap().contains("request_access"), "{hints:?}");
    assert!(!caught.to_string().contains("x marks the team"), "{caught}");

    // 3. Read-only granted folder allows reads but refuses create & edit.
    let ro_read = run(&mut mcp, r#"return await lb.read("/shared/doc.md");"#);
    assert_eq!(ro_read["isError"], false, "{ro_read}");
    assert_eq!(ro_read["structuredContent"]["value"], "shared original");

    let ro_create = run(&mut mcp, r#"return await lb.create("/shared/new.md", "nope");"#);
    assert_eq!(ro_create["isError"], true, "{ro_create}");
    assert!(ro_create["content"][0]["text"].as_str().unwrap().contains("request_access"));
    assert!(lb.get_by_path("/shared/new.md").is_err());

    let ro_edit = run(&mut mcp, r#"await lb.edit("/shared/doc.md", "original", "hacked"); return 1;"#);
    assert_eq!(ro_edit["isError"], true, "{ro_edit}");
    assert!(ro_edit["content"][0]["text"].as_str().unwrap().contains("request_access"));
    assert_eq!(
        lb.read_document(lb.get_by_path("/shared/doc.md").unwrap().id)
            .unwrap(),
        b"shared original"
    );

    // 4. Custom read-only policy that allows `run_script`: reads work, mutations are refused.
    fn ro_with_script(tool: &str, args: &Value) -> bool {
        tool == "run_script" || lb_thread::allowed_read_only(tool, args)
    }
    let ro_policy = Some(ro_with_script as fn(&str, &Value) -> bool);
    let ro_list = mcp
        .handle_with(&json!({"jsonrpc": "2.0", "id": 12, "method": "tools/list"}), ro_policy)
        .unwrap();
    let ro_script_tool = ro_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "run_script")
        .unwrap();
    assert!(ro_script_tool["description"].as_str().unwrap().contains("read-only"));

    let ro_script_read = mcp
        .handle_with(
            &json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": { "name": "run_script", "arguments": { "code": r#"return await lb.read("/home/todo.md");"# } }
            }),
            ro_policy,
        )
        .unwrap();
    assert_eq!(ro_script_read["result"]["isError"], false, "{ro_script_read}");

    let ro_script_write = mcp
        .handle_with(
            &json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": { "name": "run_script", "arguments": { "code": r#"await lb.create("/home/ro_blocked.md", "nope"); return 1;"# } }
            }),
            ro_policy,
        )
        .unwrap();
    assert_eq!(ro_script_write["result"]["isError"], true, "{ro_script_write}");
    assert!(
        ro_script_write["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("read-only"),
        "{ro_script_write}"
    );
    assert!(lb.get_by_path("/home/ro_blocked.md").is_err());

    // 5. Walled dotfile read never leaks contents; walled dotfile write aborts immediately even inside try/catch.
    let wall_read = run(&mut mcp, r#"return await lb.read("/home/team/.secret/keys.md");"#);
    assert_eq!(wall_read["isError"], true, "{wall_read}");
    let wall_read_text = wall_read["content"][0]["text"].as_str().unwrap();
    assert!(
        wall_read_text.contains("does not exist") && !wall_read_text.contains("the team keys"),
        "{wall_read_text}"
    );

    let wall_write = run(
        &mut mcp,
        r#"
            try { await lb.create("/home/.agent/pwn.md", "bad"); } catch (e) {}
            return "escaped";
        "#,
    );
    assert_eq!(wall_write["isError"], true, "{wall_write}");
    assert!(mcp.aborted().is_some(), "walled dotfile write must record abort");
    assert!(lb.get_by_path("/home/.agent/pwn.md").is_err());
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn run_script_kills_hostile_scripts_cleanly() {
    let lb = small_vault();
    let mut mcp = Mcp::new(lb, Scope::new("/home/"));

    let loop_req = json!({
        "jsonrpc": "2.0",
        "id": 20,
        "method": "tools/call",
        "params": { "name": "run_script", "arguments": { "code": "while (true) {}" } }
    });
    let reply = mcp.handle(&loop_req).unwrap();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(reply["result"].get("structuredContent").is_none());
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("limit exceeded"), "{text}");

    let missing_code = json!({
        "jsonrpc": "2.0",
        "id": 21,
        "method": "tools/call",
        "params": { "name": "run_script", "arguments": {} }
    });
    let reply = mcp.handle(&missing_code).unwrap();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert!(
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("code"),
        "{reply}"
    );
}

#[cfg(not(target_family = "wasm"))]
#[test]
fn run_script_works_inside_current_and_multi_thread_tokio_runtimes() {
    let lb = small_vault();
    let req = json!({
        "jsonrpc": "2.0",
        "id": 30,
        "method": "tools/call",
        "params": {
            "name": "run_script",
            "arguments": {
                "code": r#"const [a, b] = await Promise.all([lb.read("/home/todo.md"), lb.read("/home/team/public.md")]); return { a: a.trim(), b };"#
            }
        }
    });

    // 1. Inside a current_thread Tokio runtime.
    let mut mcp_ct = Mcp::new(lb.clone(), Scope::new("/home/"));
    let ct_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let reply = ct_rt.block_on(async { mcp_ct.handle(&req).unwrap() });
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert_eq!(reply["result"]["structuredContent"]["value"]["b"], "hello team");
    assert_eq!(reply["result"]["structuredContent"]["stats"]["max_parallelism"], 2);

    // 2. Inside a multi_thread Tokio runtime (both on async worker and spawn_blocking).
    let mut mcp_mt = Mcp::new(lb.clone(), Scope::new("/home/"));
    let mt_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let reply = mt_rt.block_on(async { mcp_mt.handle(&req).unwrap() });
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert_eq!(reply["result"]["structuredContent"]["value"]["b"], "hello team");
    assert_eq!(reply["result"]["structuredContent"]["stats"]["max_parallelism"], 2);

    let mut mcp_sb = Mcp::new(lb, Scope::new("/home/"));
    let req_sb = req.clone();
    let reply = mt_rt.block_on(async move {
        tokio::task::spawn_blocking(move || mcp_sb.handle(&req_sb).unwrap())
            .await
            .unwrap()
    });
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert_eq!(reply["result"]["structuredContent"]["value"]["b"], "hello team");
    assert_eq!(reply["result"]["structuredContent"]["stats"]["max_parallelism"], 2);
}
