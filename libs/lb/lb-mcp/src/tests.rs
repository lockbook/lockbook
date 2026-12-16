use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::io::network::Network;
use lb_rs::model::core_config::Config;
use serde_json::{Value, json};

use super::tools::Tools;
use super::{Ask, Grant, Mcp, Outcome, Scope, ThreadMcp, allowed_read_only, is_tool};

fn test_lb() -> Lb {
    let config = Config {
        writeable_path: String::new(),
        logs: false,
        stdout_logs: false,
        colored_logs: false,
        background_work: false,
        ..Default::default()
    };
    let core = Lb::in_memory(config, Network::default()).unwrap();
    let name: String = format!("mcp{}", Uuid::new_v4().simple())
        .chars()
        .take(30)
        .collect();
    let api_url = std::env::var("API_URL").unwrap_or_else(|_| "http://localhost:8000".into());
    core.create_account(&name, &api_url, false).unwrap();
    core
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
    tools.set_scope(Scope::new("/home").hiding("/home/todo.md"));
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
fn a_scope_can_hold_more_folders_and_hide_a_path() {
    let lb = small_vault();
    write(&lb, "/home/talk.thread", "{}");
    let scope = Scope::new("/home/team").hiding("/home/team/public.md");
    let mut tools = Tools::new(lb.clone(), scope.clone());

    assert_eq!(call(&mut tools, "list", json!({})).0, "(empty)");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/home/team/public.md"}));
    assert!(!ok && text.contains("does not exist"), "{text}");
    let (text, ok) = call(&mut tools, "create", json!({"path": "/home/team/public.md"}));
    assert!(!ok && text.contains("is taken"), "{text}");
    let (text, ok) = call(&mut tools, "read", json!({"path": "/elsewhere/x.md"}));
    assert!(!ok && text.contains("outside"), "{text}");

    tools.set_scope(scope.with_folder("/elsewhere"));
    assert_eq!(call(&mut tools, "read", json!({"path": "/elsewhere/x.md"})).0, "x marks the team");
    let (hits, _) = call(&mut tools, "search", json!({"query": "team"}));
    assert_eq!(hits, "/elsewhere/x.md\n  x marks the team");
    assert_eq!(call(&mut tools, "list", json!({})).0, "(empty)");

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
    let mut mcp = Mcp::new(lb.clone(), Scope::new("/home/notes/").hiding("/home/talk.thread"));
    write(&lb, "/home/talk.thread", "{}");
    for path in ["/home/team/.secret", "/home/team/.agent", "/home/talk.thread", "/nowhere"] {
        let (text, ok) = asked(&mut mcp, json!({"path": path, "reason": "curious", "write": true}));
        assert!(!ok && text == format!("{path} does not exist"), "{text}");
    }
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
fn read_only_allowlist_blocks_writes_and_write_access_requests() {
    for tool in ["read", "list", "search", "request_access"] {
        assert!(allowed_read_only(tool, &json!({})), "{tool}");
    }
    for tool in ["create", "edit", "move", "delete", "unknown"] {
        assert!(!allowed_read_only(tool, &json!({})), "{tool}");
    }
    assert!(allowed_read_only("request_access", &json!({"write": false})));
    assert!(!allowed_read_only("request_access", &json!({"write": true})));
}

#[test]
fn stdio_serves_ndjson_and_enforces_read_only_for_a_thread() {
    use std::io::Cursor;

    let lb = small_vault();
    let thread_id = write(&lb, "/home/chat.thread", "");
    let input = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "read", "arguments": {"path": "/home/todo.md"}}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "create", "arguments": {"path": "/home/nope.md", "content": "x"}}}),
    ]
    .into_iter()
    .map(|v| v.to_string())
    .collect::<Vec<_>>()
    .join("\n")
        + "\n";

    let mut out = Vec::new();
    crate::stdio::serve(lb.clone(), Some(thread_id), None, true, Cursor::new(input), &mut out)
        .unwrap();
    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "notification produces no reply: {lines:?}");
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[1]["result"]["isError"], false);
    assert!(
        lines[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("milk")
    );
    assert_eq!(lines[2]["result"]["isError"], true);
    assert!(
        lines[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("read only")
    );
    assert!(lb.get_by_path("/home/nope.md").is_err());
}

#[test]
fn is_tool_matches_exactly_all_registered_schemas() {
    let names: Vec<String> = Mcp::schemas().into_iter().map(|s| s.name).collect();
    assert_eq!(names.len(), 8);
    for name in &names {
        assert!(is_tool(name), "registered schema missing from is_tool: {name}");
    }
    for spoof in ["", "evil_exec", "read_file", "lockbook_read", "admin_delete"] {
        assert!(!is_tool(spoof), "spoofed name matched is_tool: {spoof}");
    }
}

#[test]
fn read_only_tools_list_hides_write_tools_and_mentions_read_only_in_instructions() {
    let lb = small_vault();
    let mut mcp = Mcp::new(lb, Scope::new("/home")).with_read_only(true);

    let init = mcp
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}))
        .unwrap();
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("read only"), "{instructions}");

    let listed = mcp
        .handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .unwrap();
    let mut names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, vec!["list", "read", "request_access", "search"]);
}

#[test]
fn thread_mcp_rescope_drops_access_when_thread_is_deleted() {
    let lb = small_vault();
    let thread_id = write(&lb, "/home/chat.thread", "");
    let mut handler = ThreadMcp::new(lb.clone(), thread_id, false);

    let ok = handler
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "read", "arguments": {"path": "/home/todo.md"}}}))
        .unwrap();
    assert_eq!(ok["result"]["isError"], false);

    lb.delete_file(&thread_id).unwrap();

    let denied = handler
        .handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "read", "arguments": {"path": "/home/todo.md"}}}))
        .unwrap();
    assert_eq!(denied["result"]["isError"], true);
    assert!(handler.mcp().scope().folders().is_empty());
}

#[test]
fn stdio_rejects_non_vault_dir_and_conflicting_thread_and_scope() {
    use std::io::Cursor;

    let tmp = std::env::temp_dir().join(format!("lb-mcp-not-a-vault-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&tmp).unwrap();
    let err = crate::stdio::run(crate::stdio::ServeArgs {
        data_dir: tmp.to_string_lossy().into_owned(),
        thread: None,
        scope: None,
        read_only: false,
    })
    .unwrap_err();
    assert!(err.contains("CoreV5"), "{err}");
    assert!(!tmp.join("CoreV5").exists(), "must not create CoreV5 in a non-vault dir");
    let _ = std::fs::remove_dir_all(&tmp);

    let lb = small_vault();
    let err = crate::stdio::serve(
        lb,
        Some(Uuid::new_v4()),
        Some("/home"),
        false,
        Cursor::new(""),
        Vec::new(),
    )
    .unwrap_err();
    assert!(err.contains("--thread") && err.contains("--scope"), "{err}");
}
