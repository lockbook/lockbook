use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::models::ModelInfo;
use crate::provider::Provider;
use crate::wire::{Call, Completion, Piece, Request, Turn};

pub const ON_DEVICE: &str = "apple-on-device";
pub const PRIVATE_CLOUD: &str = "apple-private-cloud";
const EFFORTS: [&str; 3] = ["low", "medium", "high"];

pub struct Asked {
    pub call: Call,
    pub answer: std::sync::mpsc::Sender<(String, bool)>,
}

pub fn is(model: &str) -> bool {
    model == ON_DEVICE || model == PRIVATE_CLOUD
}

pub fn models() -> Vec<ModelInfo> {
    let usable = |model: &&Value| model["available"] == true;
    let info = |model: &Value| ModelInfo {
        id: model["id"].as_str().unwrap_or_default().to_string(),
        window: model["window"].as_u64(),
        output: None,
        efforts: match model["reasons"] == true {
            true => EFFORTS.map(str::to_string).to_vec(),
            false => Vec::new(),
        },
        sees: false,
    };
    listing().iter().filter(usable).map(info).collect()
}

pub fn unavailable() -> Vec<(String, String)> {
    let why = |model: &Value| {
        let (id, why) = (model["id"].as_str()?, model["why"].as_str()?);
        Some((id.to_string(), why.to_string()))
    };
    listing().iter().filter_map(why).collect()
}

fn listing() -> Vec<Value> {
    serde_json::from_str(&bridge::models()).unwrap_or_default()
}

fn ask(provider: &Provider, req: &Request) -> Value {
    let turns = &req.turns;
    let asked = turns.iter().rposition(|turn| matches!(turn, Turn::User(_)));
    let (before, after) = turns.split_at(asked.unwrap_or(turns.len()));
    let mut names = std::collections::HashMap::new();
    let mut history = Vec::new();
    for turn in before {
        history.push(match turn {
            Turn::User(said) => serde_json::json!({ "said": said }),
            Turn::Assistant { text, calls } => {
                let called: Vec<Value> = calls
                    .iter()
                    .map(|call| {
                        names.insert(call.id.as_str(), call.name.as_str());
                        let arguments = call.args.to_string();
                        serde_json::json!({ "id": call.id, "name": call.name, "arguments": arguments })
                    })
                    .collect();
                match called.is_empty() {
                    true => serde_json::json!({ "answered": text }),
                    false => serde_json::json!({ "called": called }),
                }
            }
            Turn::ToolResults(results) => {
                let results: Vec<Value> = results
                    .iter()
                    .map(|result| {
                        let name = names.get(result.id.as_str()).copied().unwrap_or_default();
                        serde_json::json!({ "id": result.id, "name": name, "text": result.text })
                    })
                    .collect();
                serde_json::json!({ "results": results })
            }
        });
    }
    let mut prompt = String::new();
    for turn in after {
        match turn {
            Turn::User(said) => prompt.push_str(said),
            Turn::ToolResults(results) => {
                for result in results {
                    prompt.push_str(&format!("\n\n{}", result.text));
                }
            }
            Turn::Assistant { .. } => {}
        }
    }
    let tools: Vec<Value> = req
        .tools
        .iter()
        .map(|tool| {
            serde_json::json!({
                "name": tool.name,
                "description": tool.description,
                "parameters": schema(&tool.name, &tool.parameters).to_string(),
            })
        })
        .collect();
    serde_json::json!({
        "model": provider.model,
        "instructions": req.system,
        "tools": tools,
        "history": history,
        "prompt": prompt,
        "reasoning": req.effort,
    })
}

fn schema(name: &str, parameters: &Value) -> Value {
    fn add_x_order(node: &mut Value) {
        let Some(object) = node.as_object_mut() else { return };
        if let Some(props) = object.get_mut("properties").and_then(Value::as_object_mut) {
            let order: Vec<Value> = props.keys().cloned().map(Value::String).collect();
            for prop in props.values_mut() {
                add_x_order(prop);
            }
            object
                .entry("x-order")
                .or_insert_with(|| Value::Array(order));
        }
        if let Some(items) = object.get_mut("items") {
            add_x_order(items);
        }
    }
    let mut schema = parameters.clone();
    if let Some(object) = schema.as_object_mut() {
        object
            .entry("title")
            .or_insert_with(|| Value::String(format!("{name}_arguments")));
    }
    add_x_order(&mut schema);
    schema
}

pub async fn complete(
    provider: &Provider, req: &Request, deltas: &UnboundedSender<Piece>,
    asking: &UnboundedSender<Asked>,
) -> Result<Completion, String> {
    let cap = provider.window() as usize;
    let mut heard = bridge::respond(&ask(provider, req).to_string(), asking.clone(), cap)?;
    let mut out = Completion::default();
    loop {
        match heard.next().await {
            Some(bridge::Heard::Text(more)) => {
                out.text.push_str(&more);
                let _ = deltas.send(Piece::Text(more));
            }
            Some(bridge::Heard::Thinking(more)) => {
                out.thinking.push_str(&more);
                let _ = deltas.send(Piece::Thinking(more));
            }
            Some(bridge::Heard::Done) => return Ok(out),
            Some(bridge::Heard::Failed(why)) => return Err(why),
            None => return Err("Apple's model stopped without saying why".into()),
        }
    }
}

#[cfg(apple_models)]
mod bridge {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::sync::Arc;

    use lb_rs::Uuid;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

    use super::Asked;
    use crate::wire::{Call, parse_args};

    const TEXT: i32 = 0;
    const DONE: i32 = 1;
    const FAILED: i32 = 2;
    const THINKING: i32 = 3;

    type Event = extern "C" fn(*mut c_void, i32, *const c_char);
    type Tool = extern "C" fn(*mut c_void, *const c_char, *const c_char) -> *mut c_char;
    type Release = extern "C" fn(*mut c_char);

    unsafe extern "C" {
        fn lb_apple_models() -> *mut c_char;
        fn lb_apple_respond(
            ask: *const c_char, ctx: *mut c_void, event: Event, tool: Tool, release: Release,
        ) -> *mut c_void;
        fn lb_apple_stop(running: *mut c_void);
        fn free(ptr: *mut c_void);
    }

    pub enum Heard {
        Text(String),
        Thinking(String),
        Done,
        Failed(String),
    }

    struct Ctx {
        heard: UnboundedSender<Heard>,
        asking: UnboundedSender<Asked>,
        cap: usize,
    }

    pub struct Running {
        running: *mut c_void,
        heard: UnboundedReceiver<Heard>,
    }

    unsafe impl Send for Running {}

    impl Running {
        pub async fn next(&mut self) -> Option<Heard> {
            self.heard.recv().await
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            unsafe { lb_apple_stop(self.running) }
        }
    }

    pub fn models() -> String {
        unsafe {
            let listed = lb_apple_models();
            if listed.is_null() {
                return String::new();
            }
            let text = CStr::from_ptr(listed).to_string_lossy().into_owned();
            free(listed.cast());
            text
        }
    }

    pub fn respond(
        ask: &str, asking: UnboundedSender<Asked>, cap: usize,
    ) -> Result<Running, String> {
        let ask = CString::new(ask.replace('\0', "")).map_err(|err| err.to_string())?;
        let (heard, hearing) = unbounded_channel();
        let ctx = Arc::into_raw(Arc::new(Ctx { heard, asking, cap }));
        let running = unsafe {
            lb_apple_respond(ask.as_ptr(), ctx.cast_mut().cast(), on_event, on_tool, release)
        };
        Ok(Running { running, heard: hearing })
    }

    fn text(ptr: *const c_char) -> String {
        match ptr.is_null() {
            true => String::new(),
            false => unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() },
        }
    }

    extern "C" fn on_event(ctx: *mut c_void, kind: i32, said: *const c_char) {
        let ctx = ctx.cast_const().cast::<Ctx>();
        let said = text(said);
        let heard = match kind {
            TEXT => Heard::Text(said),
            THINKING => Heard::Thinking(said),
            DONE => Heard::Done,
            _ => Heard::Failed(said),
        };
        let last = kind == DONE || kind == FAILED;
        let _ = unsafe { &*ctx }.heard.send(heard);
        if last {
            drop(unsafe { Arc::from_raw(ctx) });
        }
    }

    extern "C" fn on_tool(
        ctx: *mut c_void, name: *const c_char, arguments: *const c_char,
    ) -> *mut c_char {
        let ctx = unsafe { &*ctx.cast_const().cast::<Ctx>() };
        let call = Call {
            id: Uuid::new_v4().to_string(),
            name: text(name),
            args: parse_args(&text(arguments)),
            echo: None,
        };
        let (answer, answered) = std::sync::mpsc::channel();
        let asked = ctx.asking.send(Asked { call, answer }).is_ok();
        let mut said = match asked.then(|| answered.recv().ok()).flatten() {
            Some((said, _)) => said,
            None => "stopped".to_string(),
        };
        if said.len() > ctx.cap {
            let mut end = ctx.cap;
            while !said.is_char_boundary(end) {
                end -= 1;
            }
            said.truncate(end);
            said.push_str("\n(cut short: this is more than fits; ask for less of it)");
        }
        CString::new(said.replace('\0', ""))
            .unwrap_or_default()
            .into_raw()
    }

    extern "C" fn release(said: *mut c_char) {
        if !said.is_null() {
            drop(unsafe { CString::from_raw(said) });
        }
    }
}

#[cfg(not(apple_models))]
mod bridge {
    use tokio::sync::mpsc::UnboundedSender;

    use super::Asked;

    pub enum Heard {
        Text(String),
        Thinking(String),
        Done,
        Failed(String),
    }

    pub struct Running;

    impl Running {
        pub async fn next(&mut self) -> Option<Heard> {
            None
        }
    }

    pub fn models() -> String {
        String::new()
    }

    pub fn respond(_: &str, _: UnboundedSender<Asked>, _: usize) -> Result<Running, String> {
        Err("Apple's models aren't part of this build of Lockbook".into())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::wire::ToolSchema;

    #[test]
    fn the_model_on_this_device_calls_a_tool_it_was_given() {
        let Some(listed) = models().into_iter().find(|m| m.id == ON_DEVICE) else { return };
        let provider = Provider {
            name: "apple".into(),
            base_url: String::new(),
            api_key: None,
            model: listed.id.clone(),
            effort: None,
            listed: Some(listed),
        };
        let parameters = json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "absolute path of the note" },
                "line": { "type": "integer", "description": "optional line to read from" },
            },
            "required": ["path"],
            "additionalProperties": false,
        });
        let read = ToolSchema {
            name: "read".into(),
            description: "Read a note by its path.".into(),
            parameters,
        };
        let req = Request {
            system: "You answer from the user's notes, which you read with the read tool.".into(),
            turns: vec![Turn::User("What is on my list in /home/todo.md?".into())],
            tools: vec![read],
            effort: None,
        };
        let (deltas, mut pieces) = unbounded_channel();
        let (asking, mut asked) = unbounded_channel::<Asked>();
        let answering = std::thread::spawn(move || {
            let mut called = Vec::new();
            while let Some(Asked { call, answer }) = asked.blocking_recv() {
                let _ = answer.send(("- buy zucchini\n- call Travis".into(), true));
                called.push(call);
            }
            called
        });
        let rt = tokio::runtime::Runtime::new().unwrap();
        let done = rt.block_on(complete(&provider, &req, &deltas, &asking));
        drop(asking);
        let called = answering.join().unwrap();
        let said = done.unwrap().text;
        assert_eq!(called.len(), 1, "{said}");
        assert_eq!(
            (called[0].name.as_str(), &called[0].args["path"]),
            ("read", &json!("/home/todo.md"))
        );
        assert!(said.to_lowercase().contains("zucchini"), "{said}");
        let mut streamed = String::new();
        while let Ok(Piece::Text(more)) = pieces.try_recv() {
            streamed.push_str(&more);
        }
        assert_eq!(streamed, said);
    }
}
